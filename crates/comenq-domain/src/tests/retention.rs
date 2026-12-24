//! Retention and the claim left behind by a stopped worker.
//!
//! They pin the two domain rules the daemon relies on when it prunes records
//! and ends or abandons an attempt, without a store.

use rstest::rstest;

use super::support::seeded_entry;
use crate::{AttemptOutcome, ClaimToken, RemovalCandidate, expired_records};

fn candidates(
    records: impl IntoIterator<Item = (Option<u64>, bool, bool)>,
) -> Vec<RemovalCandidate<usize>> {
    records
        .into_iter()
        .enumerate()
        .map(
            |(record, (sequence, hides_earlier_post, post_in_flight))| RemovalCandidate {
                record,
                sequence,
                hides_earlier_post,
                post_in_flight,
            },
        )
        .collect()
}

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
    let records = sequences
        .into_iter()
        .map(|sequence| (Some(sequence), false, false));
    assert_eq!(expired_records(candidates(records), keep), expired);
}

/// The record in the middle is ineligible: it neither goes nor takes the one
/// place, whichever side of the others it would sort.
#[rstest]
#[case::unnumbered((None, false, false))]
#[case::hides_a_newer_number((Some(9), true, false))]
#[case::hides_an_older_number((Some(0), true, false))]
#[case::unnumbered_and_hiding((None, true, false))]
#[case::post_under_way((Some(0), false, true))]
fn an_ineligible_record_neither_expires_nor_takes_a_place(
    #[case] ineligible: (Option<u64>, bool, bool),
) {
    let records = [(Some(1), false, false), ineligible, (Some(2), false, false)];
    assert_eq!(expired_records(candidates(records), 1), vec![0]);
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

#[rstest]
#[case::refused(AttemptOutcome::Refused, false, false)]
#[case::in_doubt(AttemptOutcome::InDoubt, false, true)]
#[case::refused_after_doubt(AttemptOutcome::Refused, true, true)]
fn an_attempt_that_did_not_post_releases_the_claim(
    #[case] outcome: AttemptOutcome,
    #[case] before: bool,
    #[case] after: bool,
) {
    let mut entry = seeded_entry("1a2b3c4d", 0, 1, 0, 0);
    entry.claim_token = Some(ClaimToken::new("held"));
    entry.unconfirmed = before;

    entry.end_attempt(outcome);

    assert_eq!((entry.claim_token, entry.unconfirmed), (None, after));
}
