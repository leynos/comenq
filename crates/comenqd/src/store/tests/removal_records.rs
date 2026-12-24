//! Retention of the records that tell a removed request from an unknown one.

use super::*;
use crate::config::Config;
use crate::queue::SharedQueue;
use crate::store::history::HistoryRecord;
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

/// Write records `0..count`, each removed one second after the one before.
fn write_records(dir: &TempDir, count: usize) {
    for number in 0..count {
        let path = record_path(dir, &identifier(number));
        fs::write(&path, br#"{"incarnation":"gone"}"#).expect("write record");
        set_modified(&path, 1_000 + number as u64, 0);
    }
}

fn set_modified(path: &std::path::Path, seconds: u64, nanos: u32) {
    fs::File::options()
        .write(true)
        .open(path)
        .and_then(|file| file.set_modified(UNIX_EPOCH + Duration::new(seconds, nanos)))
        .expect("date record");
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
    write_records(&dir, count);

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
    write_records(&dir, 6);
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
        unconfirmed: false,
        request: request("posted before"),
    }
}

fn record_post(store: &QueueStore, id: &str) {
    store
        .append_history(&HistoryRecord::success(&entry(id), "hash", 2, None))
        .expect("record post");
}

/// The recorded time wins over the file's, which a copy or restore may change.
#[rstest]
fn pruning_dates_a_record_by_its_recorded_removal_time() {
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);
    write_records(&dir, 3);
    fs::write(
        record_path(&dir, &identifier(2)),
        br#"{"incarnation":"gone","removed_at":1}"#,
    )
    .expect("rewrite record");

    store.prune_await_deletions(2, 0).expect("prune");

    assert_eq!(kept(&store, 3), vec![0, 1]);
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
        let path = records.join(identifier(number));
        fs::write(&path, b"{}").expect("record");
        // Ties are all kept, so give each record its own time.
        set_modified(&path, 1_000 + number as u64, 0);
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
    write_records(&dir, 4);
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
    set_modified(&record_path(&dir, &identifier(0)), 1_000, 0);

    store.remove_expired(selection).expect("remove");

    assert_eq!(kept(&store, 4), vec![0, 2, 3]);
}

/// Removal times are whole seconds, so the files' own times order ties.
#[rstest]
fn records_removed_in_the_same_second_are_ordered_by_file_time() {
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);
    for (number, nanos) in [(0, 300), (1, 100), (2, 200)] {
        let path = record_path(&dir, &identifier(number));
        fs::write(&path, br#"{"incarnation":"gone","removed_at":1000}"#).expect("write");
        set_modified(&path, 1_000, nanos);
    }

    store.prune_await_deletions(2, 0).expect("prune");

    assert_eq!(kept(&store, 3), vec![0, 2]);
}

fn write_tied(dir: &TempDir, numbers: std::ops::Range<usize>, seconds: u64) {
    for number in numbers {
        let path = record_path(dir, &identifier(number));
        let record = format!(r#"{{"incarnation":"gone","removed_at":{seconds}}}"#);
        fs::write(&path, record).expect("write record");
        set_modified(&path, seconds, 0);
    }
}

/// Nothing says which of two identical times came first, so dropping either
/// could drop the newer: here, the one with the lower identifier.
#[rstest]
fn records_tied_with_the_last_one_kept_are_all_kept() {
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);
    write_tied(&dir, 1..2, 1_000);
    // Removed after record 1, within the file system's time resolution.
    write_tied(&dir, 0..1, 1_000);
    write_tied(&dir, 2..3, 999);

    store.prune_await_deletions(1, 0).expect("prune");

    assert_eq!(kept(&store, 3), vec![0, 1]);
}

/// A pass that can drop nothing still waits for `slack` more records before
/// reading them and the history again.
#[rstest]
fn a_pass_over_tied_records_is_not_repeated_on_every_removal() {
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);
    write_tied(&dir, 0..6, 1_000);
    store.prune_await_deletions(3, 2).expect("tied pass");

    write_tied(&dir, 6..7, 1);
    store.prune_await_deletions(3, 2).expect("too soon");
    assert_eq!(kept(&store, 7).len(), 7);

    write_tied(&dir, 7..9, 1);
    store.prune_await_deletions(3, 2).expect("due again");
    assert_eq!(kept(&store, 9), vec![0, 1, 2, 3, 4, 5]);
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

/// A settle cut off after replacing the record leaves it with a new file time.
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
    set_modified(&record_path(&dir, "00000001"), u32::MAX.into(), 0);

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

/// Records without a number, readable or not, rank below every numbered one.
#[rstest]
#[case::earlier_daemon(br#"{"incarnation":"gone"}"#)]
#[case::unreadable(b"{")]
fn a_record_without_a_number_is_older_than_a_numbered_one(#[case] bytes: &[u8]) {
    let dir = TempDir::new().expect("tempdir");
    let old = record_path(&dir, "00000001");
    fs::create_dir_all(dir.path().join("await-deletions")).expect("directory");
    fs::write(&old, bytes).expect("write record");
    set_modified(&old, u32::MAX.into(), 0);
    let store = open_store(&dir);
    remove(&store, "00000002", 1);

    store.prune_await_deletions(1, 0).expect("prune");

    assert_eq!(kept(&store, 3), vec![2]);
}
