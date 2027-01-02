//! Reuse and deletion invariants for deterministic await identifiers.

use super::{immediate, open_store, request};
use crate::store::{AwaitCursor, AwaitState, HistoryRecord, QueueStore, StoredEntry};
use comenq_lib::CommentRequest;
use proptest::prelude::*;
use rstest::rstest;
use std::fs;
use std::io::Write as _;
use tempfile::TempDir;

const URL: &str = "https://github.com/o/r/issues/1#issuecomment-1";

#[rstest]
fn deleted_reused_identifier_does_not_resurface_an_older_url() {
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);
    let request = request("reuse");
    let original = store
        .put(request.clone(), &immediate(0), 1000)
        .expect("put original");
    store
        .complete_claim_with_token(&original, "", 1100, Some(URL.into()))
        .expect("complete original");

    let replacement = store
        .put(request, &immediate(0), 1000)
        .expect("reuse deterministic identifier");
    assert_eq!(replacement.id, original.id);
    assert_ne!(replacement.incarnation, original.incarnation);
    store
        .del(&replacement.id, 1_000)
        .expect("delete replacement");

    assert_eq!(
        store
            .resolve_await(&replacement.id, None, 600, 1200)
            .expect("lookup deleted reuse"),
        AwaitState::Unknown
    );
    assert_eq!(
        open_store(&dir)
            .resolve_await(&replacement.id, None, 600, 1200)
            .expect("lookup after reopen"),
        AwaitState::Unknown
    );
}

#[rstest]
fn startup_clears_a_deletion_marker_when_the_entry_was_not_removed() {
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);
    let entry = store
        .put(request("interrupted delete"), &immediate(0), 1000)
        .expect("put");
    store
        .write_await_deletion(&entry, 1_000)
        .expect("persist deletion intent");

    let reopened = open_store(&dir);
    assert!(matches!(
        reopened
            .resolve_await(&entry.id, None, 600, 1000)
            .expect("lookup recovered entry"),
        AwaitState::Pending { .. }
    ));
    assert!(
        !reopened
            .await_lifetime_was_deleted(&entry.id)
            .expect("check deletion marker")
    );
}

#[rstest]
fn later_success_clears_a_reuse_deletion_marker() {
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);
    let request = request("reuse success");
    let original = store
        .put(request.clone(), &immediate(0), 1000)
        .expect("put original");
    store
        .complete_claim_with_token(&original, "", 1100, Some(URL.into()))
        .expect("complete original");

    let deleted = store
        .put(request.clone(), &immediate(0), 1000)
        .expect("put second incarnation");
    store
        .del(&deleted.id, 1_000)
        .expect("delete second incarnation");
    assert_eq!(
        store
            .resolve_await(&deleted.id, None, 600, 1200)
            .expect("lookup deleted incarnation"),
        AwaitState::Unknown
    );

    let posted = store
        .put(request, &immediate(0), 1000)
        .expect("put successful replacement");
    let new_url = "https://github.com/o/r/issues/1#issuecomment-2";
    store
        .complete_claim_with_token(&posted, "", 1300, Some(new_url.into()))
        .expect("complete replacement");
    assert_eq!(
        store
            .resolve_await(&posted.id, None, 600, 1400)
            .expect("lookup replacement"),
        AwaitState::Posted {
            comment_url: Some(new_url.into()),
            posted_at: 1300
        }
    );
}

#[rstest]
fn a_replacement_cannot_redirect_an_existing_wait() {
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);
    let entry = store
        .put(request("reuse"), &immediate(0), 1000)
        .expect("put");
    let AwaitState::Pending { cursor, .. } = store
        .resolve_await(&entry.id, None, 600, 1000)
        .expect("lookup")
    else {
        panic!("pending")
    };
    store.del(&entry.id, 1_000).expect("delete");
    let replacement = store
        .put(request("reuse"), &immediate(0), 1000)
        .expect("replace");
    assert_ne!(entry.incarnation, replacement.incarnation);
    assert_eq!(
        store
            .resolve_await(&entry.id, Some(&cursor), 600, 1000)
            .expect("lookup"),
        AwaitState::Unknown
    );
    store
        .complete_claim_with_token(&replacement, "", 1100, Some(URL.into()))
        .expect("complete replacement");
    assert_eq!(
        store
            .resolve_await(&entry.id, Some(&cursor), 600, 1100)
            .expect("lookup"),
        AwaitState::Unknown
    );
}

/// A queued wait, or the exact state the store must report.
enum Expected {
    Pending,
    Exactly(AwaitState),
}

/// The state of a lifetime that has left the queue, posted as `success` if it posted.
fn settled(success: Option<&(String, u64)>) -> Expected {
    Expected::Exactly(
        success.map_or(AwaitState::Unknown, |(url, posted_at)| AwaitState::Posted {
            comment_url: Some(url.clone()),
            posted_at: *posted_at,
        }),
    )
}

/// Compare a reported await state with the expected one.
fn check_state(actual: AwaitState, expected: Expected, which: &str) -> Result<(), TestCaseError> {
    match expected {
        Expected::Pending => prop_assert!(
            matches!(actual, AwaitState::Pending { .. }),
            "{which} remains pending"
        ),
        Expected::Exactly(state) => prop_assert_eq!(actual, state, "{}", which),
    }
    Ok(())
}

/// One deterministic identifier, reused across lifetimes, and what its waits must report.
struct Lifetimes {
    dir: TempDir,
    store: QueueStore,
    request: CommentRequest,
    id: String,
    first_incarnation: String,
    first_cursor: AwaitCursor,
    current: Option<StoredEntry>,
    first_success: Option<(String, u64)>,
    latest_success: Option<(String, u64)>,
    latest_deleted: bool,
}

impl Lifetimes {
    /// Queue the first lifetime and select it.
    fn new() -> Self {
        let dir = TempDir::new().expect("tempdir");
        let store = open_store(&dir);
        let request = request("generated lifetime");
        let initial = store
            .put(request.clone(), &immediate(0), 1000)
            .expect("initial put");
        let AwaitState::Pending { cursor, .. } = store
            .resolve_await(&initial.id, None, 600, 1000)
            .expect("select initial lifetime")
        else {
            panic!("initial entry must be pending");
        };
        Self {
            dir,
            store,
            request,
            id: initial.id.clone(),
            first_incarnation: initial.incarnation.clone(),
            first_cursor: cursor,
            current: Some(initial),
            first_success: None,
            latest_success: None,
            latest_deleted: false,
        }
    }

    /// Apply one generated operation to the queue.
    fn apply(&mut self, operation: u8, step: usize) -> Result<(), TestCaseError> {
        let now = 1200 + step as u64;
        match operation % 6 {
            0 => self.record_failure(now),
            1 => self.complete(step, now),
            2 => self.delete()?,
            3 => self.replace(),
            4 => self.corrupt_history_tail(),
            _ => {}
        }
        Ok(())
    }

    /// Record a failed attempt for the queued lifetime.
    fn record_failure(&self, now: u64) {
        if let Some(entry) = self.current.as_ref() {
            self.store
                .append_history(&HistoryRecord::failure(entry, "", now, "generated retry"))
                .expect("append generated failure");
        }
    }

    /// Post the queued lifetime and remember its URL.
    fn complete(&mut self, step: usize, now: u64) {
        let Some(entry) = self.current.take() else {
            return;
        };
        let url = format!("https://github.com/o/r/issues/1#issuecomment-{step}");
        self.store
            .complete_claim_with_token(&entry, "", now, Some(url.clone()))
            .expect("complete current lifetime");
        let success = (url, now);
        if entry.incarnation == self.first_incarnation {
            self.first_success = Some(success.clone());
        }
        self.latest_success = Some(success);
        self.latest_deleted = false;
    }

    /// Delete the queued lifetime.
    fn delete(&mut self) -> Result<(), TestCaseError> {
        if let Some(entry) = self.current.take() {
            self.store
                .del(&self.id, 1_000)
                .expect("delete current lifetime");
            self.latest_deleted = true;
            prop_assert_eq!(entry.id, self.id.clone());
        }
        Ok(())
    }

    /// Queue a replacement under the same identifier when none is queued.
    fn replace(&mut self) {
        if self.current.is_some() {
            return;
        }
        self.current = Some(
            self.store
                .put(self.request.clone(), &immediate(0), 1000)
                .expect("put replacement lifetime"),
        );
        self.latest_deleted = false;
    }

    /// Leave an unreadable tail on the history file.
    fn corrupt_history_tail(&self) {
        let path = self.dir.path().join("history.jsonl");
        let mut history = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .expect("open history tail");
        history
            .write_all(b"corrupt generated tail")
            .expect("write tail");
    }

    /// What a wait holding the first lifetime's cursor must report.
    fn expected_selected(&self) -> Expected {
        let first_is_queued = self
            .current
            .as_ref()
            .is_some_and(|entry| entry.incarnation == self.first_incarnation);
        if first_is_queued {
            Expected::Pending
        } else {
            settled(self.first_success.as_ref())
        }
    }

    /// What a wait on the identifier alone must report.
    fn expected_latest(&self) -> Expected {
        if self.current.is_some() {
            Expected::Pending
        } else if self.latest_deleted {
            Expected::Exactly(AwaitState::Unknown)
        } else {
            settled(self.latest_success.as_ref())
        }
    }

    /// Check both kinds of wait against the expected states.
    fn check(&self, now: u64) -> Result<(), TestCaseError> {
        let selected = self
            .store
            .resolve_await(&self.id, Some(&self.first_cursor), 600, now)
            .expect("resolve selected lifetime");
        check_state(selected, self.expected_selected(), "selected lifetime")?;
        let latest = self
            .store
            .resolve_await(&self.id, None, 600, now)
            .expect("resolve latest identifier lifetime");
        check_state(latest, self.expected_latest(), "latest identifier")
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn generated_queue_lifetimes_keep_each_await_bound_to_its_entry(
        operations in prop::collection::vec(any::<u8>(), 0..48)
    ) {
        let mut lifetimes = Lifetimes::new();
        for (step, operation) in operations.into_iter().enumerate() {
            lifetimes.apply(operation, step)?;
            lifetimes.check(1200 + step as u64)?;
        }
    }
}
