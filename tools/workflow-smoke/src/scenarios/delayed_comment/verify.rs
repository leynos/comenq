//! Verification and cleanup for a completed delayed-comment run.

use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::{
    config::Config,
    github::{GitHubApi, IssueComment, Step},
    report::ScenarioReport,
    run::{Cleanup, Observation},
    runners::{self, DeclaredWorkflow},
};

use super::{CommentCheck, WORKFLOW, support};

/// The step that performs the wait.
const WAIT_STEP: &str = "Validate inputs and wait";
/// The step that posts the comment.
const COMMENT_STEP: &str = "Comment on the pull request";
/// The account that posts a comment with the workflow token.
const COMMENT_AUTHOR: &str = "github-actions[bot]";
/// The label comment mode requires on the pull request.
const REQUIRED_LABEL: &str = "workflow-smoke";

pub(super) async fn cleanup_after_cancel(
    check: &CommentCheck<'_>,
    owned: &crate::run::OwnedRun<'_>,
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

pub(super) async fn verify_completed_run(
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

/// A refused comment-mode prerequisite, or an API failure while checking it.
pub(super) enum PreconditionError {
    /// The GitHub API could not be read.
    Api(String),
    /// The pull request is closed or lacks the required label.
    Refused(String),
}

pub(super) async fn check_comment_precondition(
    api: &dyn GitHubApi,
    number: u64,
) -> Result<(), PreconditionError> {
    let pull = api
        .get_pull_request(number)
        .await
        .map_err(|error| PreconditionError::Api(error.to_string()))?;
    if pull.state != "open" {
        return Err(PreconditionError::Refused(format!(
            "pull request #{} is {}",
            pull.number, pull.state
        )));
    }
    if !pull.labels.iter().any(|label| label == REQUIRED_LABEL) {
        return Err(PreconditionError::Refused(format!(
            "pull request #{} lacks the {REQUIRED_LABEL} label",
            pull.number
        )));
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
