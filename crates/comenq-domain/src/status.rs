//! Where one request stands, decided from facts an adapter has gathered.
//!
//! The rule is pure. Reading the queue, the posting history and the removal
//! records, and deciding what to do when one of them cannot be read, belong to
//! the adapter.
//!
//! The daemon calls it to answer a status request, so that the precedence
//! between queue, history and removal record can be tested without a store.

/// What the removal record of an identifier says.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RemovalFacts {
    /// An attempt open at removal has not since been refused.
    pub attempt_unsettled: bool,
    /// That attempt is still running.
    pub attempt_running: bool,
    /// An attempt before it may have created the comment.
    pub unconfirmed: bool,
}

/// A successful post on record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostedFact {
    /// Full comment URL, absent in legacy history.
    pub comment_url: Option<String>,
}

/// Everything known about one identifier.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusFacts {
    /// Seconds until the next attempt, when an entry is pending.
    pub pending_eta: Option<u64>,
    /// The recorded successful post, when there is one.
    pub posted: Option<PostedFact>,
    /// The removal record, when there is one.
    pub removal: Option<RemovalFacts>,
}

/// Where a request stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestStatus {
    /// Still queued, including while being posted or awaiting a retry.
    Queued {
        /// Estimated seconds until the next posting attempt.
        eta_seconds: u64,
    },
    /// The comment was posted.
    Posted {
        /// Full comment URL, absent in legacy history.
        comment_url: Option<String>,
    },
    /// Removed while being posted; the attempt has not ended.
    RemovalPending,
    /// Removed, though an attempt may have created the comment.
    RemovedUnconfirmed,
    /// Removed without being posted.
    Removed,
    /// Nothing on record: never queued, or too old to tell.
    Unknown,
}

/// Decide where a request stands.
///
/// A pending entry wins over everything, then a recorded post, then the
/// removal record. An attempt still running is reported before the doubt left
/// by an earlier one, because it may yet be accepted.
///
/// # Examples
///
/// ```
/// use comenq_domain::{RemovalFacts, RequestStatus, StatusFacts, request_status};
///
/// let facts = StatusFacts {
///     removal: Some(RemovalFacts::default()),
///     ..StatusFacts::default()
/// };
/// assert_eq!(request_status(facts), RequestStatus::Removed);
/// ```
#[must_use]
pub fn request_status(facts: StatusFacts) -> RequestStatus {
    if let Some(eta_seconds) = facts.pending_eta {
        return RequestStatus::Queued { eta_seconds };
    }
    if let Some(PostedFact { comment_url }) = facts.posted {
        return RequestStatus::Posted { comment_url };
    }
    match facts.removal {
        None => RequestStatus::Unknown,
        Some(record) if record.attempt_unsettled && record.attempt_running => {
            RequestStatus::RemovalPending
        }
        Some(record) if record.attempt_unsettled || record.unconfirmed => {
            RequestStatus::RemovedUnconfirmed
        }
        Some(_) => RequestStatus::Removed,
    }
}
