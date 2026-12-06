//! Property tests for per-job runner-wait tracking.

use std::time::Duration;

use proptest::prelude::*;
use tokio::time::Instant;

use crate::github::Job;

use super::poll::QueueWaits;

const TIMEOUT: Duration = Duration::from_secs(20);

fn job(index: usize, waiting: bool) -> Job {
    Job {
        name: format!("job-{index}"),
        status: Some(if waiting { "queued" } else { "completed" }.to_owned()),
        conclusion: (!waiting).then(|| "success".to_owned()),
        runner_name: (!waiting).then(|| "runner-1".to_owned()),
        ..Job::default()
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn timers_start_once_and_reset_when_a_job_stops_waiting(
        increments in prop::collection::vec(0u64..=5, 1..8),
        states in prop::collection::vec(
            (any::<bool>(), any::<bool>(), any::<bool>()),
            1..8,
        ),
    ) {
        let steps = increments.len().min(states.len());
        let base = Instant::now();
        let mut waits = QueueWaits::new(TIMEOUT);
        let mut model: [Option<Instant>; 3] = [None; 3];
        let mut elapsed = 0u64;
        for index in 0..steps {
            elapsed += increments[index];
            let now = base + Duration::from_secs(elapsed);
            let waiting = [states[index].0, states[index].1, states[index].2];
            let jobs: Vec<Job> = waiting
                .iter()
                .enumerate()
                .map(|(slot, &is_waiting)| job(slot, is_waiting))
                .collect();
            waits.observe(&jobs, now);
            for slot in 0..waiting.len() {
                if waiting[slot] {
                    if model[slot].is_none() {
                        model[slot] = Some(now);
                    }
                } else {
                    model[slot] = None;
                }
            }
            let expired = model
                .iter()
                .flatten()
                .any(|since| now.saturating_duration_since(*since) >= TIMEOUT);
            prop_assert_eq!(waits.exhausted(now), expired);
            let fallback = Duration::from_secs(7);
            let remaining = model
                .iter()
                .flatten()
                .map(|since| TIMEOUT.saturating_sub(now.saturating_duration_since(*since)))
                .min()
                .unwrap_or(fallback);
            prop_assert_eq!(waits.remaining(now, fallback), remaining);
        }
    }
}
