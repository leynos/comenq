//! Retention of the records that tell a removed request from an unknown one.

use super::*;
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

/// Dropping this record would let `await` report the earlier URL again.
#[rstest]
fn pruning_keeps_a_record_that_hides_an_earlier_post() {
    let dir = TempDir::new().expect("tempdir");
    let store = open_store(&dir);
    write_records(&dir, 6);
    let entry = StoredEntry {
        id: identifier(0),
        incarnation: "earlier".into(),
        order: 0,
        flutter_seconds: 0,
        enqueued_at: 1,
        not_before: 0,
        claim_token: None,
        request: request("posted before"),
    };
    store
        .append_history(&HistoryRecord::success(&entry, "hash", 2, None))
        .expect("record post");

    store.prune_await_deletions(3, 2).expect("prune");

    assert_eq!(kept(&store, 6), vec![0, 3, 4, 5]);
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
