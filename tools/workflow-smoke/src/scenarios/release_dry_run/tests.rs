//! `mockall` tests for the release dry-run scenario's structure assertions.

#![expect(
    clippy::expect_used,
    reason = "test fixtures use expect to state their assumptions"
)]

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use mockall::predicate::eq;
use rstest::{fixture, rstest};

use crate::{
    config::{Config, ScenarioSelection},
    github::{Artifact, DispatchOutcome, GitHubError, Job, MockGitHubApi, WorkflowRun},
    report::ExitStatus,
};

use super::run;

/// A mock client whose dispatch captures the scenario's correlation token.
struct Captured {
    /// The mock GitHub API.
    api: MockGitHubApi,
    /// The token the mock dispatch captured.
    store: Arc<Mutex<String>>,
}

#[fixture]
fn captured() -> Captured {
    let store = Arc::new(Mutex::new(String::new()));
    let mut api = MockGitHubApi::new();
    capture_token(&mut api, Arc::clone(&store));
    Captured { api, store }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the crate lives two levels below the repository root")
        .to_path_buf()
}

fn config() -> Config {
    Config {
        repo: "leynos/comenq".parse().expect("the test slug parses"),
        token: "test-token".to_owned(),
        selection: ScenarioSelection::ReleaseDryRun,
        git_ref: "main".to_owned(),
        pr_number: None,
        delay_minutes: 0,
        comment_mode: false,
        expected_label_prefix: None,
        queue_timeout: Duration::from_secs(20),
        run_timeout: Duration::from_secs(60),
        poll_interval: Duration::from_secs(10),
        workflow_dir: root().join(".github").join("workflows"),
    }
}

fn job(name: &str, conclusion: &str, runner: Option<&str>) -> Job {
    Job {
        name: name.to_owned(),
        status: Some("completed".to_owned()),
        conclusion: Some(conclusion.to_owned()),
        runner_name: runner.map(str::to_owned),
        runner_group_name: Some("Default".to_owned()),
        labels: vec!["ubuntu-latest".to_owned()],
        steps: Vec::new(),
    }
}

fn passing_jobs() -> Vec<Job> {
    vec![
        job("release / metadata", "success", Some("runner-1")),
        job(
            "release / Build comenq for x86_64-unknown-linux-gnu",
            "success",
            Some("runner-1"),
        ),
        job(
            "release / Build comenqd for x86_64-unknown-linux-gnu",
            "success",
            Some("runner-1"),
        ),
        job(
            "release / Build comenq for aarch64-unknown-linux-gnu",
            "success",
            Some("runner-1"),
        ),
        job(
            "release / Build comenqd for aarch64-unknown-linux-gnu",
            "success",
            Some("runner-1"),
        ),
        job("release / Publish GitHub release", "skipped", None),
        job("assert-dry-run-policy", "success", Some("runner-1")),
    ]
}

fn completed_run(token: &str, conclusion: &str) -> WorkflowRun {
    WorkflowRun {
        id: 7,
        status: Some("completed".to_owned()),
        conclusion: Some(conclusion.to_owned()),
        display_title: Some(format!("Release Dry Run [{token}]")),
        html_url: Some("https://example.test/runs/7".to_owned()),
    }
}

fn capture_token(api: &mut MockGitHubApi, store: Arc<Mutex<String>>) {
    api.expect_dispatch_workflow()
        .withf(|workflow, _, inputs| {
            workflow == "release-dry-run.yml"
                && inputs
                    .get("correlation_id")
                    .and_then(serde_json::Value::as_str)
                    .is_some()
        })
        .returning(move |_, _, inputs| {
            let token = inputs
                .get("correlation_id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned();
            *store.lock().expect("token store lock") = token;
            Ok(DispatchOutcome::Run {
                id: 7,
                html_url: Some("https://example.test/runs/7".to_owned()),
            })
        });
}

fn expect_completed_run(
    api: &mut MockGitHubApi,
    store: Arc<Mutex<String>>,
    conclusion: &'static str,
) {
    api.expect_get_run().with(eq(7)).returning(move |_| {
        let title = store.lock().expect("token store lock").clone();
        Ok(completed_run(&title, conclusion))
    });
}

#[rstest]
#[tokio::test]
async fn a_well_formed_dry_run_passes(mut captured: Captured) {
    expect_completed_run(&mut captured.api, Arc::clone(&captured.store), "success");
    captured
        .api
        .expect_list_jobs()
        .returning(|_| Ok(passing_jobs()));
    captured
        .api
        .expect_list_artifacts()
        .returning(|_| Ok(Vec::new()));

    let outcome = run(&config(), &captured.api).await;

    assert_eq!(outcome.status, ExitStatus::Pass);
    assert_eq!(
        outcome.report.skipped_jobs,
        vec!["release / Publish GitHub release".to_owned()]
    );
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("no workflow artefacts"))
    );
}

#[rstest]
#[tokio::test]
async fn a_publishing_job_that_is_not_skipped_fails(mut captured: Captured) {
    expect_completed_run(&mut captured.api, Arc::clone(&captured.store), "success");
    captured.api.expect_list_jobs().returning(|_| {
        let mut jobs = passing_jobs();
        if let Some(publish) = jobs.iter_mut().find(|job| job.name.contains("Publish")) {
            publish.conclusion = Some("success".to_owned());
            publish.runner_name = Some("runner-1".to_owned());
        }
        Ok(jobs)
    });

    let outcome = run(&config(), &captured.api).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("expected \"skipped\""))
    );
}

#[rstest]
#[tokio::test]
async fn a_missing_matrix_build_fails_and_lists_the_jobs(mut captured: Captured) {
    expect_completed_run(&mut captured.api, Arc::clone(&captured.store), "success");
    captured.api.expect_list_jobs().returning(|_| {
        let mut jobs = passing_jobs();
        jobs.retain(|job| !job.name.contains("aarch64"));
        Ok(jobs)
    });

    let outcome = run(&config(), &captured.api).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("expected 4 matrix build jobs"))
    );
}

#[rstest]
#[tokio::test]
async fn a_failed_policy_job_fails(mut captured: Captured) {
    expect_completed_run(&mut captured.api, Arc::clone(&captured.store), "success");
    captured.api.expect_list_jobs().returning(|_| {
        let mut jobs = passing_jobs();
        if let Some(policy) = jobs
            .iter_mut()
            .find(|job| job.name == "assert-dry-run-policy")
        {
            policy.conclusion = Some("failure".to_owned());
        }
        Ok(jobs)
    });

    let outcome = run(&config(), &captured.api).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("assert-dry-run-policy"))
    );
}

#[rstest]
#[tokio::test]
async fn an_unexpected_artefact_fails_and_names_it(mut captured: Captured) {
    expect_completed_run(&mut captured.api, Arc::clone(&captured.store), "success");
    captured
        .api
        .expect_list_jobs()
        .returning(|_| Ok(passing_jobs()));
    captured.api.expect_list_artifacts().returning(|_| {
        Ok(vec![Artifact {
            id: 9,
            name: "comenq-amd64".to_owned(),
        }])
    });

    let outcome = run(&config(), &captured.api).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("9 (comenq-amd64)"))
    );
}

#[rstest]
#[tokio::test]
async fn a_failed_run_fails_without_cancelling_a_completed_run(mut captured: Captured) {
    expect_completed_run(&mut captured.api, Arc::clone(&captured.store), "failure");
    captured
        .api
        .expect_list_jobs()
        .returning(|_| Ok(passing_jobs()));

    let outcome = run(&config(), &captured.api).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("concluded failure"))
    );
}

#[rstest]
#[tokio::test]
async fn a_polling_error_preserves_the_owned_run(mut captured: Captured) {
    let calls = Arc::new(AtomicUsize::new(0));
    captured
        .api
        .expect_cancel_run()
        .with(eq(7))
        .returning(|_| Ok(()));
    let get_store = Arc::clone(&captured.store);
    let get_calls = Arc::clone(&calls);
    captured.api.expect_get_run().returning(move |_| {
        let call = get_calls.fetch_add(1, Ordering::SeqCst);
        let token = get_store.lock().expect("token store lock").clone();
        match call {
            0 => Ok(completed_run(&token, "success")),
            1 => Err(GitHubError::Transport("boom".to_owned())),
            _ => Ok(completed_run(&token, "cancelled")),
        }
    });

    let outcome = run(&config(), &captured.api).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert_eq!(outcome.report.run_id, 7);
    assert_eq!(outcome.report.cleanup, vec!["cancelled".to_owned()]);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("boom"))
    );
}

#[rstest]
#[tokio::test(start_paused = true)]
async fn a_queue_timeout_reports_an_unavailable_runner(mut captured: Captured) {
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancelled);
    captured
        .api
        .expect_cancel_run()
        .with(eq(7))
        .returning(move |_| {
            flag.store(true, Ordering::SeqCst);
            Ok(())
        });
    let flag = Arc::clone(&cancelled);
    let get_store = Arc::clone(&captured.store);
    captured.api.expect_get_run().returning(move |_| {
        let token = get_store.lock().expect("token store lock").clone();
        if flag.load(Ordering::SeqCst) {
            Ok(completed_run(&token, "cancelled"))
        } else {
            let mut run = completed_run(&token, "success");
            run.status = Some("queued".to_owned());
            run.conclusion = None;
            Ok(run)
        }
    });
    captured.api.expect_list_jobs().returning(|_| {
        Ok(vec![Job {
            name: "release / metadata".to_owned(),
            status: Some("queued".to_owned()),
            ..Job::default()
        }])
    });

    let outcome = run(&config(), &captured.api).await;

    assert_eq!(outcome.status, ExitStatus::RunnerUnavailable);
    assert_eq!(outcome.report.cleanup, vec!["cancelled".to_owned()]);
}

#[tokio::test]
async fn a_dispatch_error_fails_before_a_run_exists() {
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow().returning(|_, _, _| {
        Err(GitHubError::Http {
            method: "POST",
            path: "/dispatch".to_owned(),
            status: 422,
            body: "invalid".to_owned(),
        })
    });

    let outcome = run(&config(), &api).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert_eq!(outcome.report.run_id, 0);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("HTTP 422"))
    );
}
