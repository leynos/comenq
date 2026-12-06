//! The delayed-comment scenario: dispatch, wait, and verify no comment.
//!
//! The default mode requests the workflow's own dry run. The comment step must
//! be skipped and no comment may carry the token. Comment mode is explicit: it
//! requires an open pull request labelled `workflow-smoke`, and it deletes the
//! one token-bearing comment it created, confirming the deletion.
//!
//! The scenario is composed from three steps: a precondition check, a
//! dispatch-and-poll step, and a completion step that verifies the run and
//! removes the comment. The correlation token, dispatch time, and settle
//! interval arrive from [`super::ScenarioDeps`]; the run modules use
//! `tokio::time` for budgets, and nothing here reads the wall clock directly.

use serde_json::json;

use crate::{
    config::Config,
    github::GitHubApi,
    report::{ExitStatus, ScenarioReport},
    run::{self, PollBudget, PollOutcome},
};

use super::{ScenarioDeps, ScenarioOutcome, support};

mod verify;

use verify::{
    PreconditionError, check_comment_precondition, cleanup_after_cancel, cleanup_token_comment,
    delete_verified_comment, verify_completed_run,
};

/// The dispatched workflow.
const WORKFLOW: &str = "delayed-pr-comment.yml";
/// The scenario name in reports.
const SCENARIO: &str = "delayed-comment";
/// The fixed prefix of the smoke comment body.
const MESSAGE_PREFIX: &str = "workflow-smoke validation token:";

/// The scenario's configuration and injected dependencies.
struct Harness<'a> {
    /// The validated configuration.
    config: &'a Config,
    /// The injected API, workflow source, token, and dispatch time.
    deps: &'a ScenarioDeps<'a>,
}

/// Run the delayed-comment scenario.
pub(crate) async fn run<'a>(config: &'a Config, deps: &'a ScenarioDeps<'a>) -> ScenarioOutcome {
    let Some(pr_number) = config.pr_number else {
        return support::failure_without_run(
            &support::ScenarioContext {
                scenario: SCENARIO,
                token: "none",
            },
            "no pull request was configured".to_owned(),
        );
    };
    let harness = Harness { config, deps };
    let check = CommentCheck {
        api: deps.api,
        pr_number,
        token: deps.token,
        dispatched_at: deps.dispatched_at,
        dry_run: !config.comment_mode,
        settle: deps.settle,
    };
    if let Some(refusal) = refuse_precondition(&check).await {
        return refusal;
    }
    let (owned, outcome) = match dispatch_and_poll(&harness, &check).await {
        Ok(result) => result,
        Err(failure) => return *failure,
    };
    finish(&harness, &check, owned, outcome).await
}

/// Refuse comment mode early when the pull request is closed or unlabelled.
async fn refuse_precondition(check: &CommentCheck<'_>) -> Option<ScenarioOutcome> {
    if check.dry_run {
        return None;
    }
    let context = context_for(check);
    match check_comment_precondition(check.api, check.pr_number).await {
        Ok(()) => None,
        Err(PreconditionError::Refused(detail)) => {
            Some(support::refusal_without_run(&context, detail))
        }
        Err(PreconditionError::Api(detail)) => Some(support::failure_without_run(&context, detail)),
    }
}

/// Dispatch the workflow and follow the run the harness owns.
async fn dispatch_and_poll<'a>(
    harness: &Harness<'a>,
    check: &CommentCheck<'a>,
) -> Result<(run::OwnedRun<'a>, PollOutcome), Box<ScenarioOutcome>> {
    let inputs = json!({
        "pr_number": check.pr_number.to_string(),
        "delay_minutes": harness.config.delay_minutes.to_string(),
        "message": format!("{MESSAGE_PREFIX} {}", check.token),
        "dry_run": check.dry_run.to_string(),
        "correlation_id": check.token,
    });
    let spec = run::DispatchSpec {
        workflow: WORKFLOW,
        git_ref: &harness.config.git_ref,
        token: check.token,
        budget: poll_budget(harness.config),
    };
    let context = context_for(check);
    let call = run::DispatchCall {
        spec,
        inputs,
        dispatched_at: harness.deps.dispatched_at,
    };
    let mut owned = match run::dispatch(check.api, call, harness.deps.shutdown.shutdown()).await {
        Ok(owned) => owned,
        Err(error) => return Err(dispatch_failure(&context, check, &error)),
    };
    let outcome = match owned.poll(harness.deps.shutdown.shutdown()).await {
        Ok(outcome) => outcome,
        Err(error) => {
            owned.cancel().await;
            let mut failure = support::failure_with_owned(&context, &owned, error.to_string());
            if let Some(detail) = cleanup_after_cancel(check, &owned, &mut failure.report).await {
                failure.report.notes.push(detail);
            }
            return Err(Box::new(failure));
        }
    };
    owned.cancel_unless_completed(&outcome).await;
    Ok((owned, outcome))
}

/// Build the failure for a dispatch that produced no owned run.
fn dispatch_failure(
    context: &support::ScenarioContext<'_>,
    check: &CommentCheck<'_>,
    error: &crate::run::RunError,
) -> Box<ScenarioOutcome> {
    let mut failure = support::dispatch_failure(context, error);
    if !check.dry_run {
        failure.report.notes.push(format!(
            "comment mode: if a run was accepted, it may still post a comment carrying {}; \
             delete it manually",
            check.token
        ));
    }
    Box::new(failure)
}

/// Turn a finished poll into a verified pass or a typed failure.
async fn finish<'a>(
    harness: &Harness<'a>,
    check: &CommentCheck<'a>,
    owned: run::OwnedRun<'a>,
    outcome: PollOutcome,
) -> ScenarioOutcome {
    let observation = outcome.observation().clone();
    let mut report = support::report_for(&context_for(check), &owned, &observation);
    if let Some(status) = terminal_status(&outcome, &mut report) {
        let side_effect = cleanup_after_cancel(check, &owned, &mut report).await;
        if let Some(note) = owned.interruption_note() {
            report
                .notes
                .push(format!("the final observation failed: {note}"));
        }
        return match side_effect {
            Some(detail) => {
                let mut outcome = support::fail(report, detail);
                outcome.interrupted = owned.is_interrupted();
                outcome
            }
            None => ScenarioOutcome {
                report,
                status,
                interrupted: owned.is_interrupted(),
            },
        };
    }
    finish_completed(harness, check, &observation, report).await
}

/// Verify a completed run, remove its comment, and report the outcome.
async fn finish_completed<'a>(
    harness: &Harness<'a>,
    check: &CommentCheck<'a>,
    observation: &run::Observation,
    mut report: ScenarioReport,
) -> ScenarioOutcome {
    let comment = match verify_completed_run(harness, check, observation, &mut report).await {
        Ok(comment) => comment,
        Err(detail) => {
            // A dry run that left a comment is evidence of a workflow fault;
            // leave it in place. Comment mode is responsible for its comment.
            let detail = if check.dry_run {
                detail
            } else {
                match cleanup_token_comment(check, &mut report).await {
                    Ok(()) => detail,
                    Err(cleanup) => format!("{detail}; cleanup also failed: {cleanup}"),
                }
            };
            return support::fail(report, detail);
        }
    };
    if let Some(comment_id) = comment
        && let Err(detail) = delete_verified_comment(check, comment_id, &mut report).await
    {
        return support::fail(report, detail);
    }
    ScenarioOutcome {
        report,
        status: ExitStatus::Pass,
        interrupted: false,
    }
}

fn context_for<'a>(check: &'a CommentCheck<'_>) -> support::ScenarioContext<'a> {
    support::ScenarioContext {
        scenario: SCENARIO,
        token: check.token,
    }
}

/// The inputs comment-mode verification needs after the run completes.
struct CommentCheck<'a> {
    /// The GitHub API.
    api: &'a dyn GitHubApi,
    /// The pull request number.
    pr_number: u64,
    /// The correlation token.
    token: &'a str,
    /// When the dispatch was requested.
    dispatched_at: chrono::DateTime<chrono::Utc>,
    /// Whether the run requested the workflow's dry run.
    dry_run: bool,
    /// How long to wait before re-reading comments.
    settle: std::time::Duration,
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

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod timeout_tests;
#[cfg(test)]
mod verification_tests;
