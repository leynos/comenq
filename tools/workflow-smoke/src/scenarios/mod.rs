//! Scenario selection and top-level orchestration.
//!
//! Each selected scenario dispatches one workflow, follows the run it owns,
//! and reports a pass or a typed failure. The process exit code keeps the most
//! severe scenario status: `3` for an unavailable runner, then `1` for a
//! workflow or assertion failure.

mod delayed_comment;
mod release_dry_run;
mod support;

use crate::{
    config::Config,
    github::OctocrabGitHub,
    report::{self, ExitStatus, ScenarioReport},
};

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

/// Run every selected scenario and return the merged status.
pub(crate) async fn run(config: &Config) -> ExitStatus {
    let api = match OctocrabGitHub::new(&config.token, &config.repo) {
        Ok(api) => api,
        Err(error) => {
            report::write_line(&format!("workflow-smoke: {error}"));
            return ExitStatus::Config;
        }
    };
    let summary_path = report::step_summary_path();
    let mut status = ExitStatus::Pass;
    if config.runs_delayed_comment() {
        let outcome = delayed_comment::run(config, &api).await;
        outcome.report.emit(summary_path.as_deref());
        status = status.merge(outcome.status);
        if outcome.interrupted {
            return status;
        }
    }
    if config.runs_release_dry_run() {
        let outcome = release_dry_run::run(config, &api).await;
        outcome.report.emit(summary_path.as_deref());
        status = status.merge(outcome.status);
    }
    status
}
