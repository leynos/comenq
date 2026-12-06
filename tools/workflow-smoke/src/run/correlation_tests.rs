//! Ownership, discovery, and title-boundary tests.

#![expect(
    clippy::expect_used,
    reason = "test fixtures use expect to state their assumptions"
)]

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use serde_json::json;

use crate::github::{DispatchOutcome, GitHubError, MockGitHubApi};

use super::test_support::{budget, now, run, run_with_id};
use super::{DispatchSpec, RunError, dispatch};

fn spec() -> DispatchSpec<'static> {
    DispatchSpec {
        workflow: "release-dry-run.yml",
        git_ref: "main",
        token: "smoke-token",
        budget: budget(40, 60),
    }
}

fn call() -> super::DispatchCall<'static> {
    super::DispatchCall {
        spec: spec(),
        inputs: json!({}),
        dispatched_at: now(),
    }
}

async fn dispatch_once(api: &MockGitHubApi) -> Result<super::OwnedRun<'_>, RunError> {
    dispatch(api, call(), std::future::pending()).await
}

#[tokio::test(start_paused = true)]
async fn an_unreadable_returned_run_falls_back_to_discovery() {
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow().returning(|_, _, _| {
        Ok(DispatchOutcome::Run {
            id: 7,
            html_url: None,
        })
    });
    api.expect_get_run()
        .returning(|_| Err(GitHubError::Transport("boom".to_owned())));
    api.expect_cancel_run().times(0);
    api.expect_list_runs()
        .returning(|_, _| Ok(vec![run("queued", None, "Release Dry Run [smoke-token]")]));

    let owned = dispatch_once(&api)
        .await
        .expect("the run is discovered by token");

    assert_eq!(owned.run_id(), 7);
}

#[tokio::test(start_paused = true)]
async fn a_mismatched_returned_title_is_not_cancelled() {
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow().returning(|_, _, _| {
        Ok(DispatchOutcome::Run {
            id: 7,
            html_url: None,
        })
    });
    let flag = Arc::clone(&cancelled);
    api.expect_cancel_run().returning(move |_| {
        flag.store(true, Ordering::SeqCst);
        Ok(())
    });
    api.expect_get_run()
        .returning(|_| Ok(run("queued", None, "Release Dry Run [other-token]")));
    api.expect_list_runs()
        .returning(|_, _| Ok(vec![run("queued", None, "Release Dry Run [smoke-token]")]));

    let owned = dispatch_once(&api)
        .await
        .expect("the matching title establishes ownership");

    assert_eq!(owned.run_id(), 7);
    assert!(
        !cancelled.load(Ordering::SeqCst),
        "an unverified run must not be cancelled"
    );
}

#[tokio::test(start_paused = true)]
async fn a_lost_dispatch_response_is_discovered_before_reporting() {
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow()
        .returning(|_, _, _| Err(GitHubError::Transport("connection reset".to_owned())));
    api.expect_list_runs()
        .returning(|_, _| Ok(vec![run("queued", None, "Release Dry Run [smoke-token]")]));

    let owned = dispatch_once(&api)
        .await
        .expect("a created run is still owned after a lost response");

    assert_eq!(owned.run_id(), 7);
}

#[tokio::test(start_paused = true)]
async fn a_lost_dispatch_response_without_a_run_reports_an_unknown_outcome() {
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow()
        .returning(|_, _, _| Err(GitHubError::Transport("connection reset".to_owned())));
    api.expect_list_runs().returning(|_, _| Ok(Vec::new()));

    let error = dispatch_once(&api)
        .await
        .err()
        .expect("an unconfirmed dispatch is fatal");

    assert!(
        matches!(error, RunError::DispatchOutcomeUnknown { .. }),
        "{error:?}"
    );
    assert!(error.to_string().contains("dispatch outcome unknown"));
}

#[tokio::test(start_paused = true)]
async fn a_returned_run_with_a_visible_matching_title_is_owned_at_once() {
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow().returning(|_, _, _| {
        Ok(DispatchOutcome::Run {
            id: 7,
            html_url: None,
        })
    });
    api.expect_get_run()
        .returning(|_| Ok(run("queued", None, "Release Dry Run [smoke-token]")));
    api.expect_list_runs().times(0);

    let owned = dispatch_once(&api)
        .await
        .expect("a verified returned run needs no listing");

    assert_eq!(owned.run_id(), 7);
    assert_eq!(
        owned.html_url(),
        Some("https://example.test/runs/7"),
        "the run's own URL is used when the dispatch response omits one"
    );
}

#[tokio::test(start_paused = true)]
async fn a_run_must_be_confirmed_twice_before_it_is_owned() {
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow()
        .returning(|_, _, _| Ok(DispatchOutcome::Accepted));
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    api.expect_list_runs().returning(move |_, _| {
        let call = counter.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            Ok(Vec::new())
        } else {
            Ok(vec![run("queued", None, "Release Dry Run [smoke-token]")])
        }
    });

    let owned = dispatch_once(&api)
        .await
        .expect("two agreeing listings own the run");

    assert_eq!(owned.run_id(), 7);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[tokio::test(start_paused = true)]
async fn a_match_that_disappears_is_never_owned() {
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow()
        .returning(|_, _, _| Ok(DispatchOutcome::Accepted));
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    api.expect_list_runs().returning(move |_, _| {
        if counter.fetch_add(1, Ordering::SeqCst) == 0 {
            Ok(vec![run("queued", None, "Release Dry Run [smoke-token]")])
        } else {
            Ok(Vec::new())
        }
    });

    let error = dispatch_once(&api)
        .await
        .err()
        .expect("a flickering match is not owned");

    match error {
        RunError::UnconfirmedCorrelation { run_id } => assert_eq!(run_id, 7),
        other => panic!("unexpected error: {other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn a_token_must_be_a_delimited_segment_of_the_title() {
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow()
        .returning(|_, _, _| Ok(DispatchOutcome::Accepted));
    api.expect_list_runs().returning(|_, _| {
        Ok(vec![run(
            "queued",
            None,
            "Release Dry Run [smoke-token-extra]",
        )])
    });

    let error = dispatch_once(&api)
        .await
        .err()
        .expect("a longer token must not match");

    assert!(matches!(error, RunError::NoCorrelatedRun), "{error:?}");
}

#[tokio::test(start_paused = true)]
async fn two_matches_report_every_candidate_and_cancel_none() {
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow()
        .returning(|_, _, _| Ok(DispatchOutcome::Accepted));
    api.expect_cancel_run().times(0);
    api.expect_list_runs().returning(|_, _| {
        Ok(vec![
            run_with_id(7, "queued", None, "Release Dry Run [smoke-token]"),
            run_with_id(8, "queued", None, "Release Dry Run [smoke-token]"),
            run_with_id(9, "queued", None, "Release Dry Run [smoke-token]"),
        ])
    });

    let error = dispatch_once(&api)
        .await
        .err()
        .expect("an ambiguous dispatch is fatal");

    match error {
        RunError::AmbiguousCorrelation { count, run_ids } => {
            assert_eq!(count, 3);
            assert_eq!(run_ids.len(), 3);
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn an_interrupted_dispatch_reports_nothing_owned() {
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow()
        .returning(|_, _, _| Ok(DispatchOutcome::Accepted));
    api.expect_list_runs().times(0);

    let result = dispatch(&api, call(), async { Ok(()) }).await;

    let error = result.err().expect("the interruption wins");
    assert!(matches!(error, RunError::Interrupted), "{error:?}");
}

#[tokio::test(start_paused = true)]
async fn a_token_must_not_match_inside_an_underscore_segment() {
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow()
        .returning(|_, _, _| Ok(DispatchOutcome::Accepted));
    api.expect_list_runs().returning(|_, _| {
        Ok(vec![run(
            "queued",
            None,
            "Release Dry Run [smoke-token_extra]",
        )])
    });

    let error = dispatch_once(&api)
        .await
        .err()
        .expect("an underscore extends the segment");

    assert!(matches!(error, RunError::NoCorrelatedRun), "{error:?}");
}
