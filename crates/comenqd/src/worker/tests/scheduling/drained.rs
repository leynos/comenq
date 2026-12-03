//! Direct coverage for the worker's drained signal.
//!
//! `WorkerHooks::drained` is test synchronisation machinery. A hook that is
//! never notified leaves waiters blocked until a watchdog fires, and one that
//! is notified while a deferred entry is still queued would hide a scheduling
//! defect. Both failures look like flaky or slow integration tests rather than
//! assertion failures, so this module exercises the hook and the worker's
//! drain decision directly.

use super::{
    COOLDOWN_SECONDS, pending_entries, received_post_count, request,
    wait_for_hook_with_real_timeout, worker_with_successful_posts,
};
use crate::config::Config;
use crate::listener::dispatch_request;
use crate::queue::SharedQueue;
use crate::worker::{WorkerControl, WorkerHooks};
use comenq_lib::protocol::{PendingEntry, Request, Response};
use rstest::rstest;
use std::fs;
use std::future::Future;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use tempfile::{TempDir, tempdir};
use test_support::temp_config;
use tokio::sync::{Notify, watch};
use wiremock::MockServer;

/// Poll one fresh `Notify::notified()` future without needing a runtime.
///
/// A ready first poll consumes a buffered permit, so polling a second fresh
/// future distinguishes exactly one permit from several.
fn poll_permit(notify: &Notify) -> Poll<()> {
    let mut notified = std::pin::pin!(notify.notified());
    let mut context = Context::from_waker(Waker::noop());
    notified.as_mut().poll(&mut context)
}

fn assert_single_permit(notify: &Notify, description: &str) {
    assert!(
        poll_permit(notify).is_ready(),
        "{description}: expected a buffered permit"
    );
    assert!(
        poll_permit(notify).is_pending(),
        "{description}: expected exactly one buffered permit"
    );
}

/// Worker control must forward a drained notification to its hook.
///
/// A missing hook is exercised as the same case table row so the forwarding
/// path cannot notify an unrelated channel instead.
#[rstest]
#[case::hook_present(true)]
#[case::hook_absent(false)]
fn worker_control_forwards_the_drained_notification(#[case] hook_present: bool) {
    let notify = Arc::new(Notify::new());
    let (_shutdown_tx, shutdown_rx) = watch::channel(());
    let hooks = if hook_present {
        WorkerHooks {
            drained: Some(Arc::clone(&notify)),
            ..WorkerHooks::default()
        }
    } else {
        WorkerHooks::default()
    };

    WorkerControl::new(shutdown_rx, hooks).notify_drained();

    if hook_present {
        assert_single_permit(&notify, "drained hook");
    } else {
        assert!(
            poll_permit(&notify).is_pending(),
            "a missing drained hook must not notify an unrelated channel"
        );
    }
}

/// A running worker plus the hook and mock server a scenario observes.
struct WorkerHarness {
    server: MockServer,
    drained: Arc<Notify>,
    waiting: Arc<Notify>,
    shutdown_tx: watch::Sender<()>,
    worker: tokio::task::JoinHandle<anyhow::Result<()>>,
}

/// Open a queue rooted in `dir` with the requested cooldown.
fn open_queue(dir: &TempDir, cooldown_seconds: u64) -> Arc<SharedQueue> {
    SharedQueue::open(Arc::new(Config::from(
        temp_config(dir).with_cooldown(cooldown_seconds),
    )))
    .expect("open queue")
}

/// Start a worker with every observation hook attached.
async fn start_worker(queue: &Arc<SharedQueue>, expected_posts: u64) -> WorkerHarness {
    let server = MockServer::start().await;
    let enqueued = Arc::new(Notify::new());
    let idle = Arc::new(Notify::new());
    let drained = Arc::new(Notify::new());
    let waiting = Arc::new(Notify::new());
    let (shutdown_tx, worker) = worker_with_successful_posts(
        Arc::clone(queue),
        &server,
        expected_posts,
        enqueued,
        idle,
        Arc::clone(&drained),
        Arc::clone(&waiting),
    )
    .await;
    WorkerHarness {
        server,
        drained,
        waiting,
        shutdown_tx,
        worker,
    }
}

/// Signal shutdown and require the worker task to exit cleanly.
async fn stop_worker(
    shutdown_tx: &watch::Sender<()>,
    worker: tokio::task::JoinHandle<anyhow::Result<()>>,
) {
    shutdown_tx.send(()).expect("signal shutdown");
    worker
        .await
        .expect("worker task should not panic")
        .expect("worker should exit cleanly");
}

/// Enqueue a comment and return the queue's view of the entry.
async fn put_entry(queue: &SharedQueue, pr_number: u64, immediate: bool) -> PendingEntry {
    let response = dispatch_request(
        queue,
        Request::Put {
            request: request(pr_number),
            immediate,
        },
    )
    .await;
    let Response::Ok {
        entry: Some(entry), ..
    } = response
    else {
        panic!("expected queued entry for PR {pr_number}, got {response:?}");
    };
    entry
}

#[derive(Clone, Copy)]
enum DrainScenario {
    EmptyQueue,
    MetadataOnlyAfterDrain,
    DeferredEntry,
}

#[rstest]
#[case::empty_queue(DrainScenario::EmptyQueue)]
#[case::metadata_only_after_drain(DrainScenario::MetadataOnlyAfterDrain)]
#[case::deferred_entry(DrainScenario::DeferredEntry)]
#[tokio::test(start_paused = true)]
async fn drained_hook_reflects_the_worker_drain_decision(#[case] scenario: DrainScenario) {
    match scenario {
        DrainScenario::EmptyQueue => assert_empty_queue_is_drained().await,
        DrainScenario::MetadataOnlyAfterDrain => assert_metadata_only_queue_is_drained().await,
        DrainScenario::DeferredEntry => assert_deferred_entry_is_not_drained().await,
    }
}

/// An idle worker over an empty queue reports it as drained.
async fn assert_empty_queue_is_drained() {
    let dir = tempdir().expect("create temporary queue directory");
    let queue = open_queue(&dir, 0);
    let harness = start_worker(&queue, 0).await;

    wait_for_hook_with_real_timeout(
        &harness.drained,
        "worker did not report the empty queue as drained",
    )
    .await;
    stop_worker(&harness.shutdown_tx, harness.worker).await;

    assert_eq!(
        received_post_count(&harness.server).await,
        0,
        "an empty queue must not post"
    );
}

/// A queue whose entries directory holds only a stray temporary file still
/// drains once its last entry posts.
async fn assert_metadata_only_queue_is_drained() {
    let dir = tempdir().expect("create temporary queue directory");
    let queue = open_queue(&dir, 0);
    put_entry(&queue, 7, true).await;
    let entries_dir = queue.config().queue_path.join("entries");
    fs::write(entries_dir.join("interrupted.tmp"), b"partial writer")
        .expect("write stray temporary file");
    let harness = start_worker(&queue, 1).await;

    wait_for_hook_with_real_timeout(
        &harness.drained,
        "worker did not report the queue as drained after its last post",
    )
    .await;
    stop_worker(&harness.shutdown_tx, harness.worker).await;

    assert_eq!(received_post_count(&harness.server).await, 1);
    assert!(
        pending_entries(&queue).await.is_empty(),
        "the posted entry must leave the queue"
    );
    let queue_root = &queue.config().queue_path;
    assert!(
        queue_root.join("history.jsonl").is_file() || queue_root.join("last_post").is_file(),
        "the queue root should retain its metadata files"
    );
}

/// A deferred entry keeps the worker waiting without a drained signal.
async fn assert_deferred_entry_is_not_drained() {
    let dir = tempdir().expect("create temporary queue directory");
    let queue = open_queue(&dir, COOLDOWN_SECONDS);
    let entry = put_entry(&queue, 7, false).await;
    assert!(
        entry.eta_seconds > 0,
        "a non-immediate put should be deferred"
    );
    let harness = start_worker(&queue, 0).await;

    wait_for_hook_with_real_timeout(&harness.waiting, "worker did not register a deferred wait")
        .await;
    stop_worker(&harness.shutdown_tx, harness.worker).await;

    assert!(
        poll_permit(&harness.drained).is_pending(),
        "a deferred entry must not signal the drained hook"
    );
    let remaining = pending_entries(&queue).await;
    assert_eq!(remaining.len(), 1, "the deferred entry must stay queued");
    assert_eq!(remaining[0].id, entry.id);
    assert_eq!(
        received_post_count(&harness.server).await,
        0,
        "a deferred entry must not post before its ETA"
    );
}
