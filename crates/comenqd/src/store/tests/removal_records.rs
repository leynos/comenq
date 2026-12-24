//! Retention of the records that tell a removed request from an unknown one.

use super::*;
use crate::store::AwaitState;
use crate::store::history::HistoryRecord;
use std::path::PathBuf;
use std::time::{Duration, UNIX_EPOCH};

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
        let removed_at = UNIX_EPOCH + Duration::from_secs(1_000 + number as u64);
        fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_modified(removed_at))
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
        .write_await_deletion(&entry("1a2b3c4d"))
        .expect("record removal");

    let bytes = fs::read(record_path(&dir, "1a2b3c4d")).expect("read record");
    let value: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
    assert!(value["removed_at"].as_u64().is_some_and(|at| at > 0));
    let previous: Previous = serde_json::from_slice(&bytes).expect("previous format");
    assert_eq!(previous.incarnation, "lifetime");
}

#[rstest]
#[case::within(2, true)]
#[case::beyond(1, false)]
fn a_recent_lookup_reads_only_the_newest_records(#[case] limit: usize, #[case] found: bool) {
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);
    record_post(&store, "00000001");
    record_post(&store, "00000002");

    let state = store
        .resolve_recent_completion("00000001", limit)
        .expect("lookup");

    assert_eq!(matches!(state, AwaitState::Posted { .. }), found);
}

#[rstest]
fn opening_existing_data_prunes_an_overfull_record_directory() {
    let dir = TempDir::new().expect("tempdir");
    drop(open_store(&dir));
    let count = 4_096 + 256 + 1;
    write_records(&dir, count);

    let store = open_store(&dir);

    assert_eq!(
        kept(&store, count),
        (count - 4_096..count).collect::<Vec<_>>()
    );
}
