//! The delayed-comment scenario: dispatch, wait, and verify no comment.
//!
//! The default mode requests the workflow's own dry run. The comment step must
//! be skipped and no comment may carry the token. Comment mode is explicit: it
//! requires an open pull request labelled `workflow-smoke`, and it deletes the
//! one token-bearing comment it created, confirming the deletion.

use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::json;
use uuid::Uuid;

use crate::{
    config::Config,
    github::{GitHubApi, IssueComment, Step},
    report::{ExitStatus, ScenarioReport},
    run::{self, Cleanup, Observation, PollBudget, PollOutcome},
    runners::{self, DeclaredWorkflow},
};

use super::{ScenarioOutcome, support};

/// The dispatched workflow.
const WORKFLOW: &str = "delayed-pr-comment.yml";
/// The scenario name in reports.
const SCENARIO: &str = "delayed-comment";
/// The fixed prefix of the smoke comment body.
const MESSAGE_PREFIX: &str = "workflow-smoke validation token:";
/// The label comment mode requires on the pull request.
const REQUIRED_LABEL: &str = "workflow-smoke";
/// The step that performs the wait.
const WAIT_STEP: &str = "Validate inputs and wait";
/// The step that posts the comment.
const COMMENT_STEP: &str = "Comment on the pull request";
/// The account that posts a comment with the workflow token.
const COMMENT_AUTHOR: &str = "github-actions[bot]";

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
    if !dry_run && let Err(detail) = check_comment_precondition(api, pr_number).await {
        return support::failure_without_run(&context, detail);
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

async fn cleanup_after_cancel(
    check: &CommentCheck<'_>,
    owned: &run::OwnedRun<'_>,
    report: &mut ScenarioReport,
) {
    if check.dry_run || !owned.cleanup().is_some_and(Cleanup::is_terminal) {
        return;
    }
    if let Err(detail) = cleanup_comment(check, report, false).await {
        report
            .notes
            .push(format!("comment cleanup failed: {detail}"));
    }
}

async fn verify_completed_run(
    config: &Config,
    check: &CommentCheck<'_>,
    observation: &Observation,
    report: &mut ScenarioReport,
) -> Result<(), String> {
    if check.dry_run {
        validate_run(config, observation, report)?;
        check_step_conclusion(observation, COMMENT_STEP, "skipped")?;
        assert_no_token_comment(check.api, check.pr_number, check.token, check.dispatched_at)
            .await?;
        report
            .notes
            .push("dry run: the comment step was skipped".to_owned());
        return Ok(());
    }
    let mut validation = validate_run(config, observation, report);
    if validation.is_ok()
        && let Err(detail) = check_step_conclusion(observation, COMMENT_STEP, "success")
    {
        validation = Err(detail);
    }
    let require_comment = validation.is_ok();
    let cleanup = cleanup_comment(check, report, require_comment).await;
    combine(validation, cleanup)
}

fn validate_run(
    config: &Config,
    observation: &Observation,
    report: &mut ScenarioReport,
) -> Result<(), String> {
    if observation.conclusion() != "success" {
        return Err(format!("the run concluded {}", observation.conclusion()));
    }
    verify_runners(config, observation, report)?;
    check_wait(observation, config.delay_minutes)
}

async fn cleanup_comment(
    check: &CommentCheck<'_>,
    report: &mut ScenarioReport,
    require_comment: bool,
) -> Result<(), String> {
    let comments = check
        .api
        .list_issue_comments(check.pr_number, check.dispatched_at)
        .await
        .map_err(|error| error.to_string())?;
    let matching: Vec<&IssueComment> = comments
        .iter()
        .filter(|comment| comment.body.contains(check.token))
        .collect();
    if matching.is_empty() {
        return if require_comment {
            Err("expected one token-bearing comment, found 0".to_owned())
        } else {
            Ok(())
        };
    }
    if matching.len() != 1 {
        return Err(format!(
            "expected one token-bearing comment, found {}",
            matching.len()
        ));
    }
    let Some(comment) = matching.first() else {
        return Err("the token-bearing comment disappeared".to_owned());
    };
    if comment.user.login != COMMENT_AUTHOR {
        return Err(format!(
            "the comment was posted by {}, not {COMMENT_AUTHOR}",
            comment.user.login
        ));
    }
    check
        .api
        .delete_issue_comment(comment.id)
        .await
        .map_err(|error| error.to_string())?;
    report
        .cleanup
        .push(format!("deleted comment {}", comment.id));
    let after = check
        .api
        .list_issue_comments(check.pr_number, check.dispatched_at)
        .await
        .map_err(|error| error.to_string())?;
    if after
        .iter()
        .any(|comment| comment.body.contains(check.token))
    {
        return Err("the comment survived deletion".to_owned());
    }
    Ok(())
}

fn combine(validation: Result<(), String>, cleanup: Result<(), String>) -> Result<(), String> {
    match (validation, cleanup) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Err(validation), Err(cleanup)) => {
            Err(format!("{validation}; cleanup also failed: {cleanup}"))
        }
    }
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
    observation: &Observation,
    report: &mut ScenarioReport,
) -> Result<(), String> {
    let declared = DeclaredWorkflow::load(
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

fn check_wait(observation: &Observation, delay_minutes: u32) -> Result<(), String> {
    let step = find_step(observation, WAIT_STEP)
        .ok_or_else(|| format!("the {WAIT_STEP:?} step is missing"))?;
    let Some(started) = step.started_at else {
        return Err(format!("the {WAIT_STEP:?} step has no start timestamp"));
    };
    let Some(completed) = step.completed_at else {
        return Err(format!(
            "the {WAIT_STEP:?} step has no completion timestamp"
        ));
    };
    let observed = completed
        .signed_duration_since(started)
        .to_std()
        .unwrap_or_default();
    let requested = Duration::from_secs(u64::from(delay_minutes) * 60);
    let lower = requested.saturating_sub(support::WAIT_TOLERANCE);
    let upper = requested.saturating_add(support::WAIT_TOLERANCE);
    if observed < lower || observed > upper {
        return Err(format!(
            "the wait step lasted {observed:?}, outside the accepted range {lower:?}..={upper:?}"
        ));
    }
    Ok(())
}

fn check_step_conclusion(
    observation: &Observation,
    name: &str,
    expected: &str,
) -> Result<(), String> {
    let step =
        find_step(observation, name).ok_or_else(|| format!("the {name:?} step is missing"))?;
    if step.conclusion.as_deref() == Some(expected) {
        Ok(())
    } else {
        Err(format!(
            "the {name:?} step concluded {:?}, expected {expected:?}",
            step.conclusion
        ))
    }
}

fn find_step<'a>(observation: &'a Observation, name: &str) -> Option<&'a Step> {
    observation
        .jobs
        .iter()
        .flat_map(|job| &job.steps)
        .find(|step| step.name == name)
}

async fn check_comment_precondition(api: &dyn GitHubApi, number: u64) -> Result<(), String> {
    let pull = api
        .get_pull_request(number)
        .await
        .map_err(|error| error.to_string())?;
    if pull.state != "open" {
        return Err(format!("pull request #{} is {}", pull.number, pull.state));
    }
    if !pull.labels.iter().any(|label| label == REQUIRED_LABEL) {
        return Err(format!(
            "pull request #{} lacks the {REQUIRED_LABEL} label",
            pull.number
        ));
    }
    Ok(())
}

async fn assert_no_token_comment(
    api: &dyn GitHubApi,
    number: u64,
    token: &str,
    since: DateTime<Utc>,
) -> Result<(), String> {
    let comments = api
        .list_issue_comments(number, since)
        .await
        .map_err(|error| error.to_string())?;
    if comments.iter().any(|comment| comment.body.contains(token)) {
        Err("the dry run left a token-bearing comment".to_owned())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
