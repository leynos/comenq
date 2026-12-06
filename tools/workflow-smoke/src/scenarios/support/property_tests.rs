//! Property tests for the measured-wait tolerance.

use std::time::Duration;

use proptest::prelude::*;

use super::{WAIT_TOLERANCE, wait_within_tolerance};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn a_wait_is_accepted_exactly_inside_the_tolerance(
        delay_minutes in 0u32..=340,
        offset_seconds in -40i64..=40,
    ) {
        let requested = Duration::from_secs(u64::from(delay_minutes) * 60);
        let observed_seconds = i64::try_from(requested.as_secs())
            .expect("a fixture duration fits i64")
            .saturating_add(offset_seconds);
        let observed =
            Duration::from_secs(u64::try_from(observed_seconds.max(0)).expect("non-negative"));
        let lower = requested.saturating_sub(WAIT_TOLERANCE);
        let upper = requested.saturating_add(WAIT_TOLERANCE);
        prop_assert_eq!(
            wait_within_tolerance(observed, delay_minutes),
            (lower..=upper).contains(&observed)
        );
    }
}

#[test]
fn the_tolerance_endpoints_are_inclusive() {
    assert!(wait_within_tolerance(Duration::from_secs(30), 1));
    assert!(wait_within_tolerance(Duration::from_secs(90), 1));
    assert!(!wait_within_tolerance(Duration::from_secs(29), 1));
    assert!(!wait_within_tolerance(Duration::from_secs(91), 1));
    assert!(wait_within_tolerance(Duration::ZERO, 0));
}
