//! Metrics for removal records and the passes that prune them.
//!
//! The store calls these around pruning, so that an operator can see records
//! accumulating or passes failing.

use metrics::{counter, gauge};

const REMOVAL_RECORDS: &str = "comenqd_removal_records";
const PRUNE_PASSES: &str = "comenqd_removal_prune_passes_total";

/// Record the number of removal records on disk without labels.
pub(crate) fn record_removal_records(count: usize) {
    gauge!(REMOVAL_RECORDS).set(count as f64);
}

/// Record a pruning pass over removal records with a fixed outcome label.
pub(crate) fn record_prune_pass(outcome: &'static str) {
    counter!(PRUNE_PASSES, "outcome" => outcome).increment(1);
}

#[cfg(test)]
mod tests {
    //! Tests the names and labels of the removal-record metrics.

    use super::*;
    use metrics::with_local_recorder;
    use metrics_util::debugging::DebuggingRecorder;

    #[test]
    fn records_removal_record_count_and_prune_outcomes() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        with_local_recorder(&recorder, || {
            record_removal_records(12);
            record_prune_pass("removed");
        });
        let metrics = snapshotter.snapshot().into_vec();
        let labels = |name: &str| {
            metrics
                .iter()
                .find(|(key, _, _, _)| key.key().name() == name)
                .map(|(key, _, _, _)| {
                    key.key()
                        .labels()
                        .map(|label| (label.key(), label.value()))
                        .collect::<Vec<_>>()
                })
        };
        assert_eq!(labels(REMOVAL_RECORDS), Some(vec![]));
        assert_eq!(labels(PRUNE_PASSES), Some(vec![("outcome", "removed")]));
    }
}
