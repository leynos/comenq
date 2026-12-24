//! Answer a one-shot status request.
//!
//! Unlike `await`, this takes no waiter permit: the connection is read,
//! answered and closed under the same deadlines as every other one-shot
//! request, so polling cannot crowd out waiting clients.

use crate::queue::SharedQueue;
use comenq_lib::protocol::Response;

/// Report where `id` stands, pairing a refusal with its error category.
pub(super) async fn dispatch_status(
    queue: &SharedQueue,
    id: &str,
) -> (Response, Option<&'static str>) {
    match queue.request_state(id).await {
        Ok(state) => (Response::status(state), None),
        Err(error) => (Response::error(error.message()), Some(error.category())),
    }
}

#[cfg(test)]
mod tests;
