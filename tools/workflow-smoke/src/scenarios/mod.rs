//! Scenario selection and top-level orchestration.
//!
//! Each selected scenario dispatches one workflow, follows the run it owns,
//! and reports a pass or a typed failure. The process exit code keeps the most
//! severe scenario status: `3` for an unavailable runner, then `1` for a
//! workflow or assertion failure.
//!
//! This module is the composition edge for the harness: the clock, the
//! correlation token, and the workflow source enter here and are passed to the
//! scenarios as explicit dependencies.

use std::{path::Path, time::Duration};

use chrono::{DateTime, Utc};
use uuid::Uuid;

use revision::{GitRevision, RevisionSource};

use crate::{
    config::Config,
    github::{GitHubApi, OctocrabGitHub},
    report::{self, ExitStatus, ScenarioReport},
    runners::WorkflowSource,
};

mod delayed_comment;
mod release_dry_run;
mod revision;
mod support;

/// The result of one scenario.
#[derive(Debug, Clone)]
pub(crate) struct ScenarioOutcome {
    /// The report to emit.
    pub(crate) report: ScenarioReport,
    /// The status the scenario contributes.
    pub(crate) status: ExitStatus,
    /// Whether an operator interrupted the scenario.
    pub(crate) interrupted: bool,
}

/// The dependencies and fixed values one scenario run needs.
pub(crate) struct ScenarioDeps<'a> {
    /// The GitHub API.
    pub(crate) api: &'a dyn GitHubApi,
    /// The source of the workflow documents runner checks read.
    pub(crate) workflows: &'a dyn WorkflowSource,
    /// The correlation token for this scenario's dispatch.
    pub(crate) token: &'a str,
    /// The dispatch time that bounds run and comment discovery.
    pub(crate) dispatched_at: DateTime<Utc>,
    /// The local checkout's HEAD revision, for binding runner evidence.
    pub(crate) local_revision: Option<String>,
    /// How long to wait before re-reading comments after a change.
    pub(crate) settle: Duration,
}

/// The checkout-backed workflow source used by the live harness.
pub(crate) struct FsWorkflowSource;

impl WorkflowSource for FsWorkflowSource {
    fn read(&self, path: &Path) -> std::io::Result<String> {
        std::fs::read_to_string(path)
    }
}

/// Run every selected scenario and return the merged status.
pub(crate) async fn run(config: &Config) -> ExitStatus {
    let api = match OctocrabGitHub::new(&config.token, &config.repo) {
        Ok(api) => api,
        Err(error) => {
            report::write_line(&format!("workflow-smoke: {error}"));
            return ExitStatus::Config;
        }
    };
    let workflows = FsWorkflowSource;
    let revisions = GitRevision;
    let local_revision = revisions.local_revision(&support::repo_root(config));
    let summary_path = config.step_summary.clone();
    let mut status = ExitStatus::Pass;
    if config.runs_delayed_comment() {
        let token = correlation_token();
        let deps = ScenarioDeps {
            api: &api,
            workflows: &workflows,
            token: &token,
            dispatched_at: Utc::now(),
            local_revision: local_revision.clone(),
            settle: Duration::from_secs(5),
        };
        let outcome = delayed_comment::run(config, &deps).await;
        outcome.report.emit(summary_path.as_deref());
        status = status.merge(outcome.status);
        if outcome.interrupted {
            return status;
        }
    }
    if config.runs_release_dry_run() {
        let token = correlation_token();
        let deps = ScenarioDeps {
            api: &api,
            workflows: &workflows,
            token: &token,
            dispatched_at: Utc::now(),
            local_revision: local_revision.clone(),
            settle: Duration::from_secs(5),
        };
        let outcome = release_dry_run::run(config, &deps).await;
        outcome.report.emit(summary_path.as_deref());
        status = status.merge(outcome.status);
    }
    status
}

/// A fresh token that ties a dispatched run to this harness.
fn correlation_token() -> String {
    format!("workflow-smoke-{}", Uuid::new_v4())
}
