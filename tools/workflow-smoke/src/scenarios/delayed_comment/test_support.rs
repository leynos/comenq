//! Shared fixtures for the delayed-comment scenario tests.

#![expect(
    clippy::expect_used,
    reason = "test fixtures use expect to state their assumptions"
)]

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use mockall::predicate::eq;

use crate::{
    config::{Config, ScenarioSelection},
    github::{DispatchOutcome, GitHubApi, IssueComment, Job, MockGitHubApi, Step, WorkflowRun},
    runners::DeclaredWorkflow,
    scenarios::{FsWorkflowSource, ScenarioDeps},
};

pub(super) fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the crate lives two levels below the repository root")
        .to_path_buf()
}

pub(super) fn config(delay_minutes: u32, comment_mode: bool) -> Config {
    Config {
        repo: "leynos/comenq".parse().expect("the test slug parses"),
        token: "test-token".to_owned(),
        selection: ScenarioSelection::DelayedComment,
        git_ref: "main".to_owned(),
        pr_number: Some(167),
        delay_minutes,
        comment_mode,
        expected_label_prefix: None,
        queue_timeout: Duration::from_secs(20),
        run_timeout: Duration::from_secs(60),
        poll_interval: Duration::from_secs(10),
        workflow_dir: root().join(".github").join("workflows"),
        step_summary: None,
    }
}

/// The fixed correlation token the scenario tests inject.
pub(super) const TOKEN: &str = "smoke-token";

/// Build the injected dependencies for one scenario test.
pub(super) fn deps<'a>(api: &'a dyn GitHubApi) -> ScenarioDeps<'a> {
    ScenarioDeps {
        api,
        token: TOKEN,
        dispatched_at: start(),
        local_revision: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
        settle: Duration::ZERO,
        shutdown: crate::scenarios::Shutdown::default(),
        workflows_clean: true,
        delayed_workflow: Some(
            DeclaredWorkflow::load(
                &FsWorkflowSource,
                &root(),
                &root().join(".github/workflows/delayed-pr-comment.yml"),
            )
            .map_err(|error| error.to_string()),
        ),
        release_workflow: None,
    }
}

pub(super) fn start() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 6, 10, 30, 0)
        .single()
        .expect("the fixture timestamp is valid")
}

/// A report with no evidence, for direct verification tests.
pub(super) fn empty_report() -> crate::report::ScenarioReport {
    crate::report::ScenarioReport {
        scenario: "delayed-comment".to_owned(),
        token: TOKEN.to_owned(),
        run_id: 7,
        html_url: None,
        status: "completed".to_owned(),
        conclusion: "success".to_owned(),
        jobs: Vec::new(),
        skipped_jobs: Vec::new(),
        failed_steps: Vec::new(),
        cleanup: Vec::new(),
        notes: Vec::new(),
    }
}

pub(super) fn step(name: &str, conclusion: &str, minutes: i64) -> Step {
    Step {
        name: name.to_owned(),
        conclusion: Some(conclusion.to_owned()),
        started_at: Some(start()),
        completed_at: Some(start() + ChronoDuration::minutes(minutes)),
    }
}

pub(super) fn job(comment_conclusion: &str, wait_minutes: i64) -> Job {
    Job {
        name: "delayed-comment".to_owned(),
        status: Some("completed".to_owned()),
        conclusion: Some("success".to_owned()),
        runner_name: Some("runner-1".to_owned()),
        runner_group_name: Some("Default".to_owned()),
        labels: vec!["ubuntu-latest".to_owned()],
        steps: vec![
            step("Validate inputs and wait", "success", wait_minutes),
            step(
                "Comment on the pull request",
                comment_conclusion,
                wait_minutes,
            ),
        ],
    }
}

pub(super) fn completed_run(token: &str, conclusion: &str) -> WorkflowRun {
    WorkflowRun {
        id: 7,
        status: Some("completed".to_owned()),
        conclusion: Some(conclusion.to_owned()),
        display_title: Some(format!("delayed-pr-comment [{token}]")),
        head_sha: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
        html_url: Some("https://example.test/runs/7".to_owned()),
    }
}

pub(super) fn capture_token(api: &mut MockGitHubApi, store: Arc<Mutex<String>>) {
    api.expect_dispatch_workflow()
        .withf(|workflow, _, inputs| {
            workflow == "delayed-pr-comment.yml"
                && inputs
                    .get("dry_run")
                    .and_then(serde_json::Value::as_str)
                    .is_some()
                && inputs
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|message| message.starts_with("workflow-smoke validation token:"))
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

pub(super) fn token_comment(id: u64, token: &str) -> IssueComment {
    IssueComment {
        id,
        user: crate::github::CommentUser {
            login: "github-actions[bot]".to_owned(),
        },
        body: format!("workflow-smoke validation token: {token}"),
    }
}
