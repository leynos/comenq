//! Retention and the claim left behind by a stopped worker.

use rstest::rstest;

use super::support::seeded_entry;
use crate::{ClaimToken, expired_records};

#[rstest]
#[case::by_number(vec![1, 2], 1, vec![0])]
#[case::whatever_the_order_given(vec![2, 3, 1], 2, vec![2])]
#[case::nothing_kept(vec![1], 0, vec![0])]
#[case::room_for_all(vec![1, 2], 2, vec![])]
fn records_outside_the_newest_expire(
    #[case] sequences: Vec<u64>,
    #[case] keep: usize,
    #[case] expired: Vec<usize>,
) {
    let records = sequences.into_iter().enumerate().collect();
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
