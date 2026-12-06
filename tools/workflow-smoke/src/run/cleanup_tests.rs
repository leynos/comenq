//! Cancellation, interruption, and cleanup tests.

#![expect(
    clippy::expect_used,
    reason = "test fixtures use expect to state their assumptions"
)]

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use mockall::predicate::eq;

use crate::github::{GitHubError, MockGitHubApi};

use super::poll::cancel_run;
use super::test_support::{budget, queued_job, run};
use super::{Cleanup, OwnedRun, PollOutcome};

#[tokio::test]
async fn a_completed_run_is_terminal_for_cleanup() {
    let mut api = MockGitHubApi::new();
    api.expect_cancel_run().returning(|_| Ok(()));
    api.expect_get_run()
        .returning(|_| Ok(run("completed", Some("success"), "unrelated")));

    let cleanup = cancel_run(&api, 7, Duration::from_secs(10)).await;

    assert_eq!(cleanup, Cleanup::Completed("success".to_owned()));
    assert!(cleanup.is_terminal());
}

#[tokio::test(start_paused = true)]
async fn cancellation_waits_are_bounded() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut api = MockGitHubApi::new();
    api.expect_cancel_run().returning(|_| Ok(()));
    let counter = Arc::clone(&calls);
    api.expect_get_run().returning(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(run("in_progress", None, "Release Dry Run [smoke-token]"))
    });

    let cleanup = cancel_run(&api, 7, Duration::from_secs(3600)).await;

    assert!(matches!(cleanup, Cleanup::Failed(_)));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

async fn poll_owned(api: &MockGitHubApi) -> (PollOutcome, Option<Cleanup>) {
    let mut owned = OwnedRun::new(api, 7, None, budget(20, 60));
    let shutdown = async { std::future::pending::<std::io::Result<()>>().await };
    let outcome = owned.poll(shutdown).await.expect("polling succeeds");
    owned.cancel_unless_completed(&outcome).await;
    (outcome, owned.cleanup().cloned())
}

#[tokio::test(start_paused = true)]
async fn a_timeout_cancels_only_the_owned_run() {
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut api = MockGitHubApi::new();
    let flag = Arc::clone(&cancelled);
    api.expect_cancel_run()
        .with(eq(7))
        .times(1)
        .returning(move |_| {
            flag.store(true, Ordering::SeqCst);
            Ok(())
        });
    let flag = Arc::clone(&cancelled);
    api.expect_get_run().returning(move |_| {
        if flag.load(Ordering::SeqCst) {
            Ok(run(
                "completed",
                Some("cancelled"),
                "Release Dry Run [smoke-token]",
            ))
        } else {
            Ok(run("queued", None, "Release Dry Run [smoke-token]"))
        }
    });
    api.expect_list_jobs().returning(|_| Ok(vec![queued_job()]));

    let (outcome, cleanup) = poll_owned(&api).await;

    assert!(matches!(outcome, PollOutcome::QueueTimeout(_)));
    assert_eq!(cleanup, Some(Cleanup::Cancelled));
}

#[tokio::test(start_paused = true)]
async fn interruption_survives_a_failed_final_observation() {
    let calls = Arc::new(AtomicUsize::new(0));
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut api = MockGitHubApi::new();
    let flag = Arc::clone(&cancelled);
    api.expect_cancel_run().returning(move |_| {
        flag.store(true, Ordering::SeqCst);
        Ok(())
    });
    let counter = Arc::clone(&calls);
    let flag = Arc::clone(&cancelled);
    api.expect_get_run().returning(move |_| {
        if flag.load(Ordering::SeqCst) {
            return Ok(run("completed", Some("cancelled"), "unrelated"));
        }
        if counter.fetch_add(1, Ordering::SeqCst) == 0 {
            Ok(run("queued", None, "unrelated"))
        } else {
            Err(GitHubError::Transport(
                "final observation failed".to_owned(),
            ))
        }
    });
    api.expect_list_jobs().returning(|_| Ok(vec![queued_job()]));
    let mut owned = OwnedRun::new(&api, 7, None, budget(20, 60));

    let outcome = owned
        .poll(async {
            tokio::time::sleep(Duration::from_millis(1)).await;
            Ok(())
        })
        .await
        .expect("an interruption is not an API error");
    owned.cancel_unless_completed(&outcome).await;

    assert!(matches!(outcome, PollOutcome::Interrupted(_)));
    assert!(owned.is_interrupted());
    assert!(owned.interruption_note().is_some());
    assert_eq!(owned.cleanup(), Some(&Cleanup::Cancelled));
}

#[tokio::test]
async fn a_cancel_error_after_completion_is_terminal() {
    let mut api = MockGitHubApi::new();
    api.expect_cancel_run().returning(|_| {
        Err(GitHubError::Http {
            method: "POST",
            path: "/cancel".to_owned(),
            status: 409,
            body: "conflict".to_owned(),
        })
    });
    api.expect_get_run()
        .returning(|_| Ok(run("completed", Some("success"), "unrelated")));

    let cleanup = cancel_run(&api, 7, Duration::from_secs(10)).await;

    assert_eq!(cleanup, Cleanup::Completed("success".to_owned()));
}

#[tokio::test(start_paused = true)]
async fn a_cancellation_error_is_retained_with_the_timeout() {
    let mut api = MockGitHubApi::new();
    api.expect_cancel_run().returning(|_| {
        Err(GitHubError::Http {
            method: "POST",
            path: "/cancel".to_owned(),
            status: 409,
            body: "conflict".to_owned(),
        })
    });
    api.expect_get_run()
        .returning(|_| Ok(run("queued", None, "Release Dry Run [smoke-token]")));
    api.expect_list_jobs().returning(|_| Ok(vec![queued_job()]));

    let (outcome, cleanup) = poll_owned(&api).await;

    assert!(matches!(outcome, PollOutcome::QueueTimeout(_)));
    match cleanup {
        Some(Cleanup::Failed(detail)) => assert!(detail.contains("cancel request failed")),
        other => panic!("unexpected cleanup: {other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn a_read_only_poll_does_not_cancel() {
    let mut api = MockGitHubApi::new();
    api.expect_get_run()
        .returning(|_| Ok(run("completed", Some("success"), "unrelated")));
    api.expect_list_jobs().returning(|_| Ok(Vec::new()));
    api.expect_cancel_run().times(0);
    let mut owned = OwnedRun::new(&api, 7, None, budget(20, 60));

    let outcome = owned
        .poll(std::future::pending::<std::io::Result<()>>())
        .await
        .expect("polling succeeds");

    assert!(matches!(outcome, PollOutcome::Completed(_)));
    assert!(owned.cleanup().is_none());
}

#[tokio::test(start_paused = true)]
async fn a_non_completed_poll_cancels_exactly_once() {
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut api = MockGitHubApi::new();
    let flag = Arc::clone(&cancelled);
    api.expect_cancel_run().times(1).returning(move |_| {
        flag.store(true, Ordering::SeqCst);
        Ok(())
    });
    let flag = Arc::clone(&cancelled);
    api.expect_get_run().returning(move |_| {
        if flag.load(Ordering::SeqCst) {
            Ok(run("completed", Some("cancelled"), "unrelated"))
        } else {
            Ok(run("queued", None, "Release Dry Run [smoke-token]"))
        }
    });
    api.expect_list_jobs().returning(|_| Ok(vec![queued_job()]));
    let mut owned = OwnedRun::new(&api, 7, None, budget(20, 60));

    let outcome = owned
        .poll(std::future::pending::<std::io::Result<()>>())
        .await
        .expect("polling succeeds");
    owned.cancel_unless_completed(&outcome).await;
    owned.cancel_unless_completed(&outcome).await;

    assert_eq!(owned.cleanup(), Some(&Cleanup::Cancelled));
}
