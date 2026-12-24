//! Pruning removal records.
//!
//! Which records have expired is the domain's [`expired_records`]; this reads
//! their ages and unlinks them. A record that still hides an earlier post is
//! never offered. A pass selects without the queue lock, then unlinks each
//! record only if it is still the one selected.

use super::await_deletions::{AwaitDeletionRecord, remove_if_present};
use super::{QueueStore, Result, history, is_valid_id};
use crate::metrics::removals as metrics;
use comenq_domain::{RecordAge, expired_records};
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
    bytes: Vec<u8>,
}

/// An unreadable record has no number, so it is never taken for the newest.
fn record_age(bytes: &[u8], modified: SystemTime) -> RecordAge {
    let record = serde_json::from_slice::<AwaitDeletionRecord>(bytes).ok();
    if let Some(sequence) = record.as_ref().and_then(|record| record.sequence) {
        return RecordAge::Numbered(sequence);
    }
    let seconds = record
        .and_then(|record| record.removed_at)
        .unwrap_or_else(|| {
            modified
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs())
        });
    RecordAge::Unnumbered { seconds, modified }
}

/// The outcome of choosing what to drop.
#[derive(Debug)]
pub(super) struct Selection {
    pub(super) expired: Vec<Expired>,
    records: usize,
}

impl QueueStore {
    /// Prune removal records, logging and counting rather than failing: the
    /// removal or startup that triggered it has already succeeded.
    ///
    /// Safe to run without the queue lock, so that `del` need not wait for it.
    pub(crate) fn prune_removal_records(&self, keep: usize) {
        match self.prune_await_deletions(keep, REMOVAL_RECORD_SLACK) {
            Ok(None) => {}
            Ok(Some(0)) => metrics::record_prune_pass("unchanged"),
            Ok(Some(_)) => metrics::record_prune_pass("removed"),
            Err(error) => {
                metrics::record_prune_pass("failed");
                tracing::warn!(
                    error_kind = error.category(),
                    "Failed to prune removal records"
                );
            }
        }
    }

    /// Once more than `keep + slack` records exist, drop those the domain says
    /// have expired, and return how many; `None` if no pass was due.
    ///
    /// A record whose identifier has a success in history is kept and takes no
    /// place: dropping it would let an older URL be reported for a reused
    /// identifier. After a pass, even one that could drop nothing, the next
    /// waits for `slack` more records, so the history scan is not repeated on
    /// every removal.
    pub(super) fn prune_await_deletions(&self, keep: usize, slack: usize) -> Result<Option<usize>> {
        // A pass already running will serve this caller too.
        let Ok(mut floor) = self.prune_floor.try_lock() else {
            return Ok(None);
        };
        let Some(selection) = self.select_expired(keep, keep.saturating_add(slack).max(*floor))?
        else {
            return Ok(None);
        };
        let records = selection.records;
        let remaining = self.remove_expired(selection)?;
        *floor = remaining.saturating_add(slack);
        let removed = records.saturating_sub(remaining);
        if removed > 0 {
            tracing::debug!(removed, remaining, "Pruned removal records");
        }
        Ok(Some(removed))
    }

    /// Choose the records to drop, when more than `threshold` exist.
    pub(super) fn select_expired(
        &self,
        keep: usize,
        threshold: usize,
    ) -> Result<Option<Selection>> {
        let ids = self.removal_record_ids()?;
        metrics::record_removal_records(ids.len());
        if ids.len() <= threshold {
            return Ok(None);
        }
        let hiding = history::completed_ids(&self.history_path, &ids)?;
        let dated = ids
            .difference(&hiding)
            .filter_map(|id| {
                let (bytes, modified) = self.record_file(id)?;
                let age = record_age(&bytes, modified);
                Some((
                    Expired {
                        id: id.clone(),
                        bytes,
                    },
                    age,
                ))
            })
            .collect();
        Ok(Some(Selection {
            expired: expired_records(dated, keep),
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
            let current = self.record_file(&expired.id).map(|(bytes, _)| bytes);
            if current.as_ref() == Some(&expired.bytes) {
                remove_if_present(&self.await_deletion_path(&expired.id)?)?;
                remaining -= 1;
            }
        }
        fs::File::open(&self.await_deletions_dir)?.sync_all()?;
        metrics::record_removal_records(remaining);
        Ok(remaining)
    }

    pub(super) fn removal_record_ids(&self) -> Result<HashSet<String>> {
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

    /// The bytes and file time of `id`'s record, or `None` if it has gone.
    fn record_file(&self, id: &str) -> Option<(Vec<u8>, SystemTime)> {
        let path = self.await_deletion_path(id).ok()?;
        let modified = fs::metadata(&path).ok()?.modified().ok()?;
        Some((fs::read(&path).ok()?, modified))
    }
}
