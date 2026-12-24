//! The retention rule over generated records.

use super::*;
use crate::store::history::HistoryRecord;
use proptest::prelude::*;
use std::collections::BTreeSet;
use std::time::{Duration, UNIX_EPOCH};

/// One generated record: its recorded second, its file's time, and whether an
/// earlier post of the identifier is in history.
#[derive(Debug, Clone)]
struct Generated {
    removed_at: u64,
    modified: (u64, u32),
    posted: bool,
}

fn generated() -> impl Strategy<Value = Generated> {
    (0..3_u64, (0..3_u64, 0..3_u32), prop::bool::weighted(0.25)).prop_map(
        |(removed_at, modified, posted)| Generated {
            removed_at,
            modified,
            posted,
        },
    )
}

fn write(dir: &TempDir, store: &QueueStore, id: &str, record: &Generated) {
    let path = dir.path().join("await-deletions").join(id);
    let bytes = format!(
        r#"{{"incarnation":"gone","removed_at":{}}}"#,
        record.removed_at
    );
    fs::write(&path, bytes).expect("write record");
    let (seconds, nanos) = record.modified;
    fs::File::options()
        .write(true)
        .open(&path)
        .and_then(|file| file.set_modified(UNIX_EPOCH + Duration::new(seconds, nanos * 100)))
        .expect("date record");
    if record.posted {
        let entry = StoredEntry {
            id: id.into(),
            incarnation: "earlier".into(),
            order: 0,
            flutter_seconds: 0,
            enqueued_at: 1,
            not_before: 0,
            claim_token: None,
            unconfirmed: false,
            request: request("posted before"),
        };
        store
            .append_history(&HistoryRecord::success(&entry, "hash", 2, None))
            .expect("record post");
    }
}

/// The identifiers that must survive one pass.
fn expected(records: &[(String, Generated)], keep: usize, slack: usize) -> BTreeSet<String> {
    let all = records.iter().map(|(id, _)| id.clone());
    if records.len() <= keep + slack {
        return all.collect();
    }
    let mut plain: Vec<_> = records
        .iter()
        .filter(|(_, record)| !record.posted)
        .collect();
    let age = |record: &Generated| (record.removed_at, record.modified);
    plain.sort_by_key(|(_, record)| std::cmp::Reverse(age(record)));
    // Everything no older than the last record with a place, ties included.
    let oldest_kept = keep
        .min(plain.len())
        .checked_sub(1)
        .and_then(|last| plain.get(last))
        .map(|(_, record)| age(record));
    let newest = plain
        .iter()
        .filter(|(_, record)| oldest_kept.is_some_and(|oldest| age(record) >= oldest))
        .map(|(id, _)| id.clone());
    let hiding = records.iter().filter(|(_, record)| record.posted);
    newest.chain(hiding.map(|(id, _)| id.clone())).collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn a_pass_keeps_the_newest_records_and_those_hiding_a_post(
        records in prop::collection::vec(generated(), 0..10),
        keep in 0..6_usize,
        slack in 0..4_usize,
    ) {
        let dir = TempDir::new().expect("tempdir");
        let store = open_store(&dir);
        let records: Vec<(String, Generated)> = records
            .into_iter()
            .enumerate()
            .map(|(number, record)| (format!("{number:08x}"), record))
            .collect();
        for (id, record) in &records {
            write(&dir, &store, id, record);
        }

        store.prune_await_deletions(keep, slack).expect("prune");

        let kept: BTreeSet<String> = records
            .iter()
            .map(|(id, _)| id.clone())
            .filter(|id| store.removal_record(id).expect("read").is_some())
            .collect();
        prop_assert_eq!(kept, expected(&records, keep, slack));
    }
}
