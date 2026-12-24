//! Answer a one-shot status request.
//!
//! Unlike `await`, this takes no waiter permit: the connection is read,
//! answered and closed under the same deadlines as every other one-shot
//! request, so polling cannot crowd out waiting clients.
//!
//! The request dispatcher calls it for `comenq isdone`.

use crate::queue::SharedQueue;
use comenq_domain::RequestStatus;
use comenq_lib::protocol::{RequestState, Response};

/// Report where `id` stands, pairing a refusal with its error category.
pub(super) async fn dispatch_status(
    queue: &SharedQueue,
    id: &str,
) -> (Response, Option<&'static str>) {
    match queue.request_state(id).await {
        Ok(status) => (Response::status(wire_state(status)), None),
        Err(error) => (Response::error(error.message()), Some(error.category())),
    }
}

/// Map the domain's answer to its wire form.
fn wire_state(status: RequestStatus) -> RequestState {
    match status {
        RequestStatus::Queued { eta_seconds } => RequestState::Queued { eta_seconds },
        RequestStatus::Posted { comment_url } => RequestState::Posted { comment_url },
        RequestStatus::RemovalPending => RequestState::RemovalPending,
        RequestStatus::RemovedUnconfirmed => RequestState::RemovedUnconfirmed,
        RequestStatus::Removed => RequestState::Removed,
        RequestStatus::Unknown => RequestState::Unknown,
    }
}

#[cfg(test)]
mod model;
#[cfg(test)]
mod tests;
