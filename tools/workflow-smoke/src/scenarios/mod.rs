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

use std::{future::Future, path::Path, pin::Pin, time::Duration};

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
    /// The operator's shutdown signal.
    pub(crate) shutdown: &'a dyn ShutdownSource,
    /// Whether the tracked workflow files match HEAD.
    pub(crate) workflows_clean: bool,
}

/// A source of the shutdown signal that stops a scenario.
pub(crate) trait ShutdownSource {
    /// Wait for the operator's shutdown signal.
    fn shutdown(&self) -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + '_>>;
}

/// The Ctrl-C shutdown source used by the live harness.
pub(crate) struct CtrlCShutdown;

impl ShutdownSource for CtrlCShutdown {
    fn shutdown(&self) -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + '_>> {
        Box::pin(tokio::signal::ctrl_c())
    }
}

/// A shutdown source that never fires, for tests.
#[cfg(test)]
pub(crate) struct NoShutdown;

#[cfg(test)]
impl ShutdownSource for NoShutdown {
    fn shutdown(&self) -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + '_>> {
        Box::pin(std::future::pending())
    }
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
    let shutdown = CtrlCShutdown;
    let revisions = GitRevision;
    let root = support::repo_root(config);
    let local_revision = revisions.local_revision(&root);
    let workflows_clean = revisions.workflows_are_clean(&root);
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
            shutdown: &shutdown,
            workflows_clean,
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
            shutdown: &shutdown,
            workflows_clean,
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
