//! The status rule over every combination of facts that changes its answer.

use crate::{PostedFact, RemovalRecord, RequestStatus, StatusFacts, request_status};
use rstest::rstest;

fn posted() -> Option<PostedFact> {
    Some(PostedFact { comment_url: None })
}

#[rstest]
#[case::pending_wins(Some(5), posted(), RemovalRecord::Plain, false, RequestStatus::Queued { eta_seconds: 5 })]
#[case::posted_wins(None, posted(), RemovalRecord::Plain, false, RequestStatus::Posted { comment_url: None })]
#[case::nothing(None, None, RemovalRecord::Absent, false, RequestStatus::Unknown)]
#[case::removed(None, None, RemovalRecord::Plain, false, RequestStatus::Removed)]
#[case::left_open(
    None,
    None,
    RemovalRecord::Unconfirmed,
    false,
    RequestStatus::RemovedUnconfirmed
)]
#[case::running(
    None,
    None,
    RemovalRecord::PostInProgress,
    true,
    RequestStatus::RemovalPending
)]
#[case::abandoned(
    None,
    None,
    RemovalRecord::PostInProgress,
    false,
    RequestStatus::RemovedUnconfirmed
)]
fn facts_decide_the_status(
    #[case] pending_eta: Option<u64>,
    #[case] posted: Option<PostedFact>,
    #[case] removal: RemovalRecord,
    #[case] attempt_running: bool,
    #[case] expected: RequestStatus,
) {
    let facts = StatusFacts {
        pending_eta,
        posted,
        removal,
        attempt_running,
    };
    assert_eq!(request_status(facts), expected);
}
