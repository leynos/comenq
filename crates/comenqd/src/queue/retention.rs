//! When removal records are pruned outside of opening the queue.
//!
//! `del` calls it, so that records stay bounded without the client waiting.

use super::SharedQueue;

impl SharedQueue {
    /// Prune removal records off the request path, so `del` neither waits for
    /// the pass nor fails with it.
    pub(super) async fn prune_removal_records_in_background(&self) {
        let keep = self.policy.removal_records_kept;
        let store = self
            .with_store("removal_records", |store| Ok(store.clone()))
            .await;
        if let Ok(store) = store {
            drop(tokio::task::spawn_blocking(move || {
                store.prune_removal_records(keep);
            }));
        }
    }
}

#[cfg(test)]
mod tests;
