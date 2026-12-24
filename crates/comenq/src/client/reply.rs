//! The one payload a successful daemon reply carries.
//!
//! Every one-shot command reads its reply through [`payload`], so that a reply
//! mixing payloads is refused whichever command asked, and a new field cannot
//! be added to [`Response`] without being accounted for here.

use super::ClientError;
use comenq_lib::protocol::{HistoryCursor, HistoryEntry, PendingEntry, RequestState, Response};

/// What a successful reply holds.
pub(super) enum Payload {
    /// Nothing, as for `bump`, `bust` and `del`.
    Nothing,
    /// The entry `put` queued.
    Entry(PendingEntry),
    /// The queue, for `list`.
    Entries(Vec<PendingEntry>),
    /// A page of `hist`.
    History {
        records: Vec<HistoryEntry>,
        next_cursor: Option<HistoryCursor>,
    },
    /// Where a request stands, for `status`.
    Status(RequestState),
}

/// Read `response` as exactly one payload.
///
/// # Errors
///
/// [`ClientError::Daemon`] for an error reply, and
/// [`ClientError::UnexpectedResponse`] for one carrying fields that do not
/// belong together.
pub(super) fn payload(response: Response) -> Result<Payload, ClientError> {
    let (entry, entries, history, next_cursor, status) = match response {
        Response::Error { message } => return Err(ClientError::Daemon(message)),
        // No `..`: a new field must be placed below before this compiles.
        Response::Ok {
            entry,
            entries,
            history,
            next_cursor,
            status,
        } => (entry, entries, history, next_cursor, status),
    };
    Ok(match (entry, entries, history, next_cursor, status) {
        (None, None, None, None, None) => Payload::Nothing,
        (Some(entry), None, None, None, None) => Payload::Entry(entry),
        (None, Some(entries), None, None, None) => Payload::Entries(entries),
        (None, None, Some(records), next_cursor, None) => Payload::History {
            records,
            next_cursor,
        },
        (None, None, None, None, Some(state)) => Payload::Status(state),
        _ => return Err(ClientError::UnexpectedResponse),
    })
}
