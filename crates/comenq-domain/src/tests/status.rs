//! The status rule over every combination of facts that changes its answer.
//!
//! They guard the precedence `isdone` reports, which the daemon's adapter only
//! supplies facts for.

use crate::{PostedFact, RemovalFacts, RequestStatus, StatusFacts, request_status};
use rstest::rstest;

fn posted() -> Option<PostedFact> {
    Some(PostedFact { comment_url: None })
}

/// A record from the facts it carries: unsettled, running, unconfirmed.
fn record(attempt_unsettled: bool, attempt_running: bool, unconfirmed: bool) -> RemovalFacts {
    RemovalFacts {
        attempt_unsettled,
        attempt_running,
        unconfirmed,
    }
}

#[rstest]
#[case::pending_wins(Some(5), posted(), Some(record(false, false, false)), RequestStatus::Queued { eta_seconds: 5 })]
#[case::posted_wins(None, posted(), Some(record(false, false, false)), RequestStatus::Posted { comment_url: None })]
#[case::nothing(None, None, None, RequestStatus::Unknown)]
#[case::removed(None, None, Some(record(false, false, false)), RequestStatus::Removed)]
#[case::left_open(
    None,
    None,
    Some(record(false, false, true)),
    RequestStatus::RemovedUnconfirmed
)]
#[case::running(
    None,
    None,
    Some(record(true, true, false)),
    RequestStatus::RemovalPending
)]
#[case::running_after_doubt(
    None,
    None,
    Some(record(true, true, true)),
    RequestStatus::RemovalPending
)]
#[case::abandoned(
    None,
    None,
    Some(record(true, false, false)),
    RequestStatus::RemovedUnconfirmed
)]
fn facts_decide_the_status(
    #[case] pending_eta: Option<u64>,
    #[case] posted: Option<PostedFact>,
    #[case] removal: Option<RemovalFacts>,
    #[case] expected: RequestStatus,
) {
    let facts = StatusFacts {
        pending_eta,
        posted,
        removal,
    };
    assert_eq!(request_status(facts), expected);
}
