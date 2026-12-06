//! Polling, queue-wait tracking, and cancellation confirmation.

use std::{collections::BTreeMap, time::Duration};

use tokio::time::Instant;

use crate::github::{GitHubApi, Job, WorkflowRun};

use super::{Cleanup, Observation, PollBudget, PollOutcome, RunError};

/// How many times a cancellation is confirmed before giving up.
const CANCEL_POLL_ATTEMPTS: u32 = 5;
/// How long the harness waits for a cancellation to be confirmed.
const CANCEL_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) async fn observe(api: &dyn GitHubApi, run_id: u64) -> Result<Observation, RunError> {
    let run = api.get_run(run_id).await?;
    let jobs = api.list_jobs(run_id).await?;
    Ok(Observation { run, jobs })
}

pub(super) async fn poll_loop(
    api: &dyn GitHubApi,
    run_id: u64,
    budget: PollBudget,
) -> Result<PollOutcome, RunError> {
    let mut waits = QueueWaits::new(budget.queue_timeout);
    let mut run_queued: Option<Instant> = None;
    let start = Instant::now();
    let deadline = start + budget.run_timeout;
    loop {
        // A slow API call must not silently extend the whole-run budget.
        let observation = match tokio::time::timeout_at(deadline, observe(api, run_id)).await {
            Ok(result) => result?,
            Err(_) => return Ok(PollOutcome::RunTimeout(Observation::unknown(run_id))),
        };
        if observation.run.status.as_deref() == Some("completed") {
            return Ok(PollOutcome::Completed(observation));
        }
        let now = Instant::now();
        // A queued run can be observed before its jobs are listed, so the run
        // itself starts the queue timer until a job acquires a runner.
        run_queued = match observation.run.status.as_deref() {
            Some("queued") => Some(run_queued.unwrap_or(now)),
            _ => None,
        };
        waits.observe(&observation.jobs, now);
        if run_queued
            .is_some_and(|since| now.saturating_duration_since(since) >= budget.queue_timeout)
            || waits.exhausted(now)
        {
            return Ok(PollOutcome::QueueTimeout(observation));
        }
        let elapsed = now.saturating_duration_since(start);
        if elapsed >= budget.run_timeout {
            return Ok(PollOutcome::RunTimeout(observation));
        }
        let run_queue_remaining = run_queued.map_or(budget.run_timeout, |since| {
            budget
                .queue_timeout
                .saturating_sub(now.saturating_duration_since(since))
        });
        let sleep = budget
            .interval
            .min(budget.run_timeout.saturating_sub(elapsed))
            .min(waits.remaining(now, budget.run_timeout.saturating_sub(elapsed)))
            .min(run_queue_remaining);
        tokio::time::sleep(sleep).await;
    }
}

/// Per-job runner-wait tracking, so one continuously queued job can time out
/// while other jobs are still running.
pub(super) struct QueueWaits {
    timeout: Duration,
    since: BTreeMap<String, Instant>,
}

impl QueueWaits {
    pub(super) fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            since: BTreeMap::new(),
        }
    }

    /// Refresh the map: start a timer for each job waiting runner-free, and
    /// drop entries for jobs that finished or acquired a runner.
    pub(super) fn observe(&mut self, jobs: &[Job], now: Instant) {
        let waiting: Vec<&str> = jobs
            .iter()
            .filter(|job| !is_finished(job) && job.is_queued_without_runner())
            .map(|job| job.name.as_str())
            .collect();
        self.since
            .retain(|name, _| waiting.contains(&name.as_str()));
        for name in waiting {
            self.since.entry(name.to_owned()).or_insert(now);
        }
    }

    /// Report whether any job has waited at least the queue timeout.
    pub(super) fn exhausted(&self, now: Instant) -> bool {
        self.since
            .values()
            .any(|since| now.saturating_duration_since(*since) >= self.timeout)
    }

    /// The shortest remaining wait across the tracked jobs.
    pub(super) fn remaining(&self, now: Instant, fallback: Duration) -> Duration {
        self.since
            .values()
            .map(|since| {
                self.timeout
                    .saturating_sub(now.saturating_duration_since(*since))
            })
            .min()
            .unwrap_or(fallback)
    }
}

fn is_finished(job: &Job) -> bool {
    job.status.as_deref() == Some("completed") || job.conclusion.is_some()
}

pub(super) async fn cancel_run(api: &dyn GitHubApi, run_id: u64, interval: Duration) -> Cleanup {
    if let Err(error) = api.cancel_run(run_id).await {
        return cancel_error_cleanup(api, run_id, &error).await;
    }
    let deadline = Instant::now() + CANCEL_TIMEOUT;
    for _ in 0..CANCEL_POLL_ATTEMPTS {
        let run = match api.get_run(run_id).await {
            Ok(run) => run,
            Err(error) => {
                return Cleanup::Failed(format!("poll after cancellation failed: {error}"));
            }
        };
        if run.status.as_deref() == Some("completed") {
            return completed_cleanup(&run);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        tokio::time::sleep(interval.min(remaining)).await;
    }
    Cleanup::Failed("run did not report completion after cancellation".to_owned())
}

async fn cancel_error_cleanup(
    api: &dyn GitHubApi,
    run_id: u64,
    error: &crate::github::GitHubError,
) -> Cleanup {
    match api.get_run(run_id).await {
        Ok(run) if run.status.as_deref() == Some("completed") => completed_cleanup(&run),
        _ => Cleanup::Failed(format!("cancel request failed: {error}")),
    }
}

fn completed_cleanup(run: &WorkflowRun) -> Cleanup {
    match run.conclusion.as_deref() {
        Some("cancelled") => Cleanup::Cancelled,
        other => Cleanup::Completed(other.unwrap_or("none").to_owned()),
    }
}
