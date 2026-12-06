//! Verification and cleanup for a completed delayed-comment run.
//!
//! Verification is read-only: it inspects the run, its steps, the assigned
//! runners, and the comments. Deletion is a separate, explicitly named
//! operation that the scenario calls only after verification succeeds, or as
//! a best-effort cleanup after a cancellation or a failed verification.

use crate::{
    github::{GitHubApi, IssueComment, Step},
    report::ScenarioReport,
    run::{Cleanup, Observation},
    runners::{self, DeclaredWorkflow},
};

use super::{CommentCheck, Harness, WORKFLOW, support};

/// The step that performs the wait.
const WAIT_STEP: &str = "Validate inputs and wait";
/// The step that posts the comment.
const COMMENT_STEP: &str = "Comment on the pull request";
/// The account that posts a comment with the workflow token.
const COMMENT_AUTHOR: &str = "github-actions[bot]";
/// The label comment mode requires on the pull request.
const REQUIRED_LABEL: &str = "workflow-smoke";

/// Check the side effects of a run whose cleanup is confirmed terminal.
///
/// A dry run must have posted nothing; comment mode must remove the one
/// comment it owns. Returns a failure detail so the scenario can fail even
/// when the terminal status would otherwise be a runner-availability report.
pub(super) async fn cleanup_after_cancel(
    check: &CommentCheck<'_>,
    owned: &crate::run::OwnedRun<'_>,
    report: &mut ScenarioReport,
) -> Option<String> {
    if !owned.cleanup().is_some_and(Cleanup::is_terminal) {
        return None;
    }
    if check.dry_run {
        return confirm_absence(check)
            .await
            .err()
            .map(|detail| format!("comment absence check failed: {detail}"));
    }
    cleanup_token_comment(check, report)
        .await
        .err()
        .map(|detail| format!("comment cleanup failed: {detail}"))
}

/// Verify a completed run without mutating GitHub state.
///
/// Returns the identifier of the comment to remove in comment mode; `None`
/// means the run requested the workflow's dry run.
///
/// # Errors
///
/// Returns a description of the first assertion that failed or of a GitHub
/// API error.
pub(super) async fn verify_completed_run(
    harness: &Harness<'_>,
    check: &CommentCheck<'_>,
    observation: &Observation,
    report: &mut ScenarioReport,
) -> Result<Option<u64>, String> {
    let validation = validate_run(harness, observation, report);
    if check.dry_run {
        return verify_dry_run(check, observation, report, validation).await;
    }
    validation?;
    check_step_conclusion(observation, COMMENT_STEP, "success")?;
    required_token_comment(check).await.map(Some)
}

/// Verify a dry run, checking comment absence even when the run, its runners,
/// its wait, or its skipped step already failed.
async fn verify_dry_run(
    check: &CommentCheck<'_>,
    observation: &Observation,
    report: &mut ScenarioReport,
    validation: Result<(), String>,
) -> Result<Option<u64>, String> {
    let step = check_step_conclusion(observation, COMMENT_STEP, "skipped");
    let absent = confirm_absence(check).await;
    match combine_all([validation, step, absent]) {
        Ok(()) => {
            report
                .notes
                .push("dry run: the comment step was skipped".to_owned());
            Ok(None)
        }
        Err(detail) => Err(detail),
    }
}

fn combine_all<const N: usize>(results: [Result<(), String>; N]) -> Result<(), String> {
    let failures: Vec<String> = results.into_iter().filter_map(Result::err).collect();
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

/// Delete the comment whose presence verification confirmed, then confirm it
/// is gone.
///
/// # Errors
///
/// Returns a description of a failed deletion or a comment that survived it.
pub(super) async fn delete_verified_comment(
    check: &CommentCheck<'_>,
    comment_id: u64,
    report: &mut ScenarioReport,
) -> Result<(), String> {
    delete_comment(check, comment_id, report).await?;
    ensure_no_token_comment(check).await
}

/// Remove an unambiguous token-bearing comment left after a cancellation or a
/// failed verification.
///
/// An empty first listing is re-read after the settle interval, because a
/// terminal run's comment can become visible late. Several matching comments
/// or a comment from another account are left in place and reported, since
/// ownership is uncertain.
///
/// # Errors
///
/// Returns a description of a failed deletion, a comment that survived it, or
/// comments that could not be safely deleted.
pub(super) async fn cleanup_token_comment(
    check: &CommentCheck<'_>,
    report: &mut ScenarioReport,
) -> Result<(), String> {
    let mut comments = list_token_comments(check).await?;
    if comments.is_empty() {
        tokio::time::sleep(check.settle).await;
        comments = list_token_comments(check).await?;
    }
    match comments.as_slice() {
        [] => Ok(()),
        [comment] if comment.user.login == COMMENT_AUTHOR => {
            delete_comment(check, comment.id, report).await?;
            ensure_no_token_comment(check).await
        }
        [comment] => Err(format!(
            "the token-bearing comment was posted by {}, not {COMMENT_AUTHOR}; it was left in place",
            comment.user.login
        )),
        many => Err(format!(
            "found {} token-bearing comments; none was deleted",
            many.len()
        )),
    }
}

fn validate_run(
    harness: &Harness<'_>,
    observation: &Observation,
    report: &mut ScenarioReport,
) -> Result<(), String> {
    if observation.conclusion() != "success" {
        return Err(format!("the run concluded {}", observation.conclusion()));
    }
    verify_runners(harness, observation, report)?;
    check_wait(observation, harness.config.delay_minutes)
}

/// Return the identifier of the one token-bearing comment posted by the
/// workflow, or describe why it is not exactly one.
async fn required_token_comment(check: &CommentCheck<'_>) -> Result<u64, String> {
    let comments = list_token_comments(check).await?;
    match comments.as_slice() {
        [comment] if comment.user.login == COMMENT_AUTHOR => Ok(comment.id),
        [comment] => Err(format!(
            "the comment was posted by {}, not {COMMENT_AUTHOR}",
            comment.user.login
        )),
        [] => Err("expected one token-bearing comment, found 0".to_owned()),
        many => Err(format!(
            "expected one token-bearing comment, found {}",
            many.len()
        )),
    }
}

async fn list_token_comments(check: &CommentCheck<'_>) -> Result<Vec<IssueComment>, String> {
    let comments = check
        .api
        .list_issue_comments(check.pr_number, check.dispatched_at)
        .await
        .map_err(|error| error.to_string())?;
    Ok(comments
        .into_iter()
        .filter(|comment| comment.body.contains(check.token))
        .collect())
}

async fn delete_comment(
    check: &CommentCheck<'_>,
    comment_id: u64,
    report: &mut ScenarioReport,
) -> Result<(), String> {
    check
        .api
        .delete_issue_comment(comment_id)
        .await
        .map_err(|error| error.to_string())?;
    report.cleanup.push(format!("deleted comment {comment_id}"));
    Ok(())
}

/// Re-read the comments after a settle interval and confirm none carries the
/// token, so a comment that GitHub had not indexed yet is not mistaken for an
/// absence or a completed deletion.
async fn recheck_absent(check: &CommentCheck<'_>, failure: &str) -> Result<(), String> {
    if !list_token_comments(check).await?.is_empty() {
        return Err(failure.to_owned());
    }
    tokio::time::sleep(check.settle).await;
    if list_token_comments(check).await?.is_empty() {
        Ok(())
    } else {
        Err(failure.to_owned())
    }
}

async fn ensure_no_token_comment(check: &CommentCheck<'_>) -> Result<(), String> {
    recheck_absent(check, "the comment survived deletion").await
}

fn verify_runners(
    harness: &Harness<'_>,
    observation: &Observation,
    report: &mut ScenarioReport,
) -> Result<(), String> {
    support::bind_revision(
        observation,
        harness.deps.local_revision.as_deref(),
        harness.deps.workflows_clean,
    )?;
    let config = harness.config;
    let declared = DeclaredWorkflow::load(
        harness.deps.workflows,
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
    let signed = completed.signed_duration_since(started);
    let Ok(observed) = signed.to_std() else {
        return Err(format!(
            "the {WAIT_STEP:?} step completed before it started: {signed}"
        ));
    };
    if !support::wait_within_tolerance(observed, delay_minutes) {
        let (lower, upper) = support::wait_bounds(delay_minutes);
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

/// Confirm no token-bearing comment is present, re-reading after a settle
/// interval so a comment GitHub has not indexed yet is not mistaken for an
/// absence.
async fn confirm_absence(check: &CommentCheck<'_>) -> Result<(), String> {
    recheck_absent(check, "the dry run left a token-bearing comment").await
}
