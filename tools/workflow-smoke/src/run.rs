//! Dispatch correlation, run polling, and cleanup for owned runs.
//!
//! A dispatch is correlated by a fresh token carried in the run title. When
//! GitHub returns run details, that run is read back and checked; otherwise
//! the runs created after the dispatch are filtered by event, branch, and
//! creation time, and exactly one must carry the token. Polling keeps separate
//! queue and whole-run budgets, and a run that ends without success is
//! cancelled before its failure is reported.

use std::{collections::BTreeMap, future::Future, time::Duration};

use chrono::Utc;
use thiserror::Error;
use tokio::time::Instant;

use crate::github::{DispatchOutcome, GitHubApi, GitHubError, Job, WorkflowRun};

/// How many times a cancellation is confirmed before giving up.
const CANCEL_POLL_ATTEMPTS: u32 = 5;
/// How long the harness waits for a cancellation to be confirmed.
const CANCEL_TIMEOUT: Duration = Duration::from_secs(30);

/// The polling budget for one run.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PollBudget {
    /// How long the run may wait for a runner.
    pub(crate) queue_timeout: Duration,
    /// How long the whole run may take.
    pub(crate) run_timeout: Duration,
    /// How often to poll the run.
    pub(crate) interval: Duration,
}

/// The terminal state of a poll.
#[derive(Debug, Clone)]
pub(crate) enum PollOutcome {
    /// The run finished.
    Completed(Observation),
    /// The run stayed queued without a runner.
    QueueTimeout(Observation),
    /// The run exhausted its whole-run budget.
    RunTimeout(Observation),
    /// The operator interrupted the harness.
    Interrupted(Observation),
}

impl PollOutcome {
    /// The last observation the poll recorded.
    pub(crate) fn observation(&self) -> &Observation {
        match self {
            Self::Completed(observation)
            | Self::QueueTimeout(observation)
            | Self::RunTimeout(observation)
            | Self::Interrupted(observation) => observation,
        }
    }
}

/// The last observed state of a run.
#[derive(Debug, Clone)]
pub(crate) struct Observation {
    /// The run.
    pub(crate) run: WorkflowRun,
    /// The run's jobs.
    pub(crate) jobs: Vec<Job>,
}

impl Observation {
    /// The run status, or `unknown` when GitHub omitted it.
    pub(crate) fn status(&self) -> &str {
        self.run.status.as_deref().unwrap_or("unknown")
    }

    /// The run conclusion, or `none` when GitHub omitted it.
    pub(crate) fn conclusion(&self) -> &str {
        self.run.conclusion.as_deref().unwrap_or("none")
    }
}

/// The result of trying to cancel an owned run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Cleanup {
    /// The run reported a cancelled conclusion.
    Cancelled,
    /// The run completed with a different conclusion before cancellation.
    Completed(String),
    /// The cancellation could not be confirmed.
    Failed(String),
}

impl Cleanup {
    /// Render the cleanup result for a report.
    pub(crate) fn describe(&self) -> String {
        match self {
            Self::Cancelled => "cancelled".to_owned(),
            Self::Completed(conclusion) => {
                format!("run completed with conclusion {conclusion}")
            }
            Self::Failed(detail) => format!("cancellation failed: {detail}"),
        }
    }

    /// Report whether the run is confirmed unable to post anything further.
    pub(crate) fn is_terminal(&self) -> bool {
        matches!(self, Self::Cancelled | Self::Completed(_))
    }
}

/// An owned run that can be cancelled exactly once.
pub(crate) struct OwnedRun<'a> {
    api: &'a dyn GitHubApi,
    run_id: u64,
    html_url: Option<String>,
    budget: PollBudget,
    cleanup: Option<Cleanup>,
    interrupted: bool,
    interruption_note: Option<String>,
}

impl<'a> OwnedRun<'a> {
    fn new(
        api: &'a dyn GitHubApi,
        run_id: u64,
        html_url: Option<String>,
        budget: PollBudget,
    ) -> Self {
        Self {
            api,
            run_id,
            html_url,
            budget,
            cleanup: None,
            interrupted: false,
            interruption_note: None,
        }
    }

    /// The run identifier.
    pub(crate) fn run_id(&self) -> u64 {
        self.run_id
    }

    /// The run's web URL, when GitHub gave one.
    pub(crate) fn html_url(&self) -> Option<&str> {
        self.html_url.as_deref()
    }

    /// The cleanup action taken, when one was needed.
    pub(crate) fn cleanup(&self) -> Option<&Cleanup> {
        self.cleanup.as_ref()
    }

    /// Report whether an operator interrupted the poll.
    pub(crate) fn is_interrupted(&self) -> bool {
        self.interrupted
    }

    /// The error from the final observation during an interruption, if any.
    pub(crate) fn interruption_note(&self) -> Option<&str> {
        self.interruption_note.as_deref()
    }

    /// Follow the run until it finishes, a budget expires, or the operator
    /// interrupts the harness. Any outcome but completion cancels the run.
    ///
    /// # Errors
    ///
    /// Returns a [`RunError`] when a GitHub API call fails.
    pub(crate) async fn poll(&mut self) -> Result<PollOutcome, RunError> {
        // Tests drive the budgets with a paused clock, so a signal future that
        // never completes keeps the runtime free to advance time.
        #[cfg(test)]
        let shutdown = std::future::pending::<std::io::Result<()>>();
        #[cfg(not(test))]
        let shutdown = tokio::signal::ctrl_c();
        self.poll_with(shutdown).await
    }

    async fn poll_with<F>(&mut self, shutdown: F) -> Result<PollOutcome, RunError>
    where
        F: Future<Output = std::io::Result<()>>,
    {
        let api = self.api;
        let run_id = self.run_id;
        let budget = self.budget;
        let outcome = tokio::select! {
            result = poll_loop(api, run_id, budget) => result?,
            _ = shutdown => {
                let observation = match observe(api, run_id).await {
                    Ok(observation) => observation,
                    Err(error) => {
                        self.interruption_note = Some(error.to_string());
                        Observation {
                            run: unknown_run(run_id),
                            jobs: Vec::new(),
                        }
                    }
                };
                PollOutcome::Interrupted(observation)
            }
        };
        if matches!(outcome, PollOutcome::Interrupted(_)) {
            self.interrupted = true;
        }
        if !matches!(outcome, PollOutcome::Completed(_)) {
            self.cancel().await;
        }
        Ok(outcome)
    }

    /// Cancel the owned run and record what happened.
    pub(crate) async fn cancel(&mut self) {
        if self.cleanup.is_none() {
            self.cleanup = Some(cancel_run(self.api, self.run_id, self.budget.interval).await);
        }
    }
}

/// Dispatch a workflow and return the run this harness owns.
///
/// # Errors
///
/// Returns a [`RunError`] when dispatch fails, the returned run does not carry
/// the token, or the post-dispatch run listing is empty or ambiguous.
pub(crate) async fn dispatch<'a>(
    api: &'a dyn GitHubApi,
    workflow: &str,
    git_ref: &str,
    token: &str,
    inputs: serde_json::Value,
    budget: PollBudget,
) -> Result<OwnedRun<'a>, RunError> {
    let dispatched_at = Utc::now();
    match api.dispatch_workflow(workflow, git_ref, inputs).await? {
        DispatchOutcome::Run { id, html_url } => {
            let run = match api.get_run(id).await {
                Ok(run) => run,
                Err(source) => {
                    let cleanup = cancel_run(api, id, budget.interval).await;
                    return Err(RunError::Verification {
                        run_id: id,
                        source,
                        cleanup: cleanup.describe(),
                    });
                }
            };
            if !title_contains(&run, token) {
                let cleanup = cancel_run(api, id, budget.interval).await;
                return Err(RunError::Correlation {
                    run_id: id,
                    cleanup: cleanup.describe(),
                });
            }
            Ok(OwnedRun::new(api, id, html_url.or(run.html_url), budget))
        }
        DispatchOutcome::Accepted => {
            discover_run(api, workflow, git_ref, dispatched_at, token, budget).await
        }
    }
}

async fn discover_run<'a>(
    api: &'a dyn GitHubApi,
    workflow: &str,
    git_ref: &str,
    dispatched_at: chrono::DateTime<Utc>,
    token: &str,
    budget: PollBudget,
) -> Result<OwnedRun<'a>, RunError> {
    let deadline = Instant::now() + budget.queue_timeout;
    loop {
        let runs = api
            .list_runs(workflow, "workflow_dispatch", git_ref, dispatched_at)
            .await?;
        match locate_run(api, runs, token, budget) {
            Err(RunError::NoCorrelatedRun) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(RunError::NoCorrelatedRun);
                }
                tokio::time::sleep(budget.interval.min(remaining)).await;
            }
            result => return result,
        }
    }
}

fn locate_run<'a>(
    api: &'a dyn GitHubApi,
    runs: Vec<WorkflowRun>,
    token: &str,
    budget: PollBudget,
) -> Result<OwnedRun<'a>, RunError> {
    let mut matches = runs.into_iter().filter(|run| title_contains(run, token));
    match (matches.next(), matches.next()) {
        (Some(run), None) => Ok(OwnedRun::new(api, run.id, run.html_url, budget)),
        (None, _) => Err(RunError::NoCorrelatedRun),
        (Some(_), Some(_)) => Err(RunError::AmbiguousCorrelation {
            count: 2 + matches.count(),
        }),
    }
}

fn unknown_run(run_id: u64) -> WorkflowRun {
    WorkflowRun {
        id: run_id,
        status: Some("unknown".to_owned()),
        conclusion: None,
        display_title: None,
        html_url: None,
    }
}

fn title_contains(run: &WorkflowRun, token: &str) -> bool {
    run.display_title
        .as_deref()
        .is_some_and(|title| title.contains(token))
}

async fn observe(api: &dyn GitHubApi, run_id: u64) -> Result<Observation, RunError> {
    let run = api.get_run(run_id).await?;
    let jobs = api.list_jobs(run_id).await?;
    Ok(Observation { run, jobs })
}

async fn poll_loop(
    api: &dyn GitHubApi,
    run_id: u64,
    budget: PollBudget,
) -> Result<PollOutcome, RunError> {
    let start = Instant::now();
    let mut queued_since: BTreeMap<String, Instant> = BTreeMap::new();
    loop {
        let observation = observe(api, run_id).await?;
        if observation.run.status.as_deref() == Some("completed") {
            return Ok(PollOutcome::Completed(observation));
        }
        let now = Instant::now();
        let unfinished: Vec<&Job> = observation
            .jobs
            .iter()
            .filter(|job| !is_finished(job))
            .collect();
        queued_since.retain(|name, _| {
            unfinished
                .iter()
                .any(|job| &job.name == name && job.is_queued_without_runner())
        });
        for job in &unfinished {
            if job.is_queued_without_runner() {
                queued_since.entry(job.name.clone()).or_insert(now);
            }
        }
        if queued_since
            .values()
            .any(|since| now.saturating_duration_since(*since) >= budget.queue_timeout)
        {
            return Ok(PollOutcome::QueueTimeout(observation));
        }
        let elapsed = now.saturating_duration_since(start);
        if elapsed >= budget.run_timeout {
            return Ok(PollOutcome::RunTimeout(observation));
        }
        let run_remaining = budget.run_timeout.saturating_sub(elapsed);
        let queue_remaining = queued_since
            .values()
            .map(|since| {
                budget
                    .queue_timeout
                    .saturating_sub(now.saturating_duration_since(*since))
            })
            .min()
            .unwrap_or(run_remaining);
        tokio::time::sleep(budget.interval.min(run_remaining).min(queue_remaining)).await;
    }
}

fn is_finished(job: &Job) -> bool {
    job.status.as_deref() == Some("completed") || job.conclusion.is_some()
}

async fn cancel_run(api: &dyn GitHubApi, run_id: u64, interval: Duration) -> Cleanup {
    if let Err(error) = api.cancel_run(run_id).await {
        return Cleanup::Failed(format!("cancel request failed: {error}"));
    }
    let deadline = Instant::now() + CANCEL_TIMEOUT;
    for _ in 0..CANCEL_POLL_ATTEMPTS {
        match api.get_run(run_id).await {
            Ok(run) if run.status.as_deref() == Some("completed") => {
                return if run.conclusion.as_deref() == Some("cancelled") {
                    Cleanup::Cancelled
                } else {
                    Cleanup::Completed(run.conclusion.unwrap_or_else(|| "none".to_owned()))
                };
            }
            Ok(_) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                tokio::time::sleep(interval.min(remaining)).await;
            }
            Err(error) => {
                return Cleanup::Failed(format!("poll after cancellation failed: {error}"));
            }
        }
    }
    Cleanup::Failed("run did not report completion after cancellation".to_owned())
}

/// An error from dispatch correlation or polling.
#[derive(Debug, Error)]
pub(crate) enum RunError {
    /// A GitHub API call failed.
    #[error("GitHub API call failed: {0}")]
    Api(#[from] GitHubError),
    /// No run carried the token.
    #[error("dispatch produced no run carrying the correlation token")]
    NoCorrelatedRun,
    /// Several runs carried the token.
    #[error("dispatch matched {count} runs carrying the correlation token")]
    AmbiguousCorrelation {
        /// The number of matching runs.
        count: usize,
    },
    /// The returned run did not carry the token.
    #[error("dispatched run {run_id} does not carry the correlation token; {cleanup}")]
    Correlation {
        /// The run identifier.
        run_id: u64,
        /// What happened when the mismatched run was cancelled.
        cleanup: String,
    },
    /// The returned run could not be read for verification.
    #[error("could not verify dispatched run {run_id}; {cleanup}: {source}")]
    Verification {
        /// The run identifier.
        run_id: u64,
        /// The GitHub API error.
        #[source]
        source: GitHubError,
        /// What happened when the unverified run was cancelled.
        cleanup: String,
    },
}

#[cfg(test)]
mod tests;
