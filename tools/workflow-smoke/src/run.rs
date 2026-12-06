//! Dispatch correlation, run polling, and cleanup for owned runs.
//!
//! A dispatch is correlated by a fresh token carried in the run title. A run
//! is owned only after its title has been verified: a returned identifier is
//! read back and checked, and a dispatch whose response is lost, unparseable,
//! or points at a mismatched title falls back to token discovery. Discovery
//! accepts a unique match only when two consecutive listings agree, so a run
//! still appearing or a duplicate title cannot be mistaken for ownership.
//! Nothing is cancelled until ownership has been proven. Polling keeps
//! separate queue and whole-run budgets, and a run that ends without success
//! is cancelled before its failure is reported. Deadlines and sleeps use
//! `tokio::time`, which is the deliberate clock seam; paused-clock tests
//! control it.

use std::{future::Future, time::Duration};

use crate::github::{GitHubApi, Job, WorkflowRun};

mod correlation;
mod error;
mod poll;

pub(crate) use correlation::{DispatchCall, DispatchSpec, dispatch};
pub(crate) use error::RunError;
use poll::{cancel_run, observe, poll_loop};

/// How long the final observation may take after an interruption.
const SHUTDOWN_OBSERVE_TIMEOUT: Duration = Duration::from_secs(5);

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
    /// A placeholder for a run whose state could not be read.
    pub(crate) fn unknown(run_id: u64) -> Self {
        Self {
            run: unknown_run(run_id),
            jobs: Vec::new(),
        }
    }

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
    /// interrupts the harness. The caller decides whether to cancel.
    ///
    /// # Errors
    ///
    /// Returns a [`RunError`] when a GitHub API call fails.
    pub(crate) async fn poll<F>(&mut self, shutdown: F) -> Result<PollOutcome, RunError>
    where
        F: Future<Output = std::io::Result<()>>,
    {
        self.poll_with(shutdown).await
    }

    /// Cancel the owned run unless the poll completed successfully.
    pub(crate) async fn cancel_unless_completed(&mut self, outcome: &PollOutcome) {
        if !matches!(outcome, PollOutcome::Completed(_)) {
            self.cancel().await;
        }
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
                let observation =
                    match tokio::time::timeout(SHUTDOWN_OBSERVE_TIMEOUT, observe(api, run_id)).await
                    {
                        Ok(Ok(observation)) => observation,
                        Ok(Err(error)) => {
                            self.interruption_note = Some(error.to_string());
                            Observation::unknown(run_id)
                        }
                        Err(_) => {
                            self.interruption_note =
                                Some("the final observation timed out".to_owned());
                            Observation::unknown(run_id)
                        }
                    };
                PollOutcome::Interrupted(observation)
            }
        };
        if matches!(outcome, PollOutcome::Interrupted(_)) {
            self.interrupted = true;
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

fn unknown_run(run_id: u64) -> WorkflowRun {
    WorkflowRun {
        id: run_id,
        status: Some("unknown".to_owned()),
        conclusion: None,
        display_title: None,
        head_sha: None,
        html_url: None,
    }
}

/// Report whether `token` appears as a delimited segment of the run title.
///
/// The token is `workflow-smoke-<uuid>`; requiring a boundary on both sides
/// stops a shorter token from matching inside a longer one.
fn title_contains(run: &WorkflowRun, token: &str) -> bool {
    run.display_title.as_deref().is_some_and(|title| {
        title.match_indices(token).any(|(start, _)| {
            let before = title[..start].chars().next_back();
            let after = title[start + token.len()..].chars().next();
            before.is_none_or(is_title_separator) && after.is_none_or(is_title_separator)
        })
    })
}

fn is_title_separator(character: char) -> bool {
    !(character.is_ascii_alphanumeric() || character == '-' || character == '_')
}

#[cfg(test)]
mod cleanup_tests;
#[cfg(test)]
mod correlation_tests;
#[cfg(test)]
mod poll_tests;
#[cfg(test)]
mod queue_property_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
