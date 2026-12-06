//! Polling transition and budget tests.

#![expect(
    clippy::expect_used,
    reason = "test fixtures use expect to state their assumptions"
)]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use crate::github::{Job, MockGitHubApi};

use super::PollOutcome;
use super::poll::poll_loop;
use super::test_support::{budget, queued_job, run};

#[tokio::test(start_paused = true)]
async fn polling_observes_the_transition_to_completion() {
    let mut api = MockGitHubApi::new();
    let steps = Arc::new(std::sync::Mutex::new(0usize));
    let counter = Arc::clone(&steps);
    api.expect_get_run().returning(move |_| {
        let mut guard = counter.lock().expect("test counter lock");
        *guard += 1;
        let status = match *guard {
            1 => "queued",
            2 => "in_progress",
            _ => "completed",
        };
        let conclusion = (*guard >= 3).then_some("success");
        Ok(run(status, conclusion, "Release Dry Run [smoke-token]"))
    });
    api.expect_list_jobs().returning(|_| Ok(vec![queued_job()]));

    let outcome = poll_loop(&api, 7, budget(20, 60))
        .await
        .expect("polling succeeds");

    match outcome {
        PollOutcome::Completed(observation) => {
            assert_eq!(observation.status(), "completed");
            assert_eq!(observation.conclusion(), "success");
        }
        other => panic!("unexpected outcome: {other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn a_queue_budget_expiry_is_reported() {
    let mut api = MockGitHubApi::new();
    api.expect_get_run()
        .returning(|_| Ok(run("queued", None, "Release Dry Run [smoke-token]")));
    api.expect_list_jobs().returning(|_| Ok(vec![queued_job()]));

    let outcome = poll_loop(&api, 7, budget(20, 60))
        .await
        .expect("polling succeeds");

    assert!(matches!(outcome, PollOutcome::QueueTimeout(_)));
    assert_eq!(outcome.observation().status(), "queued");
}

#[tokio::test(start_paused = true)]
async fn a_completed_job_does_not_hide_a_queued_runner_fault() {
    let mut api = MockGitHubApi::new();
    api.expect_get_run()
        .returning(|_| Ok(run("in_progress", None, "Release Dry Run [smoke-token]")));
    api.expect_list_jobs().returning(|_| {
        Ok(vec![
            Job {
                name: "metadata".to_owned(),
                status: Some("completed".to_owned()),
                conclusion: Some("success".to_owned()),
                runner_name: Some("runner-1".to_owned()),
                ..Job::default()
            },
            Job {
                name: "build".to_owned(),
                status: Some("queued".to_owned()),
                ..Job::default()
            },
        ])
    });

    let outcome = poll_loop(&api, 7, budget(20, 60))
        .await
        .expect("polling succeeds");

    assert!(matches!(outcome, PollOutcome::QueueTimeout(_)));
}

#[tokio::test(start_paused = true)]
async fn a_queued_job_times_out_while_another_runs() {
    let mut api = MockGitHubApi::new();
    api.expect_get_run()
        .returning(|_| Ok(run("in_progress", None, "Release Dry Run [smoke-token]")));
    api.expect_list_jobs().returning(|_| {
        Ok(vec![
            Job {
                name: "metadata".to_owned(),
                status: Some("in_progress".to_owned()),
                runner_name: Some("runner-1".to_owned()),
                ..Job::default()
            },
            Job {
                name: "build".to_owned(),
                status: Some("queued".to_owned()),
                ..Job::default()
            },
        ])
    });

    let outcome = poll_loop(&api, 7, budget(20, 60))
        .await
        .expect("polling succeeds");

    assert!(matches!(outcome, PollOutcome::QueueTimeout(_)));
}

#[tokio::test(start_paused = true)]
async fn runner_wait_starts_when_the_first_job_queues() {
    let mut api = MockGitHubApi::new();
    api.expect_get_run()
        .returning(|_| Ok(run("in_progress", None, "Release Dry Run [smoke-token]")));
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    api.expect_list_jobs().returning(move |_| {
        let call = counter.fetch_add(1, Ordering::SeqCst);
        if call < 3 {
            Ok(vec![Job {
                name: "metadata".to_owned(),
                status: Some("in_progress".to_owned()),
                runner_name: Some("runner-1".to_owned()),
                ..Job::default()
            }])
        } else {
            Ok(vec![
                Job {
                    name: "metadata".to_owned(),
                    status: Some("completed".to_owned()),
                    conclusion: Some("success".to_owned()),
                    runner_name: Some("runner-1".to_owned()),
                    ..Job::default()
                },
                Job {
                    name: "build".to_owned(),
                    status: Some("queued".to_owned()),
                    ..Job::default()
                },
            ])
        }
    });

    let outcome = poll_loop(&api, 7, budget(20, 60))
        .await
        .expect("polling succeeds");

    assert!(matches!(outcome, PollOutcome::QueueTimeout(_)));
    assert_eq!(calls.load(Ordering::SeqCst), 6);
}

#[tokio::test(start_paused = true)]
async fn a_whole_run_budget_expiry_is_reported() {
    let mut api = MockGitHubApi::new();
    api.expect_get_run()
        .returning(|_| Ok(run("in_progress", None, "Release Dry Run [smoke-token]")));
    api.expect_list_jobs().returning(|_| {
        Ok(vec![Job {
            status: Some("in_progress".to_owned()),
            runner_name: Some("runner-1".to_owned()),
            ..queued_job()
        }])
    });

    let outcome = poll_loop(&api, 7, budget(20, 60))
        .await
        .expect("polling succeeds");

    assert!(matches!(outcome, PollOutcome::RunTimeout(_)));
}

#[tokio::test(start_paused = true)]
async fn a_queued_run_without_listed_jobs_reports_a_runner_fault() {
    let mut api = MockGitHubApi::new();
    api.expect_get_run()
        .returning(|_| Ok(run("queued", None, "Release Dry Run [smoke-token]")));
    api.expect_list_jobs().returning(|_| Ok(Vec::new()));

    let outcome = poll_loop(&api, 7, budget(20, 60))
        .await
        .expect("polling succeeds");

    assert!(
        matches!(outcome, PollOutcome::QueueTimeout(_)),
        "{outcome:?}"
    );
}
