//! The release dry-run scenario: dispatch, verify the policy, and check for
//! artefacts.
//!
//! A passing run has a successful metadata job, four successful matrix builds,
//! a skipped publishing job, a successful policy assertion, and no workflow
//! artefacts. An unexpected artefact is reported by identifier and left in
//! place as evidence.

use serde_json::json;

use crate::{
    config::Config,
    github::{GitHubApi, Job},
    report::{ExitStatus, ScenarioReport},
    run::{self, Observation, PollBudget, PollOutcome},
    runners::{self, DeclaredWorkflow, WorkflowSource},
};

use super::{ScenarioDeps, ScenarioOutcome, support};

/// The dispatched workflow.
const WORKFLOW: &str = "release-dry-run.yml";
/// The scenario name in reports.
const SCENARIO: &str = "release-dry-run";
/// The metadata job of the called workflow.
const METADATA_JOB: &str = "release / metadata";
/// The publishing job of the called workflow.
const PUBLISH_JOB: &str = "release / Publish GitHub release";
/// The policy job in the caller.
const POLICY_JOB: &str = "assert-dry-run-policy";
/// The prefix of a matrix build job in the called workflow.
const BUILD_PREFIX: &str = "release / Build ";
/// The number of matrix builds the release workflow declares.
const EXPECTED_BUILDS: usize = 4;

/// Run the release dry-run scenario.
pub(crate) async fn run<'a>(config: &Config, deps: &'a ScenarioDeps<'a>) -> ScenarioOutcome {
    let context = support::ScenarioContext {
        scenario: SCENARIO,
        token: deps.token,
    };
    let inputs = json!({"correlation_id": deps.token});
    let spec = run::DispatchSpec {
        workflow: WORKFLOW,
        git_ref: &config.git_ref,
        token: deps.token,
        budget: poll_budget(config),
    };
    let mut owned = match run::dispatch(deps.api, spec, inputs, deps.dispatched_at).await {
        Ok(owned) => owned,
        Err(error) => {
            return support::failure_without_run(&context, error.to_string());
        }
    };
    let outcome = match owned.poll().await {
        Ok(outcome) => outcome,
        Err(error) => {
            owned.cancel().await;
            return support::failure_with_owned(&context, &owned, error.to_string());
        }
    };
    let observation = outcome.observation().clone();
    let mut report = support::report_for(&context, &owned, &observation);
    if let Some(status) = terminal_status(&outcome, &mut report) {
        if let Some(note) = owned.interruption_note() {
            report
                .notes
                .push(format!("the final observation failed: {note}"));
        }
        return ScenarioOutcome {
            report,
            status,
            interrupted: owned.is_interrupted(),
        };
    }
    let validation = validate_run(config, deps.workflows, &observation, &mut report);
    let artefacts = check_artifacts(deps.api, owned.run_id(), &mut report).await;
    match (validation, artefacts) {
        (Ok(()), Ok(())) => {}
        (Err(detail), Ok(())) | (Ok(()), Err(detail)) => {
            return support::fail(report, detail);
        }
        (Err(validation), Err(artefacts)) => {
            return support::fail(
                report,
                format!("{validation}; artefact check failed: {artefacts}"),
            );
        }
    }
    ScenarioOutcome {
        report,
        status: ExitStatus::Pass,
        interrupted: false,
    }
}

fn validate_run(
    config: &Config,
    workflows: &dyn WorkflowSource,
    observation: &Observation,
    report: &mut ScenarioReport,
) -> Result<(), String> {
    if observation.conclusion() != "success" {
        return Err(format!("the run concluded {}", observation.conclusion()));
    }
    verify_runners(config, workflows, observation, report)?;
    check_structure(&observation.jobs)
}

async fn check_artifacts(
    api: &dyn GitHubApi,
    run_id: u64,
    report: &mut ScenarioReport,
) -> Result<(), String> {
    let artifacts = api
        .list_artifacts(run_id)
        .await
        .map_err(|error| format!("could not list workflow artefacts: {error}"))?;
    if artifacts.is_empty() {
        report
            .notes
            .push("no workflow artefacts were uploaded".to_owned());
        return Ok(());
    }
    let identifiers: Vec<String> = artifacts
        .iter()
        .map(|artifact| format!("{} ({})", artifact.id, artifact.name))
        .collect();
    Err(format!(
        "the dry run left workflow artefacts: {}",
        identifiers.join(", ")
    ))
}

fn poll_budget(config: &Config) -> PollBudget {
    PollBudget {
        queue_timeout: config.queue_timeout,
        run_timeout: config.run_timeout,
        interval: config.poll_interval,
    }
}

fn terminal_status(outcome: &PollOutcome, report: &mut ScenarioReport) -> Option<ExitStatus> {
    match outcome {
        PollOutcome::Completed(_) => None,
        PollOutcome::QueueTimeout(_) => {
            report
                .notes
                .push("no runner was assigned to the queued job".to_owned());
            Some(ExitStatus::RunnerUnavailable)
        }
        PollOutcome::RunTimeout(_) => {
            report
                .notes
                .push("the run exceeded its whole-run timeout".to_owned());
            Some(ExitStatus::Failure)
        }
        PollOutcome::Interrupted(_) => {
            report
                .notes
                .push("the run was interrupted and cancelled".to_owned());
            Some(ExitStatus::Failure)
        }
    }
}

fn verify_runners(
    config: &Config,
    workflows: &dyn WorkflowSource,
    observation: &Observation,
    report: &mut ScenarioReport,
) -> Result<(), String> {
    let declared = DeclaredWorkflow::load(
        workflows,
        &support::repo_root(config),
        &support::workflow_path(config, WORKFLOW),
    )
    .map_err(|error| error.to_string())?;
    let verification = runners::verify(
        &declared,
        &observation.jobs,
        config.expected_label_prefix.as_deref(),
    )
    .map_err(|error| error.to_string())?;
    let note = support::runner_note(&verification);
    report.skipped_jobs = verification.skipped;
    report.notes.push(note);
    Ok(())
}

fn check_structure(jobs: &[Job]) -> Result<(), String> {
    let metadata = find_job(jobs, METADATA_JOB)?;
    require_conclusion(metadata, "success", METADATA_JOB)?;
    let builds: Vec<&Job> = jobs
        .iter()
        .filter(|job| job.name.starts_with(BUILD_PREFIX))
        .collect();
    if builds.len() != EXPECTED_BUILDS {
        return Err(format!(
            "expected {EXPECTED_BUILDS} matrix build jobs, found {}; observed jobs: {:?}",
            builds.len(),
            support::observed_names(jobs)
        ));
    }
    for build in builds {
        require_conclusion(build, "success", &build.name)?;
    }
    let publish = find_job(jobs, PUBLISH_JOB)?;
    require_conclusion(publish, "skipped", PUBLISH_JOB)?;
    let policy = find_job(jobs, POLICY_JOB)?;
    require_conclusion(policy, "success", POLICY_JOB)?;
    Ok(())
}

fn find_job<'a>(jobs: &'a [Job], name: &str) -> Result<&'a Job, String> {
    jobs.iter().find(|job| job.name == name).ok_or_else(|| {
        format!(
            "the {name:?} job is missing; observed jobs: {:?}",
            support::observed_names(jobs)
        )
    })
}

fn require_conclusion(job: &Job, expected: &str, name: &str) -> Result<(), String> {
    if job.conclusion.as_deref() == Some(expected) {
        Ok(())
    } else {
        Err(format!(
            "the {name:?} job concluded {:?}, expected {expected:?}",
            job.conclusion
        ))
    }
}

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
