//! Dispatch correlation: proving which run this harness owns.
//!
//! A returned identifier is read back and accepted only once its title
//! carries the token. A dispatch whose response is lost, unparseable, or
//! points at a mismatched title falls back to token discovery. Discovery
//! accepts a unique match only when two consecutive listings agree, reports
//! every candidate on ambiguity, and cancels nothing it cannot prove it owns.

use std::time::Duration;

use chrono::{DateTime, Utc};
use thiserror::Error;
use tokio::time::Instant;

use crate::github::{DispatchOutcome, GitHubApi, GitHubError, RunFilter, WorkflowRun};

use super::{OwnedRun, PollBudget, title_contains};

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
        Ok(DispatchOutcome::Accepted) | Err(_) => discover_run(api, &spec, dispatched_at).await,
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
    let DispatchRequest {
        dispatched_at,
        id,
        html_url,
    } = request;
    let deadline = Instant::now() + spec.budget.queue_timeout;
    loop {
        match api.get_run(id).await {
            Ok(run) if title_contains(&run, spec.token) => {
                return Ok(OwnedRun::new(
                    api,
                    id,
                    html_url.or(run.html_url),
                    spec.budget,
                ));
            }
            Ok(run) if run.display_title.is_some() => break,
            Ok(_) | Err(_) => {}
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        tokio::time::sleep(spec.budget.interval.min(remaining)).await;
    }
    discover_run(api, spec, dispatched_at).await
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
        let runs = api.list_runs(&filter, dispatched_at).await?;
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

/// An error from dispatch correlation or polling.
#[derive(Debug, Error)]
pub(crate) enum RunError {
    /// A GitHub API call failed.
    #[error("GitHub API call failed: {0}")]
    Api(#[from] GitHubError),
    /// No run carried the token.
    #[error("dispatch outcome unknown: no run carried the correlation token")]
    NoCorrelatedRun,
    /// Several runs carried the token; none is cancelled.
    #[error(
        "dispatch matched {count} runs carrying the correlation token \
         (run ids {run_ids:?}); none was cancelled"
    )]
    AmbiguousCorrelation {
        /// The number of matching runs.
        count: usize,
        /// The candidate run identifiers, for manual action.
        run_ids: Vec<u64>,
    },
    /// One run carried the token but the listing did not confirm it twice
    /// before the queue budget expired; it is not cancelled.
    #[error(
        "run {run_id} carried the correlation token, but the listing did not \
         confirm it before the queue budget expired; it was not cancelled"
    )]
    UnconfirmedCorrelation {
        /// The candidate run identifier.
        run_id: u64,
    },
}
