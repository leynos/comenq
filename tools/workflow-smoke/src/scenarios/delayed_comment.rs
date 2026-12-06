//! The delayed-comment scenario: dispatch, wait, and verify no comment.
//!
//! The default mode requests the workflow's own dry run. The comment step must
//! be skipped and no comment may carry the token. Comment mode is explicit: it
//! requires an open pull request labelled `workflow-smoke`, and it deletes the
//! one token-bearing comment it created, confirming the deletion.

use chrono::{DateTime, Utc};
use serde_json::json;
use uuid::Uuid;

use crate::{
    config::Config,
    github::GitHubApi,
    report::{ExitStatus, ScenarioReport},
    run::{self, PollBudget, PollOutcome},
};

use super::{ScenarioOutcome, support};

mod verify;

use verify::{
    PreconditionError, check_comment_precondition, cleanup_after_cancel, verify_completed_run,
};

/// The dispatched workflow.
const WORKFLOW: &str = "delayed-pr-comment.yml";
/// The scenario name in reports.
const SCENARIO: &str = "delayed-comment";
/// The fixed prefix of the smoke comment body.
const MESSAGE_PREFIX: &str = "workflow-smoke validation token:";

/// Run the delayed-comment scenario.
pub(crate) async fn run(config: &Config, api: &dyn GitHubApi) -> ScenarioOutcome {
    let Some(pr_number) = config.pr_number else {
        return support::failure_without_run(
            &support::ScenarioContext {
                scenario: SCENARIO,
                token: "none",
            },
            "no pull request was configured".to_owned(),
        );
    };
    let dry_run = !config.comment_mode;
    let token = format!("workflow-smoke-{}", Uuid::new_v4());
    let context = support::ScenarioContext {
        scenario: SCENARIO,
        token: &token,
    };
    if !dry_run && let Err(error) = check_comment_precondition(api, pr_number).await {
        return match error {
            PreconditionError::Refused(detail) => support::refusal_without_run(&context, detail),
            PreconditionError::Api(detail) => support::failure_without_run(&context, detail),
        };
    }
    let check = CommentCheck {
        api,
        pr_number,
        token: &token,
        dispatched_at: Utc::now(),
        dry_run,
    };
    let (owned, outcome) = match dispatch_and_poll(config, &check).await {
        Ok(result) => result,
        Err(failure) => return *failure,
    };
    let observation = outcome.observation().clone();
    let mut report = support::report_for(&context, &owned, &observation);
    if let Some(status) = terminal_status(&outcome, &mut report) {
        cleanup_after_cancel(&check, &owned, &mut report).await;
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
    if let Err(detail) = verify_completed_run(config, &check, &observation, &mut report).await {
        return support::fail(report, detail);
    }
    ScenarioOutcome {
        report,
        status: ExitStatus::Pass,
        interrupted: false,
    }
}

async fn dispatch_and_poll<'a>(
    config: &Config,
    check: &CommentCheck<'a>,
) -> Result<(run::OwnedRun<'a>, PollOutcome), Box<ScenarioOutcome>> {
    let inputs = json!({
        "pr_number": check.pr_number.to_string(),
        "delay_minutes": config.delay_minutes.to_string(),
        "message": format!("{MESSAGE_PREFIX} {}", check.token),
        "dry_run": check.dry_run.to_string(),
        "correlation_id": check.token,
    });
    let spec = run::DispatchSpec {
        workflow: WORKFLOW,
        git_ref: &config.git_ref,
        token: check.token,
        budget: poll_budget(config),
    };
    let context = support::ScenarioContext {
        scenario: SCENARIO,
        token: check.token,
    };
    let mut owned = match run::dispatch(check.api, spec, inputs).await {
        Ok(owned) => owned,
        Err(error) => {
            return Err(Box::new(support::failure_without_run(
                &context,
                error.to_string(),
            )));
        }
    };
    let outcome = match owned.poll().await {
        Ok(outcome) => outcome,
        Err(error) => {
            owned.cancel().await;
            let mut failure = support::failure_with_owned(&context, &owned, error.to_string());
            cleanup_after_cancel(check, &owned, &mut failure.report).await;
            return Err(Box::new(failure));
        }
    };
    Ok((owned, outcome))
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
    dispatched_at: DateTime<Utc>,
    /// Whether the run requested the workflow's dry run.
    dry_run: bool,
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
