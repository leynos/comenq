//! Correlation and dispatch tests.

#![expect(
    clippy::expect_used,
    reason = "test fixtures use expect to state their assumptions"
)]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use mockall::predicate::{always, eq};
use serde_json::json;

use crate::github::{DispatchOutcome, MockGitHubApi, RunFilter};

use super::test_support::{budget, now, run, run_with_id};

fn call(spec: DispatchSpec<'static>) -> DispatchCall<'static> {
    DispatchCall {
        spec,
        inputs: json!({}),
        dispatched_at: now(),
    }
}
use super::{DispatchCall, DispatchSpec, RunError, dispatch};

#[tokio::test]
async fn returned_run_details_are_verified_by_title() {
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow()
        .with(eq("release-dry-run.yml"), eq("main"), eq(json!({})))
        .returning(|_, _, _| {
            Ok(DispatchOutcome::Run {
                id: 7,
                html_url: None,
            })
        });
    api.expect_get_run()
        .with(eq(7))
        .returning(|_| Ok(run("queued", None, "Release Dry Run [smoke-token]")));

    let owned = dispatch(
        &api,
        call(DispatchSpec {
            workflow: "release-dry-run.yml",
            git_ref: "main",
            token: "smoke-token",
            budget: budget(20, 60),
        }),
        std::future::pending(),
    )
    .await
    .expect("the run is correlated");

    assert_eq!(owned.run_id(), 7);
}

#[tokio::test(start_paused = true)]
async fn a_204_dispatch_filters_runs_from_the_supplied_time() {
    let dispatched_at = now();
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow()
        .returning(|_, _, _| Ok(DispatchOutcome::Accepted));
    api.expect_list_runs()
        .withf(move |_, created_at| *created_at == dispatched_at)
        .returning(|_, _| Ok(vec![run("queued", None, "Release Dry Run [smoke-token]")]));

    let owned = dispatch(
        &api,
        call(DispatchSpec {
            workflow: "release-dry-run.yml",
            git_ref: "main",
            token: "smoke-token",
            budget: budget(20, 60),
        }),
        std::future::pending(),
    )
    .await
    .expect("the supplied cut-off locates the run");

    assert_eq!(owned.run_id(), 7);
}

#[tokio::test(start_paused = true)]
async fn a_204_dispatch_locates_the_single_matching_run() {
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow()
        .returning(|_, _, _| Ok(DispatchOutcome::Accepted));
    api.expect_list_runs()
        .with(
            eq(RunFilter {
                workflow: "release-dry-run.yml".to_owned(),
                event: "workflow_dispatch".to_owned(),
                branch: "main".to_owned(),
            }),
            always(),
        )
        .returning(|_, _| {
            Ok(vec![
                run_with_id(8, "completed", Some("success"), "unrelated"),
                run(
                    "completed",
                    Some("success"),
                    "Release Dry Run [smoke-token]",
                ),
            ])
        });

    let owned = dispatch(
        &api,
        call(DispatchSpec {
            workflow: "release-dry-run.yml",
            git_ref: "main",
            token: "smoke-token",
            budget: budget(20, 60),
        }),
        std::future::pending(),
    )
    .await
    .expect("the matching run is found");

    assert_eq!(owned.run_id(), 7);
}

#[tokio::test(start_paused = true)]
async fn a_204_dispatch_without_a_match_is_rejected() {
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow()
        .returning(|_, _, _| Ok(DispatchOutcome::Accepted));
    api.expect_list_runs()
        .returning(|_, _| Ok(vec![run("queued", None, "unrelated")]));

    let error = dispatch(
        &api,
        call(DispatchSpec {
            workflow: "release-dry-run.yml",
            git_ref: "main",
            token: "smoke-token",
            budget: budget(20, 60),
        }),
        std::future::pending(),
    )
    .await
    .err()
    .expect("an unmatched dispatch is fatal");

    assert!(matches!(error, RunError::NoCorrelatedRun));
}

#[tokio::test(start_paused = true)]
async fn a_204_dispatch_waits_for_the_run_to_appear() {
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow()
        .returning(|_, _, _| Ok(DispatchOutcome::Accepted));
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    api.expect_list_runs().returning(move |_, _| {
        if counter.fetch_add(1, Ordering::SeqCst) == 0 {
            Ok(Vec::new())
        } else {
            Ok(vec![run("queued", None, "Release Dry Run [smoke-token]")])
        }
    });

    let owned = dispatch(
        &api,
        call(DispatchSpec {
            workflow: "release-dry-run.yml",
            git_ref: "main",
            token: "smoke-token",
            budget: budget(40, 60),
        }),
        std::future::pending(),
    )
    .await
    .expect("two agreeing listings own the run");

    assert_eq!(owned.run_id(), 7);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn a_204_dispatch_with_two_matches_is_rejected() {
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow()
        .returning(|_, _, _| Ok(DispatchOutcome::Accepted));
    api.expect_list_runs().returning(|_, _| {
        Ok(vec![
            run_with_id(7, "queued", None, "Release Dry Run [smoke-token]"),
            run_with_id(8, "queued", None, "Release Dry Run [smoke-token]"),
            run_with_id(9, "queued", None, "Release Dry Run [smoke-token]"),
        ])
    });

    let error = dispatch(
        &api,
        call(DispatchSpec {
            workflow: "release-dry-run.yml",
            git_ref: "main",
            token: "smoke-token",
            budget: budget(20, 60),
        }),
        std::future::pending(),
    )
    .await
    .err()
    .expect("an ambiguous dispatch is fatal");

    assert!(matches!(
        error,
        RunError::AmbiguousCorrelation { count: 3, .. }
    ));
    assert!(error.to_string().contains("none was cancelled"));
}
