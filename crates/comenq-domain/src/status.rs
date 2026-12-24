//! Where one request stands, decided from facts an adapter has gathered.
//!
//! The rule is pure. Reading the queue, the posting history and the removal
//! records, and deciding what to do when one of them cannot be read, belong to
//! the adapter.

/// What is on record about an identifier's removal.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RemovalRecord {
    /// No removal is on record.
    #[default]
    Absent,
    /// Removed, with every attempt refused or none made.
    Plain,
    /// Removed after an attempt that may have created the comment.
    Unconfirmed,
    /// Removed during a posting attempt that has not been refused.
    PostInProgress,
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
    /// The removal record.
    pub removal: RemovalRecord,
    /// Whether the attempt open at removal is still running.
    pub attempt_running: bool,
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
/// removal record.
///
/// # Examples
///
/// ```
/// use comenq_domain::{RemovalRecord, RequestStatus, StatusFacts, request_status};
///
/// let facts = StatusFacts {
///     removal: RemovalRecord::Plain,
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
        RemovalRecord::Absent => RequestStatus::Unknown,
        RemovalRecord::Plain => RequestStatus::Removed,
        RemovalRecord::PostInProgress if facts.attempt_running => RequestStatus::RemovalPending,
        RemovalRecord::PostInProgress | RemovalRecord::Unconfirmed => {
            RequestStatus::RemovedUnconfirmed
        }
    }
}
