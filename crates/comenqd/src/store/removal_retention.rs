//! Pruning removal records.
//!
//! Which records may go is the domain's [`expired_records`]. This module
//! gathers the facts it asks for and unlinks what it names. A pass selects
//! without the queue lock, then unlinks each record only if it is still the
//! one selected, no post for its identifier is under way and history has not
//! grown since the pass read it.
//!
//! The queue calls it when it opens and after `del`, to bound the records kept
//! for `isdone` and `await`.

use super::await_deletions::{AwaitDeletionRecord, remove_if_present};
use super::{QueueStore, Result, history, is_valid_id};
use crate::metrics::removals as metrics;
use comenq_domain::{RemovalCandidate, expired_records};
use std::collections::HashSet;
use std::fs;
use std::io;

/// Records allowed beyond the retained number before pruning runs. It only
/// limits how often the history scan happens, once in this many removals; which
/// records may go is decided by [`expired_records`], not by this.
const REMOVAL_RECORD_SLACK: usize = 256;

/// One record a pass has chosen to drop, as it was when chosen.
#[derive(Debug)]
pub(super) struct Expired {
    id: String,
    bytes: Vec<u8>,
}

/// The number of a record that has one and can be parsed.
fn sequence_of(bytes: &[u8]) -> Option<u64> {
    serde_json::from_slice::<AwaitDeletionRecord>(bytes)
        .ok()?
        .sequence
}

/// The outcome of choosing what to drop.
#[derive(Debug)]
pub(super) struct Selection {
    pub(super) expired: Vec<Expired>,
    records: usize,
    /// Length of the history the selection was made against.
    history_end: u64,
}

impl QueueStore {
    /// Prune removal records, logging and counting rather than failing: the
    /// removal or startup that triggered it has already succeeded.
    ///
    /// Safe to run without the queue lock, so that `del` need not wait for it.
    pub(crate) fn prune_removal_records(&self, keep: usize) {
        self.prune_removal_records_pausing(keep, || {});
    }

    /// As [`prune_removal_records`](Self::prune_removal_records), running
    /// `pause` between selection and unlinking so a test can act inside a pass.
    pub(super) fn prune_removal_records_pausing(&self, keep: usize, pause: impl FnOnce()) {
        match self.prune_pausing(keep, REMOVAL_RECORD_SLACK, pause) {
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
        self.publish_removal_record_count();
    }

    /// Set the record gauge from the directory, as every caller of a prune does
    /// last, whether or not it ran a pass. Records are created and unlinked
    /// under the record lock, so the last to publish is right.
    fn publish_removal_record_count(&self) {
        let _held = self.lock_records();
        match self.removal_record_ids() {
            Ok(ids) => metrics::record_removal_records(ids.len()),
            Err(error) => tracing::warn!(
                error_kind = error.category(),
                "Failed to count removal records"
            ),
        }
    }

    /// [`prune_pausing`](Self::prune_pausing) with no pause and a chosen slack.
    #[cfg(test)]
    pub(crate) fn prune_await_deletions(&self, keep: usize, slack: usize) -> Result<Option<usize>> {
        self.prune_pausing(keep, slack, || {})
    }

    /// Once more than `keep + slack` records exist, drop those the domain says
    /// have expired, and return how many; `None` if no pass was due.
    ///
    /// After a pass, even one that could drop nothing, the next waits for
    /// `slack` more records, so the history scan is not repeated on every
    /// removal.
    pub(crate) fn prune_pausing(
        &self,
        keep: usize,
        slack: usize,
        pause: impl FnOnce(),
    ) -> Result<Option<usize>> {
        // A pass already running will serve this caller too.
        let Ok(mut floor) = self.prune_floor.try_lock() else {
            return Ok(None);
        };
        let Some(selection) = self.select_expired(keep, keep.saturating_add(slack).max(*floor))?
        else {
            return Ok(None);
        };
        let records = selection.records;
        pause();
        let (remaining, finished) = self.remove_expired(selection)?;
        // A pass cut short leaves the floor, so the next one is not put off.
        if finished {
            *floor = remaining.saturating_add(slack);
        }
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
        if ids.len() <= threshold {
            return Ok(None);
        }
        // Measured before the scan, so that anything it may have missed shows.
        let history_end = self.history_end()?;
        let hiding = history::completed_ids(&self.history_path, &ids)?;
        let posting = self.lock_records().posting.clone();
        let mut candidates = Vec::with_capacity(ids.len());
        for id in &ids {
            // A read failure fails the pass rather than passing for a record
            // without a number.
            let Some(bytes) = self.record_file(id)? else {
                continue;
            };
            candidates.push(RemovalCandidate {
                sequence: sequence_of(&bytes),
                hides_earlier_post: hiding.contains(id),
                post_in_flight: posting.as_ref() == Some(id),
                record: Expired {
                    id: id.clone(),
                    bytes,
                },
            });
        }
        Ok(Some(Selection {
            expired: expired_records(candidates, keep),
            records: ids.len(),
            history_end,
        }))
    }

    /// Unlink the selected records, reporting how many remain and whether the
    /// pass got through them all.
    ///
    /// Each is decided again under the record lock. It is unlinked only if it
    /// is unchanged, so a removal recorded since the selection survives, and no
    /// post for it is under way. If history has grown, a success the selection
    /// did not see may be in it, so the pass stops; posts are far apart, and a
    /// later pass decides.
    pub(super) fn remove_expired(&self, selection: Selection) -> Result<(usize, bool)> {
        let mut remaining = selection.records;
        let mut finished = true;
        for expired in selection.expired {
            let held = self.lock_records();
            // A completion appends before it clears the mark, so one that is
            // no longer marked shows here.
            if self.history_end()? != selection.history_end {
                finished = false;
                break;
            }
            let now = RemovalCandidate {
                record: (),
                sequence: None,
                hides_earlier_post: false,
                post_in_flight: held.posting.as_ref() == Some(&expired.id),
            };
            let current = self.record_file(&expired.id)?;
            if now.may_go() && current.as_ref() == Some(&expired.bytes) {
                remove_if_present(&self.await_deletion_path(&expired.id)?)?;
                remaining -= 1;
            }
        }
        fs::File::open(&self.await_deletions_dir)?.sync_all()?;
        Ok((remaining, finished))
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

    /// The bytes of `id`'s record, or `None` if it has gone.
    pub(super) fn record_file(&self, id: &str) -> Result<Option<Vec<u8>>> {
        match fs::read(self.await_deletion_path(id)?) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}
