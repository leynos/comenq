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
    let run_deadline = start + budget.run_timeout;
    loop {
        let (active, queue_active) =
            active_deadline(run_deadline, run_queued, &waits, budget.queue_timeout);
        let observation = match observe_until(api, run_id, active).await? {
            Observed::Value(observation) => observation,
            Observed::TimedOut if queue_active => {
                return Ok(PollOutcome::QueueTimeout(Observation::unknown(run_id)));
            }
            Observed::TimedOut => return Err(RunError::ObservationTimeout),
        };
        if observation.run.status.as_deref() == Some("completed") {
            return Ok(PollOutcome::Completed(observation));
        }
        let now = Instant::now();
        run_queued = next_run_queue(&observation, run_queued, now);
        waits.observe(&observation.jobs, now);
        if queue_expired(run_queued, &waits, now, budget.queue_timeout) {
            return Ok(PollOutcome::QueueTimeout(observation));
        }
        let elapsed = now.saturating_duration_since(start);
        if elapsed >= budget.run_timeout {
            return Ok(PollOutcome::RunTimeout(observation));
        }
        let sleep = next_sleep(
            SleepInputs {
                waits: &waits,
                run_queued,
                now,
                elapsed,
            },
            budget,
        );
        tokio::time::sleep(sleep).await;
    }
}

/// The result of one bounded observation.
enum Observed {
    /// The observation completed.
    Value(Observation),
    /// The observation did not finish before its deadline.
    TimedOut,
}

async fn observe_until(
    api: &dyn GitHubApi,
    run_id: u64,
    deadline: Instant,
) -> Result<Observed, RunError> {
    match tokio::time::timeout_at(deadline, observe(api, run_id)).await {
        Ok(result) => result.map(Observed::Value),
        Err(_) => Ok(Observed::TimedOut),
    }
}

/// Update the fallback queue timer from the latest observation.
fn next_run_queue(
    observation: &Observation,
    previous: Option<Instant>,
    now: Instant,
) -> Option<Instant> {
    let has_runner = observation.jobs.iter().any(has_runner);
    match observation.run.status.as_deref() {
        Some("queued") if !has_runner => Some(previous.unwrap_or(now)),
        _ => None,
    }
}

fn queue_expired(
    run_queued: Option<Instant>,
    waits: &QueueWaits,
    now: Instant,
    queue_timeout: Duration,
) -> bool {
    run_queued.is_some_and(|since| now.saturating_duration_since(since) >= queue_timeout)
        || waits.exhausted(now)
}

/// The timing state used to choose the next poll sleep.
struct SleepInputs<'a> {
    /// Per-job wait tracking.
    waits: &'a QueueWaits,
    /// The fallback run-level queue timer.
    run_queued: Option<Instant>,
    /// The current time.
    now: Instant,
    /// Time elapsed since polling began.
    elapsed: Duration,
}

fn next_sleep(inputs: SleepInputs<'_>, budget: PollBudget) -> Duration {
    let run_remaining = budget.run_timeout.saturating_sub(inputs.elapsed);
    let run_queue_remaining = inputs.run_queued.map_or(budget.run_timeout, |since| {
        budget
            .queue_timeout
            .saturating_sub(inputs.now.saturating_duration_since(since))
    });
    budget
        .interval
        .min(run_remaining)
        .min(inputs.waits.remaining(inputs.now, run_remaining))
        .min(run_queue_remaining)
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

    /// The earliest time a tracked job's queue budget expires.
    fn next_expiry(&self) -> Option<Instant> {
        self.since.values().map(|since| *since + self.timeout).min()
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

/// The earliest queue deadline, or the run deadline when no queue timer runs.
fn active_deadline(
    run_deadline: Instant,
    run_queued: Option<Instant>,
    waits: &QueueWaits,
    queue_timeout: Duration,
) -> (Instant, bool) {
    let queue_deadline = run_queued
        .map(|since| since + queue_timeout)
        .into_iter()
        .chain(waits.next_expiry())
        .min();
    match queue_deadline {
        Some(queue) if queue <= run_deadline => (queue, true),
        _ => (run_deadline, false),
    }
}

fn has_runner(job: &Job) -> bool {
    job.runner_name
        .as_deref()
        .is_some_and(|name| !name.is_empty())
        || matches!(job.status.as_deref(), Some("in_progress" | "completed"))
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
        let run = match tokio::time::timeout_at(deadline, api.get_run(run_id)).await {
            Ok(Ok(run)) => run,
            Ok(Err(error)) => {
                return Cleanup::Failed(format!("poll after cancellation failed: {error}"));
            }
            Err(_) => break,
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
