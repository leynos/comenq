//! Ending a posting attempt that did not post.

use super::{SharedQueue, service};
use crate::store::{Result as StoreResult, store_error_from_queue};

impl SharedQueue {
    /// Release a failed post's claim before waiting for its retry deadline.
    ///
    /// The attempt counts as refused: an entry removed during it was not
    /// posted. A stale claim is treated as success because another actor
    /// already cleared or replaced it.
    pub async fn release_claim(&self, id: &str, claim_token: &str) -> StoreResult<()> {
        self.release_attempt(id, claim_token, true).await
    }

    /// Release a failed attempt's claim, saying whether GitHub refused it or
    /// left the outcome in doubt.
    pub(crate) async fn release_attempt(
        &self,
        id: &str,
        claim_token: &str,
        refused: bool,
    ) -> StoreResult<()> {
        let id = id.to_owned();
        let claim_token = claim_token.to_owned();
        let (clock, sampler, policy) = self.service_ports();
        let result = self
            .with_state("release_claim", move |state| {
                // The attempt is over even if what follows fails.
                if state.in_flight.as_deref() == Some(claim_token.as_str()) {
                    state.in_flight = None;
                }
                let store = &state.store;
                let service = service(store, clock.as_ref(), sampler.as_ref(), policy);
                if !refused {
                    return service.release_unconfirmed(&id, &claim_token);
                }
                // Leaving the record's attempt set reads as in doubt, which is
                // safe; keeping the claim would strand the entry.
                if let Err(error) = store.settle_refused_attempt(&id, &claim_token) {
                    tracing::warn!(
                        id = %id,
                        error_kind = error.category(),
                        "Failed to settle a removal record"
                    );
                }
                service.release_claim(&id, &claim_token)
            })
            .await;
        if result.is_ok() {
            self.update_queue_gauges().await;
        }
        result.map(|_| ()).map_err(store_error_from_queue)
    }
}
