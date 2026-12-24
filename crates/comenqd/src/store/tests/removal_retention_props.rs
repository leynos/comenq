//! The retention rule over generated records.

use super::*;
use crate::store::history::HistoryRecord;
use proptest::prelude::*;
use std::collections::BTreeSet;
use std::time::{Duration, UNIX_EPOCH};

/// One generated record: whether this daemon numbered it, its recorded second,
/// its file's time, and whether an earlier post is in history.
#[derive(Debug, Clone)]
struct Generated {
    numbered: bool,
    removed_at: u64,
    modified: (u64, u32),
    posted: bool,
}

fn generated() -> impl Strategy<Value = Generated> {
    let numbered = prop::bool::weighted(0.6);
    let posted = prop::bool::weighted(0.25);
    (numbered, 0..3_u64, (0..3_u64, 0..3_u32), posted).prop_map(
        |(numbered, removed_at, modified, posted)| Generated {
            numbered,
            removed_at,
            modified,
            posted,
        },
    )
}

fn write(dir: &TempDir, store: &QueueStore, id: &str, record: &Generated) {
    let path = dir.path().join("await-deletions").join(id);
    if record.numbered {
        store
            .write_await_deletion(&entry(id), record.removed_at)
            .expect("record removal");
    } else {
        let bytes = format!(
            r#"{{"incarnation":"gone","removed_at":{}}}"#,
            record.removed_at
        );
        fs::write(&path, bytes).expect("write record");
    }
    let (seconds, nanos) = record.modified;
    fs::File::options()
        .write(true)
        .open(&path)
        .and_then(|file| file.set_modified(UNIX_EPOCH + Duration::new(seconds, nanos * 100)))
        .expect("date record");
    if record.posted {
        store
            .append_history(&HistoryRecord::success(&entry(id), "hash", 2, None))
            .expect("record post");
    }
}

fn entry(id: &str) -> StoredEntry {
    StoredEntry {
        id: id.into(),
        incarnation: "earlier".into(),
        order: 0,
        flutter_seconds: 0,
        enqueued_at: 1,
        not_before: 0,
        claim_token: None,
        unconfirmed: false,
        request: request("posted before"),
    }
}

/// The identifiers that must survive one pass.
fn expected(records: &[(String, Generated)], keep: usize, slack: usize) -> BTreeSet<String> {
    let all = records.iter().map(|(id, _)| id.clone());
    if records.len() <= keep + slack {
        return all.collect();
    }
    // Numbered records are as new as their insertion, whatever the clock said;
    // the others are older, and dated by their times.
    let age = |index: usize, record: &Generated| {
        if record.numbered {
            (1, index as u64, (0, 0))
        } else {
            (0, record.removed_at, record.modified)
        }
    };
    let mut plain: Vec<_> = records
        .iter()
        .enumerate()
        .filter(|(_, (_, record))| !record.posted)
        .map(|(index, (id, record))| (age(index, record), id))
        .collect();
    plain.sort_by_key(|(age, _)| std::cmp::Reverse(*age));
    // Everything no older than the last record with a place, ties included.
    let oldest_kept = keep
        .min(plain.len())
        .checked_sub(1)
        .and_then(|last| plain.get(last))
        .map(|(age, _)| *age);
    let newest = plain
        .iter()
        .filter(|(age, _)| oldest_kept.is_some_and(|oldest| *age >= oldest))
        .map(|(_, id)| (*id).clone());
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
