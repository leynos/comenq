//! Durable records of removed requests.
//!
//! One file per identifier, written before its entry is removed and holding no
//! comment text. It keeps a deleted identifier lifetime from exposing an older
//! URL, and tells `status` that the request was removed rather than never
//! queued. Each records its removal time; records from earlier releases are
//! dated by their modification time. Only the newest are kept, plus any that
//! still hide an earlier post.

use super::{QueueStore, Result, StoreError, StoredEntry, history, is_valid_id};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Sub-directory holding deletion markers for deterministic identifiers.
pub(super) const AWAIT_DELETIONS_DIR: &str = "await-deletions";

/// Removal records retained by pruning.
const MAX_REMOVAL_RECORDS: usize = 4096;
/// Records allowed beyond the retained number before pruning runs, so that the
/// history scan it needs happens once in this many removals.
const REMOVAL_RECORD_SLACK: usize = 256;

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

/// Seconds since the epoch, or zero for an earlier time.
fn unix_seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// Remove a file that a completed post may already have removed.
fn remove_if_present(path: &Path) -> Result<()> {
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
struct AwaitDeletionRecord {
    incarnation: String,
    /// Unix time of removal; absent from records written by earlier releases,
    /// which also ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    removed_at: Option<u64>,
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

    /// Read `id`'s removal record, failing rather than guessing when it
    /// cannot be understood.
    pub(crate) fn removal_is_recorded(&self, id: &str) -> Result<bool> {
        match fs::read(self.await_deletion_path(id)?) {
            Ok(bytes) => {
                serde_json::from_slice::<AwaitDeletionRecord>(&bytes)?;
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Record a deletion before removing its entry so stale successes stay hidden.
    pub(super) fn write_await_deletion(&self, entry: &StoredEntry) -> Result<()> {
        let marker = serde_json::to_vec(&AwaitDeletionRecord {
            incarnation: entry.incarnation.clone(),
            removed_at: Some(unix_seconds(SystemTime::now())),
        })?;
        self.write_atomic(&self.await_deletion_path(&entry.id)?, &marker)
    }

    /// Remove a deletion marker when the posting belongs to it or its successor.
    pub(crate) fn clear_await_deletion(&self, id: &str, incarnation: &str) -> Result<()> {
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

    /// Prune removal records, logging rather than failing: the removal or
    /// startup that triggered it has already succeeded.
    ///
    /// Safe to run without the queue lock, so that `del` need not wait for it.
    pub(crate) fn prune_removal_records(&self) {
        if let Err(error) = self.prune_await_deletions(MAX_REMOVAL_RECORDS, REMOVAL_RECORD_SLACK) {
            tracing::warn!(
                error_kind = error.category(),
                "Failed to prune removal records"
            );
        }
    }

    /// Once more than `keep + slack` records exist, keep the newest `keep`
    /// besides any whose identifier has a success in history.
    ///
    /// Dropping such a record would let an older URL be reported for a reused
    /// identifier. After a pass, the next waits for `slack` more records, so
    /// the history scan is not repeated on every removal.
    pub(super) fn prune_await_deletions(&self, keep: usize, slack: usize) -> Result<()> {
        // A pass already running will serve this caller too.
        let Ok(mut floor) = self.prune_floor.try_lock() else {
            return Ok(());
        };
        let ids = self.removal_record_ids()?;
        if ids.len() <= keep.saturating_add(slack).max(*floor) {
            return Ok(());
        }
        let hiding = history::completed_ids(&self.history_path, &ids)?;
        let mut dated: Vec<(u64, &String)> = ids
            .difference(&hiding)
            .filter_map(|id| Some((self.removed_at(id)?, id)))
            .collect();
        dated.sort_unstable_by(|left, right| right.cmp(left));
        let mut remaining = ids.len();
        for (removed_at, id) in dated.into_iter().skip(keep) {
            // A removal since the listing may have rewritten this record.
            if self.removed_at(id) == Some(removed_at) {
                remove_if_present(&self.await_deletion_path(id)?)?;
                remaining -= 1;
            }
        }
        *floor = remaining.saturating_add(slack);
        fs::File::open(&self.await_deletions_dir)?.sync_all()?;
        Ok(())
    }

    fn removal_record_ids(&self) -> Result<HashSet<String>> {
        let names = fs::read_dir(&self.await_deletions_dir)?
            .map(|file| file.map(|file| file.file_name()))
            .collect::<io::Result<Vec<_>>>()?;
        // Temporary siblings of a half-written record are not identifiers.
        Ok(names
            .into_iter()
            .filter_map(|name| name.into_string().ok())
            .filter(|name| is_valid_id(name))
            .collect())
    }

    /// When `id` was removed, or `None` if its record has gone meanwhile.
    fn removed_at(&self, id: &str) -> Option<u64> {
        let path = self.await_deletion_path(id).ok()?;
        let recorded = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<AwaitDeletionRecord>(&bytes).ok())
            .and_then(|record| record.removed_at);
        recorded.or_else(|| Some(unix_seconds(fs::metadata(&path).ok()?.modified().ok()?)))
    }

    /// Resolve an identifier's durable deletion marker path.
    fn await_deletion_path(&self, id: &str) -> Result<PathBuf> {
        if is_valid_id(id) {
            Ok(self.await_deletions_dir.join(id))
        } else {
            Err(StoreError::InvalidId(id.to_owned()))
        }
    }
}
