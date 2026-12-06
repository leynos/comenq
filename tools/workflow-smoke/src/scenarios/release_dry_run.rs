//! The release dry-run scenario: dispatch, verify the policy, and check for
//! releases and artefacts.
//!
//! A passing run has a successful metadata job, four successful matrix builds,
//! a skipped publishing job, a successful policy assertion, no new release or
//! asset, and no workflow artefacts. The release baseline is captured before
//! dispatch and consulted after completion or a confirmed cancellation.
//! Unexpected evidence is reported by identifier and left in place.

use serde_json::json;

use crate::{
    config::Config,
    github::{GitHubApi, Job},
    release_baseline::ReleaseBaseline,
    report::{ExitStatus, ScenarioReport},
    run::{self, Observation, PollBudget, PollOutcome},
    runners::{self, DeclaredWorkflow},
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
/// The matrix builds the release workflow declares.
const EXPECTED_BUILDS: [&str; 4] = [
    "release / Build comenq for x86_64-unknown-linux-gnu",
    "release / Build comenqd for x86_64-unknown-linux-gnu",
    "release / Build comenq for aarch64-unknown-linux-gnu",
    "release / Build comenqd for aarch64-unknown-linux-gnu",
];

/// Run the release dry-run scenario.
pub(crate) async fn run<'a>(config: &Config, deps: &'a ScenarioDeps<'a>) -> ScenarioOutcome {
    let baseline = match capture_baseline(deps).await {
        Ok(baseline) => baseline,
        Err(failure) => return *failure,
    };
    let (owned, outcome) = match dispatch_and_poll(config, deps, &baseline).await {
        Ok(result) => result,
        Err(failure) => return *failure,
    };
    finish(config, deps, &baseline, Finished { owned, outcome }).await
}

/// A run the harness owned and the poll that ended it.
struct Finished<'a> {
    /// The owned run.
    owned: run::OwnedRun<'a>,
    /// The terminal poll outcome.
    outcome: PollOutcome,
}

/// Record the visible releases before anything is dispatched.
async fn capture_baseline(
    deps: &ScenarioDeps<'_>,
) -> Result<ReleaseBaseline, Box<ScenarioOutcome>> {
    let context = support::ScenarioContext {
        scenario: SCENARIO,
        token: deps.token,
    };
    ReleaseBaseline::capture_visible(deps.api)
        .await
        .map_err(|error| {
            Box::new(support::failure_without_run(
                &context,
                format!("could not record the release baseline: {error}"),
            ))
        })
}

/// Dispatch the workflow and follow the run, checking side effects if the poll
/// itself fails.
async fn dispatch_and_poll<'a>(
    config: &Config,
    deps: &'a ScenarioDeps<'a>,
    baseline: &ReleaseBaseline,
) -> Result<(run::OwnedRun<'a>, PollOutcome), Box<ScenarioOutcome>> {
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
    let call = run::DispatchCall {
        spec,
        inputs,
        dispatched_at: deps.dispatched_at,
    };
    let mut owned = match run::dispatch(deps.api, call, deps.shutdown.shutdown()).await {
        Ok(owned) => owned,
        Err(error) => {
            return Err(Box::new(support::dispatch_failure(&context, &error)));
        }
    };
    let outcome = match owned.poll(deps.shutdown.shutdown()).await {
        Ok(outcome) => outcome,
        Err(error) => {
            owned.cancel().await;
            let mut failure = support::failure_with_owned(&context, &owned, error.to_string());
            let side_effects =
                check_side_effects(deps.api, baseline, &owned, &mut failure.report).await;
            return Err(Box::new(combine_failure(failure, side_effects)));
        }
    };
    owned.cancel_unless_completed(&outcome).await;
    Ok((owned, outcome))
}

/// Validate the finished run and every side effect, then build the outcome.
async fn finish<'a>(
    config: &Config,
    deps: &'a ScenarioDeps<'a>,
    baseline: &ReleaseBaseline,
    finished: Finished<'a>,
) -> ScenarioOutcome {
    let Finished { owned, outcome } = finished;
    let context = support::ScenarioContext {
        scenario: SCENARIO,
        token: deps.token,
    };
    let observation = outcome.observation().clone();
    let mut report = support::report_for(&context, &owned, &observation);
    report.notes.push(baseline.visibility_note());
    let validation = match terminal_status(&outcome, &mut report) {
        Some(status) => Err((status, owned.interruption_note().map(str::to_owned))),
        None => validate_run(config, deps, &observation, &mut report)
            .map_err(|detail| (ExitStatus::Failure, Some(detail))),
    };
    let side_effects = check_side_effects(deps.api, baseline, &owned, &mut report).await;
    finish_outcome(&owned, report, validation, side_effects)
}

fn finish_outcome(
    owned: &run::OwnedRun<'_>,
    mut report: ScenarioReport,
    validation: Result<(), (ExitStatus, Option<String>)>,
    side_effects: Result<(), String>,
) -> ScenarioOutcome {
    if let Err((status, note)) = validation {
        if let Some(note) = note {
            report.notes.push(note);
        }
        return match side_effects {
            Ok(()) => ScenarioOutcome {
                report,
                status,
                interrupted: owned.is_interrupted(),
            },
            Err(detail) => support::fail(report, detail),
        };
    }
    match side_effects {
        Ok(()) => ScenarioOutcome {
            report,
            status: ExitStatus::Pass,
            interrupted: false,
        },
        Err(detail) => support::fail(report, detail),
    }
}

/// Report any release, asset, or workflow artefact the run left behind.
async fn check_side_effects(
    api: &dyn GitHubApi,
    baseline: &ReleaseBaseline,
    owned: &run::OwnedRun<'_>,
    report: &mut ScenarioReport,
) -> Result<(), String> {
    let releases = baseline
        .additions_now(api)
        .await
        .map_err(|error| format!("could not list releases: {error}"));
    let artefacts = check_artifacts(api, owned.run_id(), report).await;
    match (releases, artefacts) {
        (Ok(additions), Ok(())) if additions.is_empty() => Ok(()),
        (Ok(additions), Ok(())) => Err(format!("the dry run created {}", additions.join(", "))),
        (Ok(additions), Err(artefacts)) if additions.is_empty() => Err(artefacts),
        (Ok(additions), Err(artefacts)) => Err(format!(
            "the dry run created {}; artefact check failed: {artefacts}",
            additions.join(", ")
        )),
        (Err(releases), Ok(())) => Err(releases),
        (Err(releases), Err(artefacts)) => {
            Err(format!("{releases}; artefact check failed: {artefacts}"))
        }
    }
}

fn combine_failure(
    mut outcome: ScenarioOutcome,
    side_effects: Result<(), String>,
) -> ScenarioOutcome {
    match side_effects {
        Ok(()) => outcome,
        Err(detail) => {
            outcome.report.notes.push(detail);
            ScenarioOutcome {
                status: ExitStatus::Failure,
                ..outcome
            }
        }
    }
}

fn validate_run(
    config: &Config,
    deps: &ScenarioDeps<'_>,
    observation: &Observation,
    report: &mut ScenarioReport,
) -> Result<(), String> {
    if observation.conclusion() != "success" {
        return Err(format!("the run concluded {}", observation.conclusion()));
    }
    verify_runners(config, deps, observation, report)?;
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
    deps: &ScenarioDeps<'_>,
    observation: &Observation,
    report: &mut ScenarioReport,
) -> Result<(), String> {
    support::bind_revision(
        observation,
        deps.local_revision.as_deref(),
        deps.workflows_clean,
    )?;
    let declared = DeclaredWorkflow::load(
        deps.workflows,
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
    for name in EXPECTED_BUILDS {
        let build = find_job(jobs, name)?;
        require_conclusion(build, "success", name)?;
    }
    let observed_builds = jobs
        .iter()
        .filter(|job| job.name.starts_with(BUILD_PREFIX))
        .count();
    if observed_builds != EXPECTED_BUILDS.len() {
        return Err(format!(
            "expected {} distinct matrix build jobs, found {}; observed jobs: {:?}",
            EXPECTED_BUILDS.len(),
            observed_builds,
            support::observed_names(jobs)
        ));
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
mod side_effect_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
