//! One-shot question: where does a request stand right now?
//!
//! This module gathers the facts; `comenq_domain::request_status` decides. The
//! posting history is scanned outside the queue lock, which is why the lookup
//! is not a `QueueRepository` operation run by the queue service.

use super::{AwaitError, AwaitOutcome, SharedQueue};
use crate::store::{Removal, StoreError};
use comenq_domain::{PostedFact, RemovalRecord, RequestStatus, StatusFacts, request_status};

impl SharedQueue {
    /// Report where `id` stands.
    ///
    /// The query changes nothing. Besides the store it reads one piece of
    /// worker state held in memory, the claim token of the unsettled posting
    /// attempt (`in_flight`), set by the claim and cleared by completion,
    /// release and worker recovery. After a restart there is none.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// # use comenqd::queue::SharedQueue;
    /// # async fn query(queue: &SharedQueue) -> Result<(), comenqd::queue::AwaitError> {
    /// let status = queue.request_state("1a2b3c4d").await?;
    /// println!("{status:?}");
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Fails for a malformed identifier or when the store cannot be read,
    /// including an unreadable removal record.
    pub async fn request_state(&self, id: &str) -> Result<RequestStatus, AwaitError> {
        let id = super::parse_entry_id(id).map_err(|_| AwaitError::InvalidIdentifier)?;
        loop {
            let generation = *self.state_version.borrow();
            let facts = match self.resolve_await(id.as_str(), None).await? {
                AwaitOutcome::Pending { eta_seconds, .. } => StatusFacts {
                    pending_eta: Some(eta_seconds),
                    ..StatusFacts::default()
                },
                AwaitOutcome::Posted { comment_url, .. } => StatusFacts {
                    posted: Some(PostedFact { comment_url }),
                    ..StatusFacts::default()
                },
                AwaitOutcome::Unknown => self.removal_facts(id.as_str().to_owned()).await?,
            };
            // A removal record read after the lookup may describe a later
            // queue generation, so ask again if the queue moved meanwhile.
            if *self.state_version.borrow() == generation {
                return Ok(request_status(facts));
            }
        }
    }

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

    /// Gather what the removal record and the worker say about `id`.
    async fn removal_facts(&self, id: String) -> Result<StatusFacts, AwaitError> {
        self.with_state("request_state", move |state| {
            let record = state.store.removal_record(&id)?;
            let attempt_running = record.as_ref().is_some_and(|removal| {
                removal.attempt.is_some() && removal.attempt == state.in_flight
            });
            let removal = match record {
                None => RemovalRecord::Absent,
                Some(Removal {
                    attempt: Some(_), ..
                }) => RemovalRecord::PostInProgress,
                Some(Removal {
                    unconfirmed: true, ..
                }) => RemovalRecord::Unconfirmed,
                Some(_) => RemovalRecord::Plain,
            };
            Ok(StatusFacts {
                removal,
                attempt_running,
                ..StatusFacts::default()
            })
        })
        .await
        .map_err(|error: StoreError| AwaitError::QueueLookup(error.category()))
    }
}
