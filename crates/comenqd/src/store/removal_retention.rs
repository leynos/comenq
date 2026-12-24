//! Which removal records are kept, and pruning the rest.
//!
//! The newest records are kept, plus any that still hide an earlier post.
//! Records tied on time with the oldest one kept are kept too. A pass selects what has expired without the queue lock, then unlinks each
//! record only if it is still the one selected.

use super::await_deletions::{AwaitDeletionRecord, remove_if_present};
use super::{QueueStore, Result, history, is_valid_id};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

/// Records allowed beyond the retained number before pruning runs, so that the
/// history scan it needs happens once in this many removals.
const REMOVAL_RECORD_SLACK: usize = 256;

/// One record a pass has chosen to drop, as it was when chosen.
#[derive(Debug)]
pub(super) struct Expired {
    id: String,
    contents: RecordFile,
}

/// A record's bytes and file time, which together identify it.
#[derive(Debug, PartialEq, Eq)]
struct RecordFile {
    bytes: Vec<u8>,
    modified: SystemTime,
}

impl RecordFile {
    /// Order of removal: the recorded second, then the file's own time.
    /// Records from earlier releases, and unreadable ones, have only the latter.
    fn age_key(&self) -> (u64, SystemTime) {
        let seconds = serde_json::from_slice::<AwaitDeletionRecord>(&self.bytes)
            .ok()
            .and_then(|record| record.removed_at)
            .unwrap_or_else(|| {
                self.modified
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_secs())
            });
        (seconds, self.modified)
    }
}

/// The outcome of choosing what to drop.
#[derive(Debug)]
pub(super) struct Selection {
    pub(super) expired: Vec<Expired>,
    records: usize,
}

impl QueueStore {
    /// Prune removal records, logging rather than failing: the removal or
    /// startup that triggered it has already succeeded.
    ///
    /// Safe to run without the queue lock, so that `del` need not wait for it.
    pub(crate) fn prune_removal_records(&self, keep: usize) {
        if let Err(error) = self.prune_await_deletions(keep, REMOVAL_RECORD_SLACK) {
            tracing::warn!(
                error_kind = error.category(),
                "Failed to prune removal records"
            );
        }
    }

    /// Once more than `keep + slack` records exist, keep the newest `keep`,
    /// any tied with the oldest of those, and any whose identifier has a
    /// success in history.
    ///
    /// Dropping such a record would let an older URL be reported for a reused
    /// identifier. After a pass, even one that could drop nothing, the next
    /// waits for `slack` more records, so the history scan is not repeated on
    /// every removal.
    pub(super) fn prune_await_deletions(&self, keep: usize, slack: usize) -> Result<()> {
        // A pass already running will serve this caller too.
        let Ok(mut floor) = self.prune_floor.try_lock() else {
            return Ok(());
        };
        let Some(selection) = self.select_expired(keep, keep.saturating_add(slack).max(*floor))?
        else {
            return Ok(());
        };
        let remaining = self.remove_expired(selection)?;
        *floor = remaining.saturating_add(slack);
        Ok(())
    }

    /// Choose the records to drop, when more than `threshold` exist.
    pub(super) fn select_expired(
        &self,
        keep: usize,
        threshold: usize,
    ) -> Result<Option<Selection>> {
        let ids = self.removal_record_ids()?;
        if ids.len() <= threshold {
            return Ok(None);
        }
        let hiding = history::completed_ids(&self.history_path, &ids)?;
        let mut dated: Vec<(&String, RecordFile)> = ids
            .difference(&hiding)
            .filter_map(|id| Some((id, self.record_file(id)?)))
            .collect();
        dated.sort_by_cached_key(|(_, file)| std::cmp::Reverse(file.age_key()));
        let oldest_kept = keep
            .checked_sub(1)
            .and_then(|last| dated.get(last))
            .map(|(_, file)| file.age_key());
        // Nothing orders records with equal times, so keep every one tied with
        // the last that has a place.
        let expired = dated
            .into_iter()
            .skip(keep)
            .skip_while(|(_, file)| Some(file.age_key()) == oldest_kept)
            .map(|(id, contents)| Expired {
                id: id.clone(),
                contents,
            })
            .collect();
        Ok(Some(Selection {
            expired,
            records: ids.len(),
        }))
    }

    /// Unlink the selected records and report how many remain.
    ///
    /// Each is read again under the record lock and unlinked only if it is
    /// unchanged, so a removal recorded since the selection survives.
    pub(super) fn remove_expired(&self, selection: Selection) -> Result<usize> {
        let mut remaining = selection.records;
        for expired in selection.expired {
            let _held = self.lock_records();
            if self.record_file(&expired.id).as_ref() == Some(&expired.contents) {
                remove_if_present(&self.await_deletion_path(&expired.id)?)?;
                remaining -= 1;
            }
        }
        fs::File::open(&self.await_deletions_dir)?.sync_all()?;
        Ok(remaining)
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

    /// The record for `id`, or `None` if it has gone meanwhile.
    fn record_file(&self, id: &str) -> Option<RecordFile> {
        let path = self.await_deletion_path(id).ok()?;
        Some(RecordFile {
            modified: fs::metadata(&path).ok()?.modified().ok()?,
            bytes: fs::read(&path).ok()?,
        })
    }
}
