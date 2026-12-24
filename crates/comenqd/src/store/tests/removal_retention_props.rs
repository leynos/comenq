//! The retention rule over generated records.
//!
//! It runs a pass over generated records and compares the survivors with a model,
//! catching combinations the named cases leave out.

use super::*;
use crate::store::history::HistoryRecord;
use proptest::prelude::*;
use std::collections::BTreeSet;

/// One generated record: whether this daemon numbered it, its recorded second,
/// and whether an earlier post is in history.
#[derive(Debug, Clone)]
struct Generated {
    numbered: bool,
    removed_at: u64,
    posted: bool,
}

fn generated() -> impl Strategy<Value = Generated> {
    let numbered = prop::bool::weighted(0.6);
    let posted = prop::bool::weighted(0.25);
    (numbered, 0..3_u64, posted).prop_map(|(numbered, removed_at, posted)| Generated {
        numbered,
        removed_at,
        posted,
    })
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
        unconfirmed: Some(false),
        request: request("posted before"),
    }
}

/// The identifiers that must survive one pass.
fn expected(records: &[(String, Generated)], keep: usize, slack: usize) -> BTreeSet<String> {
    let all = records.iter().map(|(id, _)| id.clone());
    if records.len() <= keep + slack {
        return all.collect();
    }
    // Only numbered records with no post on record take or lose a place; they
    // are as new as their insertion, whatever the clock said.
    let candidate = |record: &Generated| record.numbered && !record.posted;
    let newest = records
        .iter()
        .rev()
        .filter(|(_, r)| candidate(r))
        .take(keep);
    let others = records.iter().filter(|(_, r)| !candidate(r));
    newest.chain(others).map(|(id, _)| id.clone()).collect()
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
