//! Retention of the records that tell a removed request from an unknown one.
//!
//! Each case is a way pruning could drop a record still needed, which would make
//! `isdone` or `await` report the wrong request.

use super::*;
use crate::config::Config;
use crate::queue::SharedQueue;
use crate::store::history::HistoryRecord;
use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};
use test_support::temp_config;

fn record_path(dir: &TempDir, id: &str) -> PathBuf {
    dir.path().join("await-deletions").join(id)
}

fn identifier(number: usize) -> String {
    format!("{number:08x}")
}

/// Record the removal of `0..count`, in that order.
fn remove_all(store: &QueueStore, count: usize) {
    for number in 0..count {
        remove(store, &identifier(number), 1_000);
    }
}

/// Write records as earlier releases did: no number, and here file times that
/// run backwards.
fn write_legacy(dir: &TempDir, numbers: std::ops::Range<usize>) {
    for number in numbers {
        let path = record_path(dir, &identifier(number));
        fs::write(&path, br#"{"incarnation":"gone"}"#).expect("write record");
        let modified = UNIX_EPOCH + Duration::from_secs(9_000 - number as u64);
        fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_modified(modified))
            .expect("date record");
    }
}

fn kept(store: &QueueStore, count: usize) -> Vec<usize> {
    (0..count)
        .filter(|number| {
            store
                .await_lifetime_was_deleted(&identifier(*number))
                .expect("read record")
        })
        .collect()
}

#[rstest]
#[case::within_slack(5, vec![0, 1, 2, 3, 4])]
#[case::beyond_slack(6, vec![3, 4, 5])]
fn pruning_keeps_the_newest_records(#[case] count: usize, #[case] expected: Vec<usize>) {
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);
    remove_all(&store, count);

    store.prune_await_deletions(3, 2).expect("prune");

    assert_eq!(kept(&store, count), expected);
}

/// Dropping this record would let `await` report the earlier URL again, so it
/// is kept and does not take one of the places.
#[rstest]
#[case::old(0, vec![0, 3, 4, 5])]
#[case::new(5, vec![2, 3, 4, 5])]
fn pruning_keeps_a_record_that_hides_an_earlier_post(
    #[case] posted: usize,
    #[case] expected: Vec<usize>,
) {
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);
    remove_all(&store, 6);
    record_post(&store, &identifier(posted));

    store.prune_await_deletions(3, 2).expect("prune");

    assert_eq!(kept(&store, 6), expected);
}

fn entry(id: &str) -> StoredEntry {
    StoredEntry {
        id: id.into(),
        incarnation: "lifetime".into(),
        order: 0,
        flutter_seconds: 0,
        enqueued_at: 1,
        not_before: 0,
        claim_token: None,
        unconfirmed: Some(false),
        request: request("posted before"),
    }
}

fn record_post(store: &QueueStore, id: &str) {
    store
        .append_history(&HistoryRecord::success(&entry(id), "hash", 2, None))
        .expect("record post");
}

/// A daemon rolled back to the previous release reads records as this did.
#[rstest]
fn an_earlier_daemon_accepts_a_new_record() {
    #[derive(serde::Deserialize)]
    struct Previous {
        incarnation: String,
    }
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);

    store
        .write_await_deletion(&entry("1a2b3c4d"), 1_000)
        .expect("record removal");

    let bytes = fs::read(record_path(&dir, "1a2b3c4d")).expect("read record");
    let value: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
    assert!(value["removed_at"].as_u64().is_some_and(|at| at > 0));
    let previous: Previous = serde_json::from_slice(&bytes).expect("previous format");
    assert_eq!(previous.incarnation, "lifetime");
}

#[rstest]
fn opening_the_queue_prunes_an_overfull_record_directory() {
    let dir = TempDir::new().expect("tempdir");
    let config = Config::from(temp_config(&dir).with_cooldown(0));
    let records = config.queue_path.join("await-deletions");
    fs::create_dir_all(&records).expect("record directory");
    let count = 4_096 + 256 + 1;
    for number in 0..count {
        let record = format!(r#"{{"incarnation":"gone","sequence":{number}}}"#);
        fs::write(records.join(identifier(number)), record).expect("record");
    }

    SharedQueue::open(Arc::new(config)).expect("open");

    assert_eq!(fs::read_dir(&records).expect("list").count(), 4_096);
}

/// A removal that lands between selection and unlinking must survive, even
/// when it reuses the identifier within the same second and the post between
/// them is missing from the pass's view of history.
#[rstest]
#[case::removed_again(false)]
#[case::posted_then_removed_again(true)]
fn a_record_replaced_during_a_pass_survives(#[case] posted: bool) {
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);
    remove_all(&store, 4);
    let selection = store
        .select_expired(2, 2)
        .expect("select")
        .expect("over the limit");
    if posted {
        record_post(&store, &identifier(0));
    }
    fs::write(
        record_path(&dir, &identifier(0)),
        br#"{"incarnation":"newer"}"#,
    )
    .expect("replace");

    store.remove_expired(selection).expect("remove");

    // A post since the selection ends the pass before it unlinks anything.
    let survivors = if posted {
        vec![0, 1, 2, 3]
    } else {
        vec![0, 2, 3]
    };
    assert_eq!(kept(&store, 4), survivors);
}

fn remove(store: &QueueStore, id: &str, removed_at: u64) {
    store
        .write_await_deletion(&entry(id), removed_at)
        .expect("record removal");
}

/// The order of removals is the order they were recorded in, not the clock's.
#[rstest]
fn a_clock_going_backwards_does_not_age_a_new_removal() {
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);
    remove(&store, "00000001", 5_000);
    remove(&store, "00000002", 1_000);

    store.prune_await_deletions(1, 0).expect("prune");

    assert_eq!(kept(&store, 3), vec![2]);
}

#[rstest]
fn settling_an_older_record_does_not_make_it_newer() {
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);
    let mut claimed = entry("00000001");
    claimed.claim_token = Some("token".into());
    store.write_await_deletion(&claimed, 1_000).expect("record");
    remove(&store, "00000002", 1_000);
    store
        .settle_refused_attempt("00000001", "token")
        .expect("settle");

    store.prune_await_deletions(1, 0).expect("prune");

    assert_eq!(kept(&store, 3), vec![2]);
}

/// Counting resumes above what is on disk, also when the last one was cleared.
#[rstest]
#[case::all_present(false)]
#[case::highest_cleared(true)]
fn removals_after_a_restart_are_newer_than_those_before(#[case] cleared: bool) {
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);
    remove(&store, "00000002", 5_000);
    remove(&store, "00000001", 5_000);
    if cleared {
        store
            .clear_await_deletion("00000001", "lifetime")
            .expect("clear");
    }
    let reopened = QueueStore::open(dir.path()).expect("reopen");
    remove(&reopened, "00000000", 1);

    reopened.prune_await_deletions(1, 0).expect("prune");

    assert_eq!(kept(&reopened, 3), vec![0]);
}

/// Their order cannot be known, and only an earlier release writes them.
#[rstest]
fn records_from_earlier_releases_are_never_pruned() {
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);
    write_legacy(&dir, 0..3);
    remove(&store, &identifier(3), 1_000);
    remove(&store, &identifier(4), 1_000);

    store.prune_await_deletions(1, 0).expect("prune");

    assert_eq!(kept(&store, 5), vec![0, 1, 2, 4]);
}

#[rstest]
fn a_record_written_after_a_rollback_survives_the_next_upgrade() {
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);
    remove_all(&store, 2);
    write_legacy(&dir, 2..3);

    let upgraded = QueueStore::open(dir.path()).expect("reopen");
    remove(&upgraded, &identifier(3), 1_000);
    upgraded.prune_await_deletions(1, 0).expect("prune");

    assert_eq!(kept(&upgraded, 4), vec![2, 3]);
}

/// A pass that can drop nothing still waits for `slack` more records before
/// reading them and the history again.
#[rstest]
fn a_pass_that_drops_nothing_is_not_repeated_on_every_removal() {
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);
    write_legacy(&dir, 0..6);
    store.prune_await_deletions(1, 2).expect("nothing to drop");

    remove(&store, &identifier(6), 1);
    remove(&store, &identifier(7), 1);
    store.prune_await_deletions(1, 2).expect("too soon");
    assert_eq!(kept(&store, 8).len(), 8);

    remove(&store, &identifier(8), 1);
    store.prune_await_deletions(1, 2).expect("due again");
    assert_eq!(kept(&store, 9), vec![0, 1, 2, 3, 4, 5, 8]);
}

/// One corrupt file must not stop the daemon from starting.
#[rstest]
fn an_unparsable_record_is_kept_and_does_not_stop_the_store_opening() {
    let dir = TempDir::new().expect("tempdir");
    open_store(&dir);
    fs::write(record_path(&dir, &identifier(0)), b"{").expect("damage");

    let store = QueueStore::open(dir.path()).expect("open despite it");
    remove_all_from(&store, 1..3);
    store.prune_await_deletions(1, 0).expect("prune");

    assert_eq!(kept(&store, 3), vec![0, 2]);
}

/// A record that cannot be read at all is a failing disk, not a corrupt file.
#[rstest]
fn a_record_that_cannot_be_read_fails_the_pass_and_the_open() {
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);
    remove_all(&store, 2);
    fs::create_dir(record_path(&dir, &identifier(2))).expect("block");

    assert!(store.prune_await_deletions(0, 0).is_err());
    assert!(QueueStore::open(dir.path()).is_err());
}

fn remove_all_from(store: &QueueStore, numbers: std::ops::Range<usize>) {
    for number in numbers {
        remove(store, &identifier(number), 1_000);
    }
}

fn record_gauge(snapshotter: &Snapshotter) -> Option<f64> {
    let metrics = snapshotter.snapshot().into_vec();
    metrics.into_iter().find_map(|(key, _, _, value)| {
        match (key.key().name() == "comenqd_removal_records", value) {
            (true, DebugValue::Gauge(value)) => Some(value.into_inner()),
            _ => None,
        }
    })
}

/// The `del` skips its own pass, and the running one selected before it.
#[rstest]
fn a_removal_during_a_pass_leaves_the_gauge_equal_to_the_files() {
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);
    remove_all(&store, 258);
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();

    metrics::with_local_recorder(&recorder, || {
        store.prune_removal_records_pausing(1, || {
            remove(&store, "ffffffff", 1_000);
            store.prune_removal_records(1);
        });
    });

    let files = fs::read_dir(dir.path().join("await-deletions")).expect("list");
    assert_eq!(files.count(), 2);
    assert_eq!(record_gauge(&snapshotter), Some(2.0));
}
