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
    runners::{self, WorkflowSource},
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
    /// The correlation token for this scenario's dispatch.
    pub(crate) token: &'a str,
    /// The dispatch time that bounds run and comment discovery.
    pub(crate) dispatched_at: DateTime<Utc>,
    /// The local checkout's HEAD revision, for binding runner evidence.
    pub(crate) local_revision: Option<String>,
    /// How long to wait before re-reading comments after a change.
    pub(crate) settle: Duration,
    /// The process-wide shutdown signal.
    pub(crate) shutdown: Shutdown,
    /// Whether the tracked workflow files matched HEAD at load time.
    pub(crate) workflows_clean: bool,
    /// The delayed-comment declaration, loaded while the tree was clean.
    pub(crate) delayed_workflow: Option<Result<runners::DeclaredWorkflow, String>>,
    /// The release dry-run declaration, loaded while the tree was clean.
    pub(crate) release_workflow: Option<Result<runners::DeclaredWorkflow, String>>,
}

/// A process-wide shutdown signal that stays observable across phases.
#[derive(Clone, Default)]
pub(crate) struct Shutdown {
    requested: std::sync::Arc<std::sync::atomic::AtomicBool>,
    notify: std::sync::Arc<tokio::sync::Notify>,
}

impl Shutdown {
    /// Mark shutdown as requested and wake one waiter.
    pub(crate) fn request(&self) {
        if !self
            .requested
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            self.notify.notify_one();
        }
    }

    /// Report whether shutdown has been requested.
    pub(crate) fn is_requested(&self) -> bool {
        self.requested.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Wait until shutdown is requested, immediately when it already was.
    pub(crate) async fn wait(&self) -> std::io::Result<()> {
        let notified = self.notify.notified();
        if self.is_requested() {
            return Ok(());
        }
        notified.await;
        Ok(())
    }

    /// Listen for Ctrl-C and request shutdown.
    #[cfg(not(test))]
    pub(crate) async fn listen(self) {
        if tokio::signal::ctrl_c().await.is_ok() {
            self.request();
        }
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
    let shutdown = Shutdown::default();
    #[cfg(not(test))]
    tokio::spawn(shutdown.clone().listen());
    let revisions = GitRevision;
    let root = support::repo_root(config);
    let local_revision = revisions.local_revision(&root);
    let workflows_clean = revisions.workflows_are_clean(&root);
    let delayed_workflow = config
        .runs_delayed_comment()
        .then(|| load_declaration(&workflows, &root, config, "delayed-pr-comment.yml"));
    let release_workflow = config
        .runs_release_dry_run()
        .then(|| load_declaration(&workflows, &root, config, "release-dry-run.yml"));
    let summary_path = config.step_summary.clone();
    let mut status = ExitStatus::Pass;
    if config.runs_delayed_comment() {
        let token = correlation_token();
        let deps = ScenarioDeps {
            api: &api,
            token: &token,
            dispatched_at: Utc::now(),
            local_revision: local_revision.clone(),
            settle: Duration::from_secs(5),
            shutdown: shutdown.clone(),
            workflows_clean,
            delayed_workflow: delayed_workflow.clone(),
            release_workflow: release_workflow.clone(),
        };
        let outcome = delayed_comment::run(config, &deps).await;
        outcome.report.emit(summary_path.as_deref());
        status = status.merge(outcome.status);
        if outcome.interrupted || shutdown.is_requested() {
            return status;
        }
    }
    if config.runs_release_dry_run() {
        let token = correlation_token();
        let deps = ScenarioDeps {
            api: &api,
            token: &token,
            dispatched_at: Utc::now(),
            local_revision: local_revision.clone(),
            settle: Duration::from_secs(5),
            shutdown: shutdown.clone(),
            workflows_clean,
            delayed_workflow: delayed_workflow.clone(),
            release_workflow: release_workflow.clone(),
        };
        let outcome = release_dry_run::run(config, &deps).await;
        outcome.report.emit(summary_path.as_deref());
        status = status.merge(outcome.status);
        if shutdown.is_requested() {
            return status;
        }
    }
    status
}

/// Load one workflow declaration while the composition edge knows the tree
/// state; the snapshot is reused after any later edit.
fn load_declaration(
    source: &dyn WorkflowSource,
    root: &Path,
    config: &Config,
    file: &str,
) -> Result<runners::DeclaredWorkflow, String> {
    runners::DeclaredWorkflow::load(source, root, &support::workflow_path(config, file))
        .map_err(|error| error.to_string())
}

/// A fresh token that ties a dispatched run to this harness.
fn correlation_token() -> String {
    format!("workflow-smoke-{}", Uuid::new_v4())
}

#[cfg(test)]
mod shutdown_tests;
