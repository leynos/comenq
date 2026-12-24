//! Durable records of removed requests.
//!
//! One file per identifier, written before its entry is removed and holding no
//! comment text. It keeps a deleted identifier lifetime from exposing an older
//! URL, and tells `status` that the request was removed rather than never
//! queued. Each is numbered in the order of removal; records from earlier
//! releases have no number and are kept. Of the numbered ones only the newest
//! are kept, plus any that still hide an earlier post.

use super::{QueueStore, Result, StoreError, StoredEntry, is_valid_id};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::MutexGuard;

/// Sub-directory holding deletion markers for deterministic identifiers.
pub(super) const AWAIT_DELETIONS_DIR: &str = "await-deletions";

/// Remove the deletion marker at `path` if it exists.
///
/// Returns `Ok(true)` when a marker was found and removed, `Ok(false)` when
/// none existed, and the I/O error for any other failure. Scope: used by
/// reconciliation only; it does not sync the parent directory, so the caller
/// does that once after the last removal.
fn remove_marker_if_present(path: &std::path::Path) -> Result<bool> {
    match fs::read(path) {
        Ok(_) => {
            fs::remove_file(path)?;
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Remove a file that a completed post may already have removed.
pub(super) fn remove_if_present(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// Delete a marker and sync its parent directory.
///
/// The parent sync makes the removal durable: a marker resurrected by a crash
/// would keep hiding an already-posted URL.
fn remove_marker_durably(path: &Path) -> Result<()> {
    fs::remove_file(path)?;
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "deletion marker has no parent")
    })?;
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}

/// Incarnation hidden by the latest successful deletion of an entry.
#[derive(Debug, Deserialize, Serialize)]
pub(super) struct AwaitDeletionRecord {
    incarnation: String,
    /// Place in the order of removals; absent from records written by earlier
    /// releases, which also ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) sequence: Option<u64>,
    /// Unix time of removal; absent from records written by earlier releases,
    /// which also ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) removed_at: Option<u64>,
    /// Claim token of the posting attempt open at removal, cleared when that
    /// attempt is refused. Earlier releases ignore it too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    attempt: Option<String>,
    /// Copied from the entry: an earlier attempt may have created the comment.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unconfirmed: bool,
}

/// What a readable removal record says.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Removal {
    /// Claim token of an attempt open at removal and not since refused.
    pub(crate) attempt: Option<String>,
    /// Whether an attempt before that one may have created the comment.
    pub(crate) unconfirmed: bool,
}

/// Proof that the record lock is held, required to replace or unlink a record.
pub(super) type RecordGuard<'a> = MutexGuard<'a, Records>;

/// What the record lock guards.
#[derive(Debug, Default)]
pub(super) struct Records {
    /// The last sequence number given.
    last_sequence: u64,
    /// Identifier of the post under way: from its claim until its success is in
    /// history, or until no success can arrive.
    pub(super) posting: Option<String>,
}

impl QueueStore {
    /// Check whether the latest queue lifetime was deleted without posting.
    pub(crate) fn await_lifetime_was_deleted(&self, id: &str) -> Result<bool> {
        match fs::read(self.await_deletion_path(id)?) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Exclude other replacements and unlinks of removal records.
    pub(super) fn lock_records(&self) -> RecordGuard<'_> {
        // A panic leaves the number valid: at worst one is skipped.
        self.record_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Carry on numbering above every record on disk, failing if one cannot be
    /// read. One that cannot be parsed is kept and reported instead, so that a
    /// corrupt file does not stop the daemon: it is never compared by number,
    /// so passing over whatever number it had is safe.
    pub(super) fn resume_record_sequence(&self) -> Result<()> {
        let mut highest = 0;
        for id in self.removal_record_ids()? {
            let Some(bytes) = self.record_file(&id)? else {
                continue;
            };
            match serde_json::from_slice::<AwaitDeletionRecord>(&bytes) {
                Ok(record) => highest = highest.max(record.sequence.unwrap_or(0)),
                Err(_) => tracing::warn!(%id, "Keeping an unparsable removal record"),
            }
        }
        self.lock_records().last_sequence = highest;
        Ok(())
    }

    /// Note that a post for `id` is under way, so its records are not pruned.
    pub(crate) fn post_started(&self, id: &str) {
        self.lock_records().posting = Some(id.to_owned());
    }

    /// Note that no further success can arrive from the post under way: it is
    /// in history, or it failed, or its worker is gone.
    pub(crate) fn post_ended(&self) {
        self.lock_records().posting = None;
    }

    /// Read `id`'s removal record, failing rather than guessing when it
    /// cannot be understood.
    pub(crate) fn removal_record(&self, id: &str) -> Result<Option<Removal>> {
        match fs::read(self.await_deletion_path(id)?) {
            Ok(bytes) => {
                let record: AwaitDeletionRecord = serde_json::from_slice(&bytes)?;
                Ok(Some(Removal {
                    attempt: record.attempt,
                    unconfirmed: record.unconfirmed,
                }))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Record a deletion before removing its entry so stale successes stay hidden.
    pub(super) fn write_await_deletion(&self, entry: &StoredEntry, removed_at: u64) -> Result<()> {
        let mut records = self.lock_records();
        // Counting one removal at a time cannot exhaust a u64.
        records.last_sequence = records.last_sequence.saturating_add(1);
        let record = AwaitDeletionRecord {
            incarnation: entry.incarnation.clone(),
            sequence: Some(records.last_sequence),
            removed_at: Some(removed_at),
            attempt: entry.claim_token.clone(),
            unconfirmed: entry.may_have_posted(),
        };
        self.write_record(&records, &entry.id, &record)
    }

    fn write_record(
        &self,
        _held: &RecordGuard<'_>,
        id: &str,
        record: &AwaitDeletionRecord,
    ) -> Result<()> {
        let bytes = serde_json::to_vec(record)?;
        self.write_atomic(&self.await_deletion_path(id)?, &bytes)
    }

    /// Record that the attempt `claim_token` was refused. A request removed
    /// during it was not posted by that attempt; `unconfirmed` still speaks for
    /// earlier ones.
    pub(crate) fn settle_refused_attempt(&self, id: &str, claim_token: &str) -> Result<()> {
        let held = self.lock_records();
        let path = self.await_deletion_path(id)?;
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let mut record: AwaitDeletionRecord = serde_json::from_slice(&bytes)?;
        if record.attempt.as_deref() != Some(claim_token) {
            return Ok(());
        }
        record.attempt = None;
        self.write_record(&held, id, &record)
    }

    /// Remove a deletion marker when the posting belongs to it or its successor.
    pub(crate) fn clear_await_deletion(&self, id: &str, incarnation: &str) -> Result<()> {
        let _held = self.lock_records();
        let path = self.await_deletion_path(id)?;
        match fs::read(&path) {
            Ok(bytes) => self.clear_marker(&path, id, incarnation, &bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    /// Remove a marker that still describes `id`, then sync its parent.
    ///
    /// A marker for another incarnation is left in place: it still hides an
    /// earlier incarnation's URL.
    fn clear_marker(&self, path: &Path, id: &str, incarnation: &str, bytes: &[u8]) -> Result<()> {
        let marker: AwaitDeletionRecord = serde_json::from_slice(bytes)?;
        if !self.marker_applies(id, incarnation, &marker)? {
            return Ok(());
        }
        remove_marker_durably(path)
    }

    /// Report whether `incarnation` owns either the marker or the live entry.
    ///
    /// The entry lookup runs unconditionally, so a storage failure surfaces
    /// even when the marker alone would have justified the removal.
    fn marker_applies(
        &self,
        id: &str,
        incarnation: &str,
        marker: &AwaitDeletionRecord,
    ) -> Result<bool> {
        let current_matches = match self.find(id) {
            Ok(entry) => entry.incarnation == incarnation,
            Err(StoreError::UnknownId(_)) => false,
            Err(error) => return Err(error),
        };
        Ok(marker.incarnation == incarnation || current_matches)
    }

    /// Clear a deletion marker left before a crash that did not remove its entry.
    pub(super) fn reconcile_await_deletions(&self) -> Result<()> {
        if self.remove_markers_of_queued_entries()? {
            // Persist reconciliation before a later completion can outlive the
            // entry while a resurrected tombstone still hides its URL.
            fs::File::open(&self.await_deletions_dir)?.sync_all()?;
        }
        Ok(())
    }

    /// Remove the deletion marker of every queued entry that still has one.
    ///
    /// Returns whether any marker was removed, so the caller knows whether the
    /// directory needs syncing. Scope: used by `reconcile_await_deletions` only.
    fn remove_markers_of_queued_entries(&self) -> Result<bool> {
        let mut removed_marker = false;
        for entry in self.entries()? {
            let path = self.await_deletion_path(&entry.id)?;
            removed_marker |= remove_marker_if_present(&path)?;
        }
        Ok(removed_marker)
    }

    /// Resolve an identifier's durable deletion marker path.
    pub(super) fn await_deletion_path(&self, id: &str) -> Result<PathBuf> {
        if is_valid_id(id) {
            Ok(self.await_deletions_dir.join(id))
        } else {
            Err(StoreError::InvalidId(id.to_owned()))
        }
    }
}
