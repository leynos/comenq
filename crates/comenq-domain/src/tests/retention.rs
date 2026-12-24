//! Retention order and the claim left behind by a stopped worker.

use std::time::{Duration, UNIX_EPOCH};

use rstest::rstest;

use super::support::seeded_entry;
use crate::{ClaimToken, RecordAge, expired_records};

fn unnumbered(seconds: u64) -> RecordAge {
    RecordAge::Unnumbered {
        seconds,
        modified: UNIX_EPOCH + Duration::from_secs(seconds),
    }
}

#[rstest]
#[case::numbered_beats_any_time(
    vec![RecordAge::Numbered(1), unnumbered(u64::from(u32::MAX))], 1, vec![1])]
#[case::by_number(vec![RecordAge::Numbered(1), RecordAge::Numbered(2)], 1, vec![0])]
#[case::ties_are_kept(vec![unnumbered(1), unnumbered(2), unnumbered(2)], 1, vec![0])]
#[case::nothing_kept(vec![unnumbered(1)], 0, vec![0])]
fn records_outside_the_newest_expire(
    #[case] ages: Vec<RecordAge>,
    #[case] keep: usize,
    #[case] expired: Vec<usize>,
) {
    let records = ages.into_iter().enumerate().collect();
    assert_eq!(expired_records(records, keep), expired);
}

#[rstest]
#[case::claimed(true)]
#[case::unclaimed(false)]
fn an_abandoned_claim_leaves_doubt(#[case] claimed: bool) {
    let mut entry = seeded_entry("1a2b3c4d", 0, 1, 0, 0);
    entry.claim_token = claimed.then(|| ClaimToken::new("cut off"));

    assert_eq!(entry.abandon_claim(), claimed);
    assert_eq!(
        (entry.claim_token.is_some(), entry.unconfirmed),
        (false, claimed)
    );
}
