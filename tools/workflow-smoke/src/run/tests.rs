//! `mockall` tests for correlation, polling budgets, and owned-run cleanup.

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

use mockall::predicate::{always, eq};
use serde_json::json;

use crate::github::{DispatchOutcome, GitHubError, Job, MockGitHubApi, RunFilter, WorkflowRun};

use super::{
    Cleanup, DispatchSpec, OwnedRun, PollBudget, PollOutcome, RunError, cancel_run, dispatch,
    poll_loop,
};

fn run(status: &str, conclusion: Option<&str>, title: &str) -> WorkflowRun {
    WorkflowRun {
        id: 7,
        status: Some(status.to_owned()),
        conclusion: conclusion.map(str::to_owned),
        display_title: Some(title.to_owned()),
        html_url: Some("https://example.test/runs/7".to_owned()),
    }
}

fn queued_job() -> Job {
    Job {
        name: "delayed-comment".to_owned(),
        status: Some("queued".to_owned()),
        ..Job::default()
    }
}

fn budget(queue: u64, run: u64) -> PollBudget {
    PollBudget {
        queue_timeout: Duration::from_secs(queue),
        run_timeout: Duration::from_secs(run),
        interval: Duration::from_secs(10),
    }
}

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
        DispatchSpec {
            workflow: "release-dry-run.yml",
            git_ref: "main",
            token: "smoke-token",
            budget: budget(20, 60),
        },
        json!({}),
    )
    .await
    .expect("the run is correlated");

    assert_eq!(owned.run_id(), 7);
}

#[tokio::test]
async fn a_verification_failure_cancels_the_returned_run() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow().returning(|_, _, _| {
        Ok(DispatchOutcome::Run {
            id: 7,
            html_url: None,
        })
    });
    api.expect_cancel_run()
        .with(eq(7))
        .times(1)
        .returning(|_| Ok(()));
    let counter = Arc::clone(&calls);
    api.expect_get_run().returning(move |_| {
        if counter.fetch_add(1, Ordering::SeqCst) == 0 {
            Err(GitHubError::Transport("boom".to_owned()))
        } else {
            Ok(run("completed", Some("cancelled"), "unrelated"))
        }
    });

    let error = dispatch(
        &api,
        DispatchSpec {
            workflow: "release-dry-run.yml",
            git_ref: "main",
            token: "smoke-token",
            budget: budget(20, 60),
        },
        json!({}),
    )
    .await
    .err()
    .expect("the verification failure is fatal");

    assert!(matches!(error, RunError::Verification { run_id: 7, .. }));
}

#[tokio::test]
async fn a_mismatched_title_cancels_the_returned_run() {
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow().returning(|_, _, _| {
        Ok(DispatchOutcome::Run {
            id: 7,
            html_url: None,
        })
    });
    let flag = Arc::clone(&cancelled);
    api.expect_cancel_run().with(eq(7)).returning(move |_| {
        flag.store(true, Ordering::SeqCst);
        Ok(())
    });
    let flag = Arc::clone(&cancelled);
    api.expect_get_run().returning(move |_| {
        if flag.load(Ordering::SeqCst) {
            Ok(run("completed", Some("cancelled"), "unrelated"))
        } else {
            Ok(run("queued", None, "unrelated"))
        }
    });

    let error = dispatch(
        &api,
        DispatchSpec {
            workflow: "release-dry-run.yml",
            git_ref: "main",
            token: "smoke-token",
            budget: budget(20, 60),
        },
        json!({}),
    )
    .await
    .err()
    .expect("the title mismatch is fatal");

    assert!(matches!(error, RunError::Correlation { run_id: 7, .. }));
}

#[tokio::test]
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
                run("completed", Some("success"), "unrelated"),
                run(
                    "completed",
                    Some("success"),
                    "Release Dry Run [smoke-token]",
                ),
            ])
        });

    let owned = dispatch(
        &api,
        DispatchSpec {
            workflow: "release-dry-run.yml",
            git_ref: "main",
            token: "smoke-token",
            budget: budget(20, 60),
        },
        json!({}),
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
        DispatchSpec {
            workflow: "release-dry-run.yml",
            git_ref: "main",
            token: "smoke-token",
            budget: budget(20, 60),
        },
        json!({}),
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
        DispatchSpec {
            workflow: "release-dry-run.yml",
            git_ref: "main",
            token: "smoke-token",
            budget: budget(20, 60),
        },
        json!({}),
    )
    .await
    .expect("the run appears after one retry");

    assert_eq!(owned.run_id(), 7);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_204_dispatch_with_two_matches_is_rejected() {
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow()
        .returning(|_, _, _| Ok(DispatchOutcome::Accepted));
    api.expect_list_runs().returning(|_, _| {
        Ok(vec![
            run("queued", None, "Release Dry Run [smoke-token]"),
            run("queued", None, "Release Dry Run [smoke-token]"),
            run("queued", None, "Release Dry Run [smoke-token]"),
        ])
    });

    let error = dispatch(
        &api,
        DispatchSpec {
            workflow: "release-dry-run.yml",
            git_ref: "main",
            token: "smoke-token",
            budget: budget(20, 60),
        },
        json!({}),
    )
    .await
    .err()
    .expect("an ambiguous dispatch is fatal");

    assert!(matches!(error, RunError::AmbiguousCorrelation { count: 3 }));
}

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

async fn poll_owned(api: &MockGitHubApi) -> (PollOutcome, Option<Cleanup>) {
    let mut owned = OwnedRun::new(api, 7, None, budget(20, 60));
    let shutdown = async { std::future::pending::<std::io::Result<()>>().await };
    let outcome = owned.poll_with(shutdown).await.expect("polling succeeds");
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
        .poll_with(async {
            tokio::time::sleep(Duration::from_millis(1)).await;
            Ok(())
        })
        .await
        .expect("an interruption is not an API error");

    assert!(matches!(outcome, PollOutcome::Interrupted(_)));
    assert!(owned.is_interrupted());
    assert!(owned.interruption_note().is_some());
    assert_eq!(owned.cleanup(), Some(&Cleanup::Cancelled));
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
