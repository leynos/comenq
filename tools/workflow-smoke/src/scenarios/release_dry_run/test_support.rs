//! Shared fixtures for the release dry-run scenario tests.

#![expect(
    clippy::expect_used,
    reason = "test fixtures use expect to state their assumptions"
)]

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use chrono::{TimeZone, Utc};
use mockall::predicate::eq;
use rstest::fixture;

use crate::{
    config::{Config, ScenarioSelection},
    github::{DispatchOutcome, GitHubApi, Job, MockGitHubApi, WorkflowRun},
    runners::DeclaredWorkflow,
    scenarios::{FsWorkflowSource, ScenarioDeps},
};

/// A mock client whose dispatch captures the scenario's correlation token.
pub(super) struct Captured {
    /// The mock GitHub API.
    pub(super) api: MockGitHubApi,
    /// The token the mock dispatch captured.
    pub(super) store: Arc<Mutex<String>>,
}

#[fixture]
pub(super) fn captured() -> Captured {
    let store = Arc::new(Mutex::new(String::new()));
    let mut api = MockGitHubApi::new();
    capture_token(&mut api, Arc::clone(&store));
    Captured { api, store }
}

/// Expect a release listing that is always empty.
pub(super) fn expect_no_releases(api: &mut MockGitHubApi) {
    api.expect_list_releases().returning(|| Ok(Vec::new()));
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the crate lives two levels below the repository root")
        .to_path_buf()
}

/// The fixed correlation token the scenario tests inject.
pub(super) const TOKEN: &str = "smoke-token";

/// Build the injected dependencies for one scenario test.
pub(super) fn deps<'a>(api: &'a dyn GitHubApi) -> ScenarioDeps<'a> {
    ScenarioDeps {
        api,
        token: TOKEN,
        dispatched_at: Utc
            .with_ymd_and_hms(2026, 12, 6, 10, 30, 0)
            .single()
            .expect("valid timestamp"),
        local_revision: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
        settle: Duration::ZERO,
        shutdown: crate::scenarios::Shutdown::default(),
        workflows_clean: true,
        delayed_workflow: None,
        release_workflow: Some(
            DeclaredWorkflow::load(
                &FsWorkflowSource,
                &root(),
                &root().join(".github/workflows/release-dry-run.yml"),
            )
            .map_err(|error| error.to_string()),
        ),
    }
}

pub(super) fn config() -> Config {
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
        step_summary: None,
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

pub(super) fn passing_jobs() -> Vec<Job> {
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

pub(super) fn completed_run(token: &str, conclusion: &str) -> WorkflowRun {
    WorkflowRun {
        id: 7,
        status: Some("completed".to_owned()),
        conclusion: Some(conclusion.to_owned()),
        display_title: Some(format!("Release Dry Run [{token}]")),
        head_sha: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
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

pub(super) fn expect_completed_run(
    api: &mut MockGitHubApi,
    store: Arc<Mutex<String>>,
    conclusion: &'static str,
) {
    api.expect_get_run().with(eq(7)).returning(move |_| {
        let title = store.lock().expect("token store lock").clone();
        Ok(completed_run(&title, conclusion))
    });
}
