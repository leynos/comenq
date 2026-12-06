//! Polling transition and budget tests.

#![expect(
    clippy::expect_used,
    reason = "test fixtures use expect to state their assumptions"
)]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use crate::github::{
    Artifact, DispatchOutcome, GitHubApi, GitHubError, IssueComment, Job, MockGitHubApi,
    PullRequest, Release, RunFilter, WorkflowRun,
};

use super::PollOutcome;
use super::RunError;
use super::poll::poll_loop;
use super::test_support::{budget, queued_job, run};

/// A GitHub API whose reads can stall at a chosen point.
struct StallingApi {
    list_calls: AtomicUsize,
    stall_first_get: bool,
}

#[async_trait]
impl GitHubApi for StallingApi {
    async fn dispatch_workflow(
        &self,
        _workflow: &str,
        _git_ref: &str,
        _inputs: serde_json::Value,
    ) -> Result<DispatchOutcome, GitHubError> {
        unimplemented!("polling never dispatches")
    }

    async fn get_run(&self, _run_id: u64) -> Result<WorkflowRun, GitHubError> {
        if self.stall_first_get {
            std::future::pending::<Result<WorkflowRun, GitHubError>>().await
        } else {
            Ok(run("queued", None, "Release Dry Run [smoke-token]"))
        }
    }

    async fn list_runs(
        &self,
        _filter: &RunFilter,
        _created_at: DateTime<Utc>,
    ) -> Result<Vec<WorkflowRun>, GitHubError> {
        unimplemented!("polling never lists runs")
    }

    async fn list_jobs(&self, _run_id: u64) -> Result<Vec<Job>, GitHubError> {
        if self.list_calls.fetch_add(1, Ordering::SeqCst) == 0 {
            Ok(vec![queued_job()])
        } else {
            std::future::pending::<Result<Vec<Job>, GitHubError>>().await
        }
    }

    async fn list_artifacts(&self, _run_id: u64) -> Result<Vec<Artifact>, GitHubError> {
        unimplemented!("polling never lists artefacts")
    }

    async fn list_releases(&self) -> Result<Vec<Release>, GitHubError> {
        unimplemented!("polling never lists releases")
    }

    async fn cancel_run(&self, _run_id: u64) -> Result<(), GitHubError> {
        unimplemented!("polling never cancels")
    }

    async fn get_pull_request(&self, _number: u64) -> Result<PullRequest, GitHubError> {
        unimplemented!("polling never reads pull requests")
    }

    async fn list_issue_comments(
        &self,
        _number: u64,
        _since: DateTime<Utc>,
    ) -> Result<Vec<IssueComment>, GitHubError> {
        unimplemented!("polling never lists comments")
    }

    async fn delete_issue_comment(&self, _comment_id: u64) -> Result<(), GitHubError> {
        unimplemented!("polling never deletes comments")
    }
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

#[tokio::test(start_paused = true)]
async fn a_stalled_observation_at_the_queue_deadline_is_a_runner_fault() {
    let api = StallingApi {
        list_calls: AtomicUsize::new(0),
        stall_first_get: false,
    };

    let outcome = poll_loop(&api, 7, budget(20, 60))
        .await
        .expect("a queue deadline produces an outcome");

    assert!(
        matches!(outcome, PollOutcome::QueueTimeout(_)),
        "{outcome:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_stalled_observation_without_a_queue_timer_is_an_error() {
    let api = StallingApi {
        list_calls: AtomicUsize::new(0),
        stall_first_get: true,
    };

    let error = poll_loop(&api, 7, budget(20, 60))
        .await
        .expect_err("a run-only deadline is an explicit error");

    assert!(matches!(error, RunError::ObservationTimeout));
}

#[tokio::test(start_paused = true)]
async fn a_runner_appearing_while_the_run_status_lags_clears_the_queue_timer() {
    let mut api = MockGitHubApi::new();
    api.expect_get_run()
        .returning(|_| Ok(run("queued", None, "Release Dry Run [smoke-token]")));
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    api.expect_list_jobs().returning(move |_| {
        if counter.fetch_add(1, Ordering::SeqCst) == 0 {
            Ok(vec![queued_job()])
        } else {
            Ok(vec![Job {
                name: "delayed-comment".to_owned(),
                status: Some("in_progress".to_owned()),
                runner_name: Some("runner-1".to_owned()),
                ..Job::default()
            }])
        }
    });

    let outcome = poll_loop(&api, 7, budget(20, 60))
        .await
        .expect("polling succeeds");

    assert!(matches!(outcome, PollOutcome::RunTimeout(_)), "{outcome:?}");
}
