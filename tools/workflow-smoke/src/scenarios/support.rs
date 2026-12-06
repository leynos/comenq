//! Shared report construction and scenario helpers.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use crate::{
    config::Config,
    github::Job,
    report::{ExitStatus, JobReport, ScenarioReport},
    run::{Observation, OwnedRun},
};

use super::ScenarioOutcome;

/// How much a measured wait may differ from the requested wait.
pub(crate) const WAIT_TOLERANCE: Duration = Duration::from_secs(30);

/// The inclusive bounds accepted for a wait of `delay_minutes`.
pub(crate) fn wait_bounds(delay_minutes: u32) -> (Duration, Duration) {
    let requested = Duration::from_secs(u64::from(delay_minutes) * 60);
    (
        requested.saturating_sub(WAIT_TOLERANCE),
        requested.saturating_add(WAIT_TOLERANCE),
    )
}

/// Report whether an observed wait lies inside the accepted bounds.
pub(crate) fn wait_within_tolerance(observed: Duration, delay_minutes: u32) -> bool {
    let (lower, upper) = wait_bounds(delay_minutes);
    (lower..=upper).contains(&observed)
}

/// The checkout's HEAD revision, when it can be read.
///
/// Runner evidence is only meaningful for the revision the harness read its
/// workflow YAML from, so the revision is captured at the composition edge.
pub(crate) fn local_revision(root: &Path) -> Option<String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let revision = String::from_utf8(output.stdout).ok()?;
    let revision = revision.trim();
    (!revision.is_empty()).then(|| revision.to_owned())
}

/// Refuse runner evidence when the run's revision is not the local checkout.
pub(crate) fn bind_revision(observation: &Observation, local: Option<&str>) -> Result<(), String> {
    let Some(local) = local else {
        return Err(
            "the local checkout revision is unknown, so runner evidence cannot be bound to it"
                .to_owned(),
        );
    };
    match observation.run.head_sha.as_deref() {
        Some(head) if head == local => Ok(()),
        Some(head) => Err(format!(
            "the run executed {head}, but the local checkout is {local}; runner evidence \
             would describe different YAML"
        )),
        None => Err("the run did not report the revision it executed".to_owned()),
    }
}

/// The checkout root that local reusable-workflow paths resolve against.
pub(crate) fn repo_root(config: &Config) -> PathBuf {
    config
        .workflow_dir
        .parent()
        .and_then(Path::parent)
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

/// The path of one workflow inside the configured workflow directory.
pub(crate) fn workflow_path(config: &Config, file: &str) -> PathBuf {
    config.workflow_dir.join(file)
}

/// The scenario name and correlation token shared by report helpers.
pub(crate) struct ScenarioContext<'a> {
    /// The scenario name.
    pub(crate) scenario: &'a str,
    /// The correlation token.
    pub(crate) token: &'a str,
}

/// Build the report for a run the harness owned.
pub(crate) fn report_for(
    context: &ScenarioContext<'_>,
    owned: &OwnedRun<'_>,
    observation: &Observation,
) -> ScenarioReport {
    ScenarioReport {
        scenario: context.scenario.to_owned(),
        token: context.token.to_owned(),
        run_id: owned.run_id(),
        html_url: owned.html_url().map(str::to_owned),
        status: observation.status().to_owned(),
        conclusion: observation.conclusion().to_owned(),
        jobs: job_reports(observation),
        skipped_jobs: observation
            .jobs
            .iter()
            .filter(|job| job.is_skipped())
            .map(|job| job.name.clone())
            .collect(),
        failed_steps: failed_steps(observation),
        cleanup: owned
            .cleanup()
            .map(crate::run::Cleanup::describe)
            .into_iter()
            .collect(),
        notes: Vec::new(),
    }
}

/// Build a report for a failure that happened before a run was owned.
pub(crate) fn failure_without_run(
    context: &ScenarioContext<'_>,
    detail: String,
) -> ScenarioOutcome {
    let report = ScenarioReport {
        scenario: context.scenario.to_owned(),
        token: context.token.to_owned(),
        run_id: 0,
        html_url: None,
        status: "not dispatched".to_owned(),
        conclusion: "-".to_owned(),
        jobs: Vec::new(),
        skipped_jobs: Vec::new(),
        failed_steps: Vec::new(),
        cleanup: Vec::new(),
        notes: vec![detail],
    };
    ScenarioOutcome {
        report,
        status: ExitStatus::Failure,
        interrupted: false,
    }
}

/// Build a report for a refused prerequisite, reported as a configuration
/// error.
pub(crate) fn refusal_without_run(
    context: &ScenarioContext<'_>,
    detail: String,
) -> ScenarioOutcome {
    let mut outcome = failure_without_run(context, detail);
    outcome.status = ExitStatus::Config;
    outcome
}

/// Build a failure report for a run the harness owned and then lost.
pub(crate) fn failure_with_owned(
    context: &ScenarioContext<'_>,
    owned: &OwnedRun<'_>,
    detail: String,
) -> ScenarioOutcome {
    let report = ScenarioReport {
        scenario: context.scenario.to_owned(),
        token: context.token.to_owned(),
        run_id: owned.run_id(),
        html_url: owned.html_url().map(str::to_owned),
        status: "polling failed".to_owned(),
        conclusion: "-".to_owned(),
        jobs: Vec::new(),
        skipped_jobs: Vec::new(),
        failed_steps: Vec::new(),
        cleanup: owned
            .cleanup()
            .map(crate::run::Cleanup::describe)
            .into_iter()
            .collect(),
        notes: vec![detail],
    };
    ScenarioOutcome {
        report,
        status: ExitStatus::Failure,
        interrupted: false,
    }
}

/// Build a failure for a dispatch that produced no owned run.
///
/// An uncertain dispatch is reported as such, rather than as a definite
/// "not dispatched", because a workflow may still have been accepted.
pub(crate) fn dispatch_failure(
    context: &ScenarioContext<'_>,
    error: &crate::run::RunError,
) -> ScenarioOutcome {
    let mut outcome = failure_without_run(context, error.to_string());
    // None of these errors establishes that the dispatch call itself was
    // rejected: a workflow may have been accepted even when no run was found.
    outcome.report.status = "dispatch outcome unknown".to_owned();
    if matches!(error, crate::run::RunError::Interrupted) {
        outcome.interrupted = true;
    }
    outcome
}

/// Add a failure detail and return the outcome.
pub(crate) fn fail(mut report: ScenarioReport, detail: String) -> ScenarioOutcome {
    report.notes.push(detail);
    ScenarioOutcome {
        report,
        status: ExitStatus::Failure,
        interrupted: false,
    }
}

fn job_reports(observation: &Observation) -> Vec<JobReport> {
    observation
        .jobs
        .iter()
        .map(|job| JobReport {
            name: job.name.clone(),
            status: job.status.as_deref().unwrap_or("unknown").to_owned(),
            conclusion: job.conclusion.as_deref().unwrap_or("-").to_owned(),
            runner_name: job.runner_name.as_deref().unwrap_or("-").to_owned(),
            runner_group: job.runner_group_name.as_deref().unwrap_or("-").to_owned(),
            labels: job.labels.clone(),
        })
        .collect()
}

fn failed_steps(observation: &Observation) -> Vec<String> {
    observation
        .jobs
        .iter()
        .flat_map(|job| {
            let job_name = job.name.clone();
            job.steps
                .iter()
                .filter(|step| is_failed(step.conclusion.as_deref()))
                .map(move |step| format!("{job_name} / {}", step.name))
        })
        .collect()
}

fn is_failed(conclusion: Option<&str>) -> bool {
    matches!(
        conclusion,
        Some("failure" | "timed_out" | "action_required")
    )
}

/// The names of every observed job, for a structure-mismatch diagnostic.
pub(crate) fn observed_names(jobs: &[Job]) -> Vec<&str> {
    jobs.iter().map(|job| job.name.as_str()).collect()
}

/// Summarise the verified runner assignments for a report.
pub(crate) fn runner_note(verification: &crate::runners::RunnerVerification) -> String {
    let assignments: Vec<String> = verification
        .records
        .iter()
        .map(|record| {
            format!(
                "{} on {} in {} ({})",
                record.name,
                record.runner_name,
                record.runner_group,
                record.labels.join(",")
            )
        })
        .collect();
    if assignments.is_empty() {
        "no runner assignments were checked".to_owned()
    } else {
        format!("verified runners: {}", assignments.join("; "))
    }
}

#[cfg(test)]
mod property_tests;
