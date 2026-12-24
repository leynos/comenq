//! One-shot question: where does a request stand right now?

use super::{AwaitError, AwaitOutcome, SharedQueue};
use comenq_lib::protocol::RequestState;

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
        loop {
            let generation = *self.state_version.borrow();
            let state = match self.resolve_await(id, None).await? {
                AwaitOutcome::Pending { eta_seconds, .. } => RequestState::Queued { eta_seconds },
                AwaitOutcome::Posted { comment_url, .. } => RequestState::Posted { comment_url },
                AwaitOutcome::Unknown => self.absent_state(id).await?,
            };
            // A removal record read after the lookup may describe a later
            // queue generation, so ask again if the queue moved meanwhile.
            if *self.state_version.borrow() == generation {
                return Ok(state);
            }
        }
    }

    /// Tell a removed request from one the daemon knows nothing about.
    async fn absent_state(&self, id: &str) -> Result<RequestState, AwaitError> {
        let id = super::parse_entry_id(id).map_err(|_| AwaitError::InvalidIdentifier)?;
        let removed = self
            .with_store("request_state", move |store| {
                store.await_lifetime_was_deleted(id.as_str())
            })
            .await
            .map_err(|error| AwaitError::QueueLookup(error.category()))?;
        Ok(if removed {
            RequestState::Removed
        } else {
            RequestState::Unknown
        })
    }
}
