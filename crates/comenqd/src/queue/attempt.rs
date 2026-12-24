//! Ending a posting attempt that did not post.
//!
//! The delivery worker calls it after a failed post, to free the entry for retry
//! and keep what `isdone` will say about it true.

use super::{SharedQueue, service};
use crate::store::{Result as StoreResult, store_error_from_queue};
use comenq_domain::AttemptOutcome;

impl SharedQueue {
    /// Release a failed post's claim before waiting for its retry deadline.
    ///
    /// The attempt counts as refused: an entry removed during it was not
    /// posted. A stale claim is treated as success because another actor
    /// already cleared or replaced it.
    ///
    /// The removal record of an entry removed during the attempt is then
    /// settled. If that fails, the failure is logged and the claim released
    /// all the same: the record keeps its open attempt, which reads as "may
    /// have been posted", the safe answer. Returning the error instead would
    /// leave the entry claimed and never retried.
    pub async fn release_claim(&self, id: &str, claim_token: &str) -> StoreResult<()> {
        self.release_attempt(id, claim_token, AttemptOutcome::Refused)
            .await
    }

    /// Release the claim of an attempt that did not post, however it ended.
    pub(crate) async fn release_attempt(
        &self,
        id: &str,
        claim_token: &str,
        outcome: AttemptOutcome,
    ) -> StoreResult<()> {
        let id = id.to_owned();
        let claim_token = claim_token.to_owned();
        let (clock, sampler, policy) = self.service_ports();
        let result = self
            .with_state("release_claim", move |state| {
                // The attempt is over even if what follows fails.
                if state.in_flight.as_deref() == Some(claim_token.as_str()) {
                    state.in_flight = None;
                    state.store.post_ended();
                }
                let store = &state.store;
                if outcome == AttemptOutcome::Refused
                    && let Err(error) = store.settle_refused_attempt(&id, &claim_token)
                {
                    tracing::warn!(
                        id = %id,
                        error_kind = error.category(),
                        "Failed to settle a removal record"
                    );
                }
                let service = service(store, clock.as_ref(), sampler.as_ref(), policy);
                service.end_attempt(&id, &claim_token, outcome)
            })
            .await;
        if result.is_ok() {
            self.update_queue_gauges().await;
        }
        result.map(|_| ()).map_err(store_error_from_queue)
    }
}
