//! One-shot question: where does a request stand right now?

use super::{AwaitError, SharedQueue};
use crate::store::{AwaitState, StoreError};
use comenq_lib::protocol::RequestState;

/// History records `status` reads back before calling a request unknown: at one
/// post each 16 minutes, more than three months of them.
const STATUS_HISTORY_RECORDS: usize = 10_000;

impl SharedQueue {
    /// Report whether `id` is queued, posted, removed or unknown.
    ///
    /// The answer reads the queue without changing it and never waits for it
    /// to change.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// # use comenqd::queue::SharedQueue;
    /// # async fn query(queue: &SharedQueue) -> Result<(), comenqd::queue::AwaitError> {
    /// let state = queue.request_state("1a2b3c4d").await?;
    /// println!("{state:?}");
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Fails for a malformed identifier or when the store cannot be read.
    pub async fn request_state(&self, id: &str) -> Result<RequestState, AwaitError> {
        let id = super::parse_entry_id(id).map_err(|_| AwaitError::InvalidIdentifier)?;
        loop {
            let generation = *self.state_version.borrow();
            let looked_up = self
                .resolve_await_store_with_history(id.as_str(), None, |store, id, _| {
                    store.resolve_recent_completion(&id, STATUS_HISTORY_RECORDS)
                })
                .await
                .map_err(|error| AwaitError::QueueLookup(error.category()))?;
            let state = match looked_up {
                AwaitState::Pending { eta_seconds, .. } => RequestState::Queued { eta_seconds },
                AwaitState::Posted { comment_url, .. } => RequestState::Posted { comment_url },
                AwaitState::Unknown => self.absent_state(id.as_str().to_owned()).await?,
            };
            // A removal record read after the lookup may describe a later
            // queue generation, so ask again if the queue moved meanwhile.
            if *self.state_version.borrow() == generation {
                return Ok(state);
            }
        }
    }

    /// Prune removal records off the request path, so `del` neither waits for
    /// the pass nor fails with it.
    pub(super) async fn prune_removal_records_in_background(&self) {
        let store = self
            .with_store("removal_records", |store| Ok(store.clone()))
            .await;
        if let Ok(store) = store {
            drop(tokio::task::spawn_blocking(move || {
                store.prune_removal_records();
            }));
        }
    }

    /// Say where a request with neither an entry nor a recorded post stands:
    /// still being posted, removed, or unknown.
    async fn absent_state(&self, id: String) -> Result<RequestState, AwaitError> {
        self.with_state("request_state", move |state| {
            if state.in_flight.as_deref() == Some(id.as_str()) {
                return Ok(RequestState::RemovalPending);
            }
            Ok(if state.store.removal_is_recorded(&id)? {
                RequestState::Removed
            } else {
                RequestState::Unknown
            })
        })
        .await
        .map_err(|error: StoreError| AwaitError::QueueLookup(error.category()))
    }
}
