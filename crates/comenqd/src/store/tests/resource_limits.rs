//! Durable capacity and bounded persisted-entry read tests.

use super::{StoreError, immediate, open_store, request};
use crate::store::MAX_QUEUE_ENTRIES;
use crate::store::bounds::{MAX_ENTRY_BYTES, MAX_QUEUE_BYTES, entry_headroom};
use crate::store::{QueueStore, StoredEntry};
use comenq_lib::CommentRequest;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

fn entry(request: CommentRequest, order: i64, enqueued_at: u64) -> StoredEntry {
    StoredEntry {
        id: super::entry_id(&request, enqueued_at),
        order,
        flutter_seconds: 0,
        enqueued_at,
        not_before: 0,
        claim_token: None,
        unconfirmed: Some(false),
        incarnation: uuid::Uuid::new_v4().to_string(),
        request,
    }
}

fn write_sparse_file(path: &Path, bytes: u64) {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .expect("create sparse queue file")
        .set_len(bytes)
        .expect("size sparse queue file");
}

fn write_entry(entries_dir: &Path, entry: &StoredEntry) -> u64 {
    let bytes = serde_json::to_vec_pretty(entry).expect("serialize stored entry");
    fs::write(entries_dir.join(format!("{}.json", entry.id)), &bytes).expect("write stored entry");
    u64::try_from(bytes.len()).expect("entry size fits u64")
}

fn write_padding(entries_dir: &Path, used: u64, requested: u64, final_count: usize, extra: u64) {
    // The sparse padding record exceeds MAX_ENTRY_BYTES and has no mutation
    // headroom; reserve for the other existing records and the candidate put.
    let each = entry_headroom(&entry(request("any"), 0, 0));
    let headroom =
        u64::try_from(final_count.saturating_sub(1)).expect("entry count fits u64") * each;
    let padding = MAX_QUEUE_BYTES - used - requested - headroom + extra;
    write_sparse_file(&entries_dir.join("padding.json"), padding);
}

#[test]
fn put_is_admitted_when_existing_data_leaves_exactly_enough_budget() {
    let dir = TempDir::new().expect("create queue directory");
    open_store(&dir)
        .put(request("existing"), &immediate(0), 1_000)
        .expect("put existing entry");

    let entries_dir = dir.path().join("entries");
    let existing_bytes = fs::metadata(entries_dir.join(format!(
        "{}.json",
        super::entry_id(&request("existing"), 1_000)
    )))
    .expect("read existing entry metadata")
    .len();
    let candidate = entry(request("at the limit"), 1, 1_001);
    let candidate_bytes = u64::try_from(
        serde_json::to_vec_pretty(&candidate)
            .expect("serialize candidate")
            .len(),
    )
    .expect("candidate size fits u64");
    write_padding(&entries_dir, existing_bytes, candidate_bytes, 3, 0);

    let store = QueueStore::open(dir.path()).expect("open within queue byte budget");
    let inserted = store
        .put(request("at the limit"), &immediate(0), 1_001)
        .expect("admit put at exact budget");

    assert_eq!(inserted.id, candidate.id);
    assert!(entries_dir.join(format!("{}.json", inserted.id)).exists());
    store
        .bump(&inserted.id)
        .expect("reorder within reserved headroom");
    let (claimed, _) = store
        .claim_next_due(0, 1_001)
        .expect("claim within reserved headroom")
        .expect("head entry is due");
    assert_eq!(claimed.id, inserted.id);
    let stored_bytes = fs::read_dir(&entries_dir)
        .expect("read entries after claim")
        .map(|item| {
            item.expect("read entry metadata")
                .metadata()
                .expect("entry metadata")
                .len()
        })
        .sum::<u64>();
    let headroom = store
        .entries()
        .expect("read valid entries after claim")
        .iter()
        .map(entry_headroom)
        .sum::<u64>();
    assert!(
        stored_bytes + headroom <= MAX_QUEUE_BYTES,
        "claim stays inside the durable budget"
    );
}

#[test]
fn put_is_rejected_before_persistence_when_existing_data_exhausts_budget() {
    let dir = TempDir::new().expect("create queue directory");
    open_store(&dir)
        .put(request("existing"), &immediate(0), 1_000)
        .expect("put existing entry");

    let entries_dir = dir.path().join("entries");
    let existing_bytes = fs::read_dir(&entries_dir)
        .expect("read entries directory")
        .map(|item| {
            item.expect("read entry metadata")
                .metadata()
                .expect("entry metadata")
                .len()
        })
        .sum::<u64>();
    let candidate = entry(request("over the limit"), 1, 1_001);
    let candidate_bytes = u64::try_from(
        serde_json::to_vec_pretty(&candidate)
            .expect("serialize candidate")
            .len(),
    )
    .expect("candidate size fits u64");
    write_padding(&entries_dir, existing_bytes, candidate_bytes, 3, 1);

    let store = QueueStore::open(dir.path()).expect("open within existing byte budget");
    let error = store
        .put(request("over the limit"), &immediate(0), 1_001)
        .expect_err("reject put before persistence");

    assert!(matches!(error, StoreError::QueueByteBudgetExceeded { .. }));
    assert!(!entries_dir.join(format!("{}.json", candidate.id)).exists());
}

#[test]
fn startup_counts_existing_entry_data_towards_the_admission_budget() {
    let dir = TempDir::new().expect("create queue directory");
    let existing = entry(request("already on disk"), 0, 1_000);
    let entries_dir = dir.path().join("entries");
    fs::create_dir_all(&entries_dir).expect("create entries directory");
    let existing_bytes = write_entry(&entries_dir, &existing);
    let candidate = entry(request("after restart"), 1, 1_001);
    let candidate_bytes = u64::try_from(
        serde_json::to_vec_pretty(&candidate)
            .expect("serialize candidate")
            .len(),
    )
    .expect("candidate size fits u64");
    write_padding(&entries_dir, existing_bytes, candidate_bytes, 3, 1);

    let store = QueueStore::open(dir.path()).expect("recover existing queue within budget");
    let error = store
        .put(request("after restart"), &immediate(0), 1_001)
        .expect_err("startup data must count against future puts");

    assert!(matches!(error, StoreError::QueueByteBudgetExceeded { .. }));
    assert!(entries_dir.join(format!("{}.json", existing.id)).exists());
    assert!(!entries_dir.join(format!("{}.json", candidate.id)).exists());
}

#[test]
fn startup_fails_closed_without_removing_data_over_the_byte_budget() {
    let dir = TempDir::new().expect("create queue directory");
    let entries_dir = dir.path().join("entries");
    fs::create_dir_all(&entries_dir).expect("create entries directory");
    let oversized_path = entries_dir.join("oversized.json");
    write_sparse_file(&oversized_path, MAX_QUEUE_BYTES + 1);

    let error = QueueStore::open(dir.path()).expect_err("reject an over-budget store");

    assert!(matches!(error, StoreError::QueueByteBudgetExceeded { .. }));
    assert_eq!(
        fs::metadata(oversized_path).expect("file remains").len(),
        MAX_QUEUE_BYTES + 1
    );
}

#[test]
fn startup_fails_closed_when_an_entry_has_no_mutation_headroom() {
    let dir = TempDir::new().expect("create queue directory");
    let entries_dir = dir.path().join("entries");
    fs::create_dir_all(&entries_dir).expect("create entries directory");

    let empty = entry(request(""), 0, 1_000);
    let empty_size = serde_json::to_vec_pretty(&empty)
        .expect("serialize empty entry")
        .len();
    let target_size = usize::try_from(MAX_ENTRY_BYTES - 1).expect("entry limit fits usize");
    let body = "x".repeat(target_size - empty_size);
    let near_limit = entry(request(&body), 0, 1_000);
    let persisted_size = write_entry(&entries_dir, &near_limit);
    assert_eq!(persisted_size, MAX_ENTRY_BYTES - 1);

    let error = QueueStore::open(dir.path()).expect_err("reject an unmodifiable entry");

    assert!(matches!(
        error,
        StoreError::EntryTooLarge {
            limit: MAX_ENTRY_BYTES,
            ..
        }
    ));
    assert!(entries_dir.join(format!("{}.json", near_limit.id)).exists());
}

#[test]
fn startup_fails_closed_when_existing_entry_count_exceeds_the_limit() {
    let dir = TempDir::new().expect("create queue directory");
    let entries_dir = dir.path().join("entries");
    fs::create_dir_all(&entries_dir).expect("create entries directory");
    for index in 0..=MAX_QUEUE_ENTRIES {
        fs::write(entries_dir.join(format!("{index:08x}.json")), b"{}").expect("write entry");
    }

    let error = QueueStore::open(dir.path()).expect_err("reject too many existing entries");

    assert!(matches!(error, StoreError::QueueFull(MAX_QUEUE_ENTRIES)));
    assert_eq!(
        fs::read_dir(entries_dir).expect("entries remain").count(),
        MAX_QUEUE_ENTRIES + 1
    );
}

#[test]
fn entries_skip_a_valid_but_oversized_record_and_keep_other_entries() {
    let dir = TempDir::new().expect("create queue directory");
    let entries_dir = dir.path().join("entries");
    fs::create_dir_all(&entries_dir).expect("create entries directory");

    let valid = entry(request("valid"), 0, 1_000);
    write_entry(&entries_dir, &valid);
    let oversized = entry(
        CommentRequest {
            body: "x".repeat(MAX_ENTRY_BYTES as usize),
            ..request("unused")
        },
        1,
        1_001,
    );
    let oversized_bytes = write_entry(&entries_dir, &oversized);
    assert!(oversized_bytes > MAX_ENTRY_BYTES);

    let store = QueueStore::open(dir.path()).expect("open under aggregate byte budget");
    let entries = store.entries().expect("read bounded entries");

    assert_eq!(entries, vec![valid]);
    assert!(entries_dir.join(format!("{}.json", oversized.id)).exists());
}

#[test]
fn entries_skip_records_whose_stored_id_does_not_match_the_filename() {
    let dir = TempDir::new().expect("create queue directory");
    let store = open_store(&dir);
    let entries_dir = dir.path().join("entries");
    let mut mismatched = entry(request("mismatched"), 0, 1_000);
    mismatched.id = "feedface".into();
    let path = entries_dir.join("deadbeef.json");
    let bytes = serde_json::to_vec_pretty(&mismatched).expect("serialize mismatched entry");
    fs::write(&path, bytes).expect("write mismatched entry");

    let entries = store.entries().expect("read queue entries");

    assert!(entries.is_empty());
    assert!(
        path.exists(),
        "listing must not remove the persisted record"
    );
}

/// Captures formatted tracing output without installing a process-wide subscriber.
#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .expect("lock log buffer")
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Verify unsafe entry data is skipped and never copied into bounds logs.
#[test]
fn entries_skip_corrupt_and_unsafe_records_without_logging_paths_or_ids() {
    use tracing_subscriber::prelude::*;

    let dir = TempDir::new().expect("create queue directory");
    let store = open_store(&dir);
    let entries_dir = dir.path().join("entries");
    let malicious_id = "../../private-token";
    let mut unsafe_entry = entry(request("unsafe"), 0, 1_000);
    unsafe_entry.id = malicious_id.into();
    let unsafe_bytes = serde_json::to_vec_pretty(&unsafe_entry).expect("serialize unsafe entry");
    fs::write(entries_dir.join("feedface.json"), unsafe_bytes).expect("write unsafe entry");
    let mut mismatched_entry = entry(request("mismatched"), 0, 1_001);
    mismatched_entry.id = "deadbeef".into();
    let mismatched_bytes =
        serde_json::to_vec_pretty(&mismatched_entry).expect("serialize mismatched entry");
    fs::write(entries_dir.join("badc0ffe.json"), mismatched_bytes).expect("write mismatched entry");
    fs::write(entries_dir.join("cafebabe.json"), b"{not valid json").expect("write corrupt entry");

    let buffer = LogBuffer::default();
    let writer = buffer.clone();
    let subscriber = tracing_subscriber::registry().with(
        tracing_subscriber::fmt::layer()
            .json()
            .with_writer(move || writer.clone())
            .with_filter(tracing_subscriber::filter::LevelFilter::ERROR),
    );
    let entries = tracing::subscriber::with_default(subscriber, || {
        store.entries().expect("unreadable records are skipped")
    });
    let output = String::from_utf8(buffer.0.lock().expect("read log buffer").clone())
        .expect("log output is UTF-8");

    assert!(entries.is_empty());
    assert!(output.contains("unsafe_identifier"));
    assert!(output.contains("identifier_mismatch"));
    assert!(output.contains("invalid_json"));
    assert!(!output.contains(malicious_id));
    assert!(!output.contains("deadbeef"));
    assert!(!output.contains("badc0ffe"));
    assert!(!output.contains(&dir.path().to_string_lossy().to_string()));
    assert!(entries_dir.join("feedface.json").exists());
    assert!(entries_dir.join("badc0ffe.json").exists());
    assert!(entries_dir.join("cafebabe.json").exists());
}
