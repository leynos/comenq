//! Property tests for the measured-wait tolerance.

use std::time::Duration;

use proptest::prelude::*;

use super::{WAIT_TOLERANCE, wait_within_tolerance};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn a_wait_is_accepted_exactly_inside_the_tolerance(
        delay_minutes in 0u32..=340,
        observed_seconds in 0u64..=(340 * 60 + 120),
    ) {
        let observed = Duration::from_secs(observed_seconds);
        let requested = Duration::from_secs(u64::from(delay_minutes) * 60);
        let lower = requested.saturating_sub(WAIT_TOLERANCE);
        let upper = requested.saturating_add(WAIT_TOLERANCE);
        prop_assert_eq!(
            wait_within_tolerance(observed, delay_minutes),
            (lower..=upper).contains(&observed)
        );
    }
}
