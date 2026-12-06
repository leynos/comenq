//! Dispatch correlation: proving which run this harness owns.
//!
//! A returned identifier is read back and accepted only once its title
//! carries the token. A dispatch whose response is lost, unparseable, or
//! points at a mismatched title falls back to token discovery. Discovery
//! accepts a unique match only when two consecutive listings agree, reports
//! every candidate on ambiguity, and cancels nothing it cannot prove it owns.

use std::{future::Future, time::Duration};

use chrono::{DateTime, Utc};
use tokio::time::Instant;

use crate::github::{DispatchOutcome, GitHubApi, RunFilter, WorkflowRun};

use super::{OwnedRun, PollBudget, RunError, title_contains};

/// The fixed inputs of one workflow dispatch.
pub(crate) struct DispatchSpec<'a> {
    /// The workflow file name.
    pub(crate) workflow: &'a str,
    /// The branch or tag to dispatch from.
    pub(crate) git_ref: &'a str,
    /// The correlation token.
    pub(crate) token: &'a str,
    /// The polling budget.
    pub(crate) budget: PollBudget,
}

/// Dispatch a workflow and return the run this harness owns.
///
/// `dispatched_at` bounds the run listing that locates an accepted dispatch;
/// the caller supplies it so tests can fix the cut-off.
///
/// # Errors
///
/// Returns a [`RunError`] when dispatch fails, the post-dispatch run listing is
/// empty or ambiguous, or a returned identifier cannot be verified and token
/// discovery also fails.
pub(crate) async fn dispatch<'a>(
    api: &'a dyn GitHubApi,
    spec: DispatchSpec<'_>,
    inputs: serde_json::Value,
    dispatched_at: DateTime<Utc>,
) -> Result<OwnedRun<'a>, RunError> {
    // Tests drive the budgets with a paused clock, so a signal future that
    // never completes keeps the runtime free to advance time.
    #[cfg(test)]
    let shutdown = std::future::pending::<std::io::Result<()>>();
    #[cfg(not(test))]
    let shutdown = tokio::signal::ctrl_c();
    let call = DispatchCall {
        spec,
        inputs,
        dispatched_at,
    };
    dispatch_with(api, call, shutdown).await
}

/// One dispatch request: its fixed spec, inputs, and cut-off.
pub(super) struct DispatchCall<'a> {
    /// The workflow, ref, token, and budget.
    pub(super) spec: DispatchSpec<'a>,
    /// The workflow inputs.
    pub(super) inputs: serde_json::Value,
    /// The dispatch time that bounds discovery.
    pub(super) dispatched_at: DateTime<Utc>,
}

/// Dispatch while remaining interruptible, including during discovery.
pub(super) async fn dispatch_with<'a, F>(
    api: &'a dyn GitHubApi,
    call: DispatchCall<'_>,
    shutdown: F,
) -> Result<OwnedRun<'a>, RunError>
where
    F: Future<Output = std::io::Result<()>>,
{
    tokio::select! {
        biased;
        _ = shutdown => Err(RunError::Interrupted),
        result = dispatch_inner(api, call) => result,
    }
}

async fn dispatch_inner<'a>(
    api: &'a dyn GitHubApi,
    call: DispatchCall<'_>,
) -> Result<OwnedRun<'a>, RunError> {
    let DispatchCall {
        spec,
        inputs,
        dispatched_at,
    } = call;
    match api
        .dispatch_workflow(spec.workflow, spec.git_ref, inputs)
        .await
    {
        Ok(DispatchOutcome::Run { id, html_url }) => {
            verify_returned(
                api,
                &spec,
                DispatchRequest {
                    dispatched_at,
                    id,
                    html_url,
                },
            )
            .await
        }
        // A lost, timed-out, or unparseable response may still have created a
        // run, and a 204 never names one. Ownership is only claimed by a
        // verified title match, so discovery runs before any failure.
        Ok(DispatchOutcome::Accepted) => discover_run(api, &spec, dispatched_at).await,
        Err(error) => match discover_run(api, &spec, dispatched_at).await {
            Ok(owned) => Ok(owned),
            Err(RunError::NoCorrelatedRun) => Err(RunError::DispatchOutcomeUnknown {
                detail: error.to_string(),
            }),
            Err(other) => Err(other),
        },
    }
}

/// The returned identifier and the cut-off it must be verified against.
struct DispatchRequest {
    /// The dispatch time that bounds discovery.
    dispatched_at: DateTime<Utc>,
    /// The run identifier GitHub returned.
    id: u64,
    /// The run's web URL, when GitHub returned one.
    html_url: Option<String>,
}

/// Read a returned identifier back and accept it only once its title carries
/// the token.
///
/// GitHub can reveal a run before its title is populated. A title that is
/// present but does not match, or a run that stays unreadable, is not owned:
/// the harness falls back to token discovery rather than cancelling a run it
/// cannot prove it created.
async fn verify_returned<'a>(
    api: &'a dyn GitHubApi,
    spec: &DispatchSpec<'_>,
    request: DispatchRequest,
) -> Result<OwnedRun<'a>, RunError> {
    let id = request.id;
    let deadline = Instant::now() + spec.budget.queue_timeout;
    match read_returned(api, spec, id, deadline).await {
        ReturnedRead::Owned(run) => Ok(OwnedRun::new(
            api,
            id,
            request.html_url.or(run.html_url),
            spec.budget,
        )),
        ReturnedRead::Mismatch => {
            fallback_to_discovery(
                api,
                spec,
                request,
                "its title did not carry the correlation token".to_owned(),
            )
            .await
        }
        ReturnedRead::Unavailable(detail) => {
            fallback_to_discovery(api, spec, request, detail).await
        }
    }
}

/// What a read back of the returned identifier established.
enum ReturnedRead {
    /// The run carries the token and is owned.
    Owned(WorkflowRun),
    /// The run's title is present but names another token.
    Mismatch,
    /// The run never became readable within the queue budget.
    Unavailable(String),
}

async fn read_returned(
    api: &dyn GitHubApi,
    spec: &DispatchSpec<'_>,
    id: u64,
    deadline: Instant,
) -> ReturnedRead {
    let mut detail: String;
    loop {
        match attempt_read(api, spec, id, deadline).await {
            ReadAttempt::Done(result) => return result,
            ReadAttempt::Retry(error) => detail = error,
        }
        if !sleep_within_budget(deadline, spec.budget.interval).await {
            return ReturnedRead::Unavailable(detail);
        }
    }
}

/// The result of one read attempt.
enum ReadAttempt {
    /// The attempt decided the outcome.
    Done(ReturnedRead),
    /// The read failed and may be retried.
    Retry(String),
}

async fn attempt_read(
    api: &dyn GitHubApi,
    spec: &DispatchSpec<'_>,
    id: u64,
    deadline: Instant,
) -> ReadAttempt {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return ReadAttempt::Done(ReturnedRead::Unavailable(
            "the queue budget expired".to_owned(),
        ));
    }
    match tokio::time::timeout(remaining, api.get_run(id)).await {
        Ok(Ok(run)) if title_contains(&run, spec.token) => {
            ReadAttempt::Done(ReturnedRead::Owned(run))
        }
        Ok(Ok(run)) if run.display_title.is_some() => ReadAttempt::Done(ReturnedRead::Mismatch),
        Ok(Ok(_)) => ReadAttempt::Retry("the run had no title yet".to_owned()),
        Ok(Err(error)) => ReadAttempt::Retry(error.to_string()),
        Err(_) => ReadAttempt::Done(ReturnedRead::Unavailable(
            "the read did not finish inside the queue budget".to_owned(),
        )),
    }
}

/// Sleep one interval if the budget allows; report whether it did.
async fn sleep_within_budget(deadline: Instant, interval: Duration) -> bool {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return false;
    }
    tokio::time::sleep(interval.min(remaining)).await;
    true
}

async fn fallback_to_discovery<'a>(
    api: &'a dyn GitHubApi,
    spec: &DispatchSpec<'_>,
    request: DispatchRequest,
    detail: String,
) -> Result<OwnedRun<'a>, RunError> {
    match discover_run(api, spec, request.dispatched_at).await {
        Ok(owned) => Ok(owned),
        Err(RunError::NoCorrelatedRun) => Err(RunError::UnverifiedReturned {
            run_id: request.id,
            detail,
        }),
        Err(other) => Err(other),
    }
}

/// Find the one run whose title carries the token.
///
/// A candidate is accepted only after two consecutive listings agree on the
/// same single match, so a second run still appearing cannot be mistaken for
/// ownership. An ambiguous listing reports every candidate and cancels none.
async fn discover_run<'a>(
    api: &'a dyn GitHubApi,
    spec: &DispatchSpec<'_>,
    dispatched_at: DateTime<Utc>,
) -> Result<OwnedRun<'a>, RunError> {
    let deadline = Instant::now() + spec.budget.queue_timeout;
    let filter = RunFilter {
        workflow: spec.workflow.to_owned(),
        event: "workflow_dispatch".to_owned(),
        branch: spec.git_ref.to_owned(),
    };
    let mut confirmed = None;
    let mut last_seen = None;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(
                discovery_timeout(Duration::ZERO, last_seen).unwrap_or(RunError::NoCorrelatedRun)
            );
        }
        let runs =
            match tokio::time::timeout(remaining, api.list_runs(&filter, dispatched_at)).await {
                Ok(result) => result?,
                Err(_) => {
                    return Err(discovery_timeout(Duration::ZERO, last_seen)
                        .unwrap_or(RunError::NoCorrelatedRun));
                }
            };
        let matches = matching_runs(&runs, spec.token);
        match classify_listing(&matches, confirmed)? {
            Listing::Own(run) => {
                return Ok(OwnedRun::new(
                    api,
                    run.id,
                    run.html_url.clone(),
                    spec.budget,
                ));
            }
            Listing::Candidate(run_id) => {
                confirmed = Some(run_id);
                last_seen = Some(run_id);
            }
            Listing::Empty => confirmed = None,
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if let Some(error) = discovery_timeout(remaining, last_seen) {
            return Err(error);
        }
        tokio::time::sleep(spec.budget.interval.min(remaining)).await;
    }
}

/// The error to report when the discovery budget has expired.
fn discovery_timeout(remaining: Duration, last_seen: Option<u64>) -> Option<RunError> {
    if !remaining.is_zero() {
        return None;
    }
    Some(last_seen.map_or(RunError::NoCorrelatedRun, |run_id| {
        RunError::UnconfirmedCorrelation { run_id }
    }))
}

/// How one listing treats the runs carrying the token.
enum Listing<'a> {
    /// The same single match seen twice; the run is owned.
    Own(&'a WorkflowRun),
    /// The first sighting of a single match.
    Candidate(u64),
    /// No run carried the token.
    Empty,
}

fn classify_listing<'a>(
    matches: &[&'a WorkflowRun],
    confirmed: Option<u64>,
) -> Result<Listing<'a>, RunError> {
    match matches {
        [run] if confirmed == Some(run.id) => Ok(Listing::Own(run)),
        [run] => Ok(Listing::Candidate(run.id)),
        [] => Ok(Listing::Empty),
        many => Err(RunError::AmbiguousCorrelation {
            count: many.len(),
            run_ids: many.iter().map(|run| run.id).collect(),
        }),
    }
}

/// The runs whose title carries `token` as a delimited segment.
fn matching_runs<'a>(runs: &'a [WorkflowRun], token: &str) -> Vec<&'a WorkflowRun> {
    runs.iter()
        .filter(|run| title_contains(run, token))
        .collect()
}
