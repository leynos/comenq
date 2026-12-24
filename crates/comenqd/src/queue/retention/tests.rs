//! Pruning against posts that are under way: `isdone` must never report an
//! older request's URL for the latest one under a reused identifier.
//!
//! They hold a claim open and step a pass by hand, so each ordering is tried
//! without timing.

use super::SharedQueue;
use crate::config::Config;
use crate::queue::UnixClock;
use crate::queue::convert::stored_from_queued;
use crate::store::{QueueStore, StoreError};
use comenq_domain::{Comment, PutComment, QueuedEntry, RequestStatus};
use rstest::rstest;
use std::sync::Arc;
use tempfile::TempDir;
use test_support::temp_config;

const URL: &str = "https://github.com/o/r/issues/1#issuecomment-1";

/// A clock that stands still, so the same comment reuses its identifier.
#[derive(Debug)]
struct Stopped;

impl UnixClock for Stopped {
    fn unix_now(&self) -> u64 {
        12_345
    }
}

fn open(dir: &TempDir) -> anyhow::Result<Arc<SharedQueue>> {
    let config = Config::from(temp_config(dir).with_cooldown(0));
    Ok(SharedQueue::open_with_clock(
        Arc::new(config),
        Arc::new(Stopped),
    )?)
}

async fn put(queue: &SharedQueue) -> anyhow::Result<String> {
    let comment = Comment::new("o", "r", 1, "again");
    let scheduled = queue
        .put(PutComment {
            comment,
            immediate: true,
        })
        .await?;
    Ok(scheduled.entry.id.to_string())
}

async fn claim(queue: &SharedQueue) -> anyhow::Result<QueuedEntry> {
    let due = queue.claim_next_due_domain().await?;
    due.map(|due| due.entry)
        .ok_or_else(|| anyhow::anyhow!("nothing due"))
}

/// Claim request A, remove it mid-post, then queue and remove B under the same
/// identifier. Returns A's claimed entry and the identifier.
async fn removed_twice(queue: &SharedQueue) -> anyhow::Result<(QueuedEntry, String)> {
    let id = put(queue).await?;
    let first = claim(queue).await?;
    queue.del(&id).await?;
    anyhow::ensure!(put(queue).await? == id, "the identifier was not reused");
    queue.del(&id).await?;
    Ok((first, id))
}

async fn store(queue: &SharedQueue) -> anyhow::Result<QueueStore> {
    let store = queue.with_store("removal_records", |store| {
        Ok::<_, StoreError>(store.clone())
    });
    Ok(store.await?)
}

/// Run a pass that would drop every record it may.
async fn prune(queue: &SharedQueue) -> anyhow::Result<()> {
    store(queue).await?.prune_await_deletions(0, 0)?;
    Ok(())
}

async fn complete(queue: &SharedQueue, entry: &QueuedEntry) -> anyhow::Result<()> {
    queue
        .complete_entry(entry, "hash", Some(URL.into()))
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_record_is_kept_while_a_post_for_its_identifier_is_under_way() {
    let dir = TempDir::new().expect("tempdir");
    let queue = open(&dir).expect("queue");
    let (first, id) = removed_twice(&queue).await.expect("set up");

    prune(&queue).await.expect("prune");
    complete(&queue, &first).await.expect("complete");

    let status = queue.request_state(&id).await.expect("status");
    assert_eq!(status, RequestStatus::Removed);
}

/// The post ends between the pass choosing B's record and unlinking it.
#[tokio::test]
async fn a_post_completing_during_a_pass_leaves_the_record() {
    let dir = TempDir::new().expect("tempdir");
    let queue = open(&dir).expect("queue");
    let (first, id) = removed_twice(&queue).await.expect("set up");
    let store = store(&queue).await.expect("store");
    let first = stored_from_queued(&first);

    store
        .prune_pausing(0, 0, || {
            store
                .complete_claim_with_token(&first, "hash", 2, Some(URL.into()))
                .expect("complete");
        })
        .expect("prune");

    let status = queue.request_state(&id).await.expect("status");
    assert_eq!(status, RequestStatus::Removed);
}

/// Anything added to history since the pass read it may be the success it
/// looked for, so the pass stops and a later one decides.
#[tokio::test]
async fn a_pass_stops_when_history_has_grown() {
    let dir = TempDir::new().expect("tempdir");
    let queue = open(&dir).expect("queue");
    let id = put(&queue).await.expect("put");
    queue.del(&id).await.expect("del");
    let store = store(&queue).await.expect("store");
    let history = queue.config().queue_path.join("history.jsonl");

    let removed = store.prune_pausing(0, 0, || {
        std::fs::write(&history, b"{}\n").expect("append");
    });
    assert_eq!(removed.expect("stopped"), Some(0));

    // The pass that stopped does not put the next one off.
    assert_eq!(store.prune_await_deletions(0, 0).expect("next"), Some(1));
}

/// The success is journalled but not yet in history, so it can still arrive.
#[tokio::test]
async fn a_record_is_kept_while_a_completion_awaits_recovery() {
    let dir = TempDir::new().expect("tempdir");
    let queue = open(&dir).expect("queue");
    let (first, id) = removed_twice(&queue).await.expect("set up");
    let history = queue.config().queue_path.join("history.jsonl");
    std::fs::write(&history, b"").expect("history");
    let mode = std::os::unix::fs::PermissionsExt::from_mode;
    std::fs::set_permissions(&history, mode(0o444)).expect("read-only");
    complete(&queue, &first)
        .await
        .expect_err("history is read-only");

    prune(&queue).await.expect("prune");
    std::fs::set_permissions(&history, mode(0o644)).expect("writable");
    queue.recover_worker_state().await.expect("recover");

    let status = queue.request_state(&id).await.expect("status");
    assert_eq!(status, RequestStatus::Removed);
}

/// Once no success can arrive, the record may go and nothing older shows.
#[rstest]
#[case::attempt_failed(false)]
#[case::daemon_restarted(true)]
#[tokio::test]
async fn a_record_may_go_once_no_success_can_arrive(#[case] restart: bool) {
    let dir = TempDir::new().expect("tempdir");
    let mut queue = open(&dir).expect("queue");
    let (first, id) = removed_twice(&queue).await.expect("set up");
    if restart {
        queue = open(&dir).expect("reopened");
    } else {
        let token = first.claim_token.expect("claimed");
        queue
            .release_claim(&id, token.as_str())
            .await
            .expect("release");
    }

    prune(&queue).await.expect("prune");

    let status = queue.request_state(&id).await.expect("status");
    assert_eq!(status, RequestStatus::Unknown);
}

/// Nothing was under way at selection; the claim comes before the unlink.
#[tokio::test]
async fn a_claim_during_a_pass_leaves_the_record() {
    let dir = TempDir::new().expect("tempdir");
    let queue = open(&dir).expect("queue");
    let id = put(&queue).await.expect("put");
    queue.del(&id).await.expect("del");
    let store = store(&queue).await.expect("store");

    let removed = store.prune_pausing(0, 0, || store.post_started(&id));

    assert_eq!(removed.expect("pass"), Some(0));
    assert_eq!(
        queue.request_state(&id).await.expect("status"),
        RequestStatus::Removed
    );
}
