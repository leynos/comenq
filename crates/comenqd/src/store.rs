//! Persistent, reorderable comment queue.
//!
//! Pending comments use one JSON file beneath `<queue_path>/entries`, with an
//! ordering key for `bump`, `bust`, and `del`. `<queue_path>/last_post` and
//! `<queue_path>/last_attempt` preserve successful-post and failed-post timing
//! across daemon restarts. `<queue_path>/history.jsonl` records each posting
//! attempt for the `hist` operation; `await-deletions` records each removed request.
//!
//! The store holds no in-memory state; callers serialize mutations. It writes
//! temporary siblings and renames them so entries are never half-written.

use comenq_lib::CommentRequest;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Write as _};
use std::num::ParseIntError;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
/// Sub-directory of the queue path holding one JSON file per entry.
const ENTRIES_DIR: &str = "entries";
/// Maximum entries retained by the durable queue, independent of wire limits.
pub(crate) const MAX_QUEUE_ENTRIES: usize = 1024;
/// File recording the Unix time of the most recent successful post.
const LAST_POST_FILE: &str = "last_post";
/// File recording the Unix time of the most recent failed post attempt.
const LAST_ATTEMPT_FILE: &str = "last_attempt";
/// Append-only JSON Lines log of posting attempts.
const HISTORY_FILE: &str = "history.jsonl";
/// Recovery record for a GitHub post that succeeded before its queue cleanup.
const COMPLETION_FILE: &str = "completion";
/// A queued comment with its scheduling metadata.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredEntry {
    /// Deterministic eight-character identifier.
    pub id: String,
    /// Unique lifetime of this entry, so a reused identifier cannot redirect a wait.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub incarnation: String,
    /// Explicit queue position; lower posts first. May go negative after
    /// repeated bumps.
    pub order: i64,
    /// Flutter sampled when the entry was enqueued, in seconds.
    pub flutter_seconds: u64,
    /// Unix time the entry was enqueued, in seconds.
    pub enqueued_at: u64,
    /// Earliest Unix time the entry may post.
    ///
    /// A default `put` waits one cooldown plus flutter after enqueue, even
    /// while idle. Immediate puts and entries persisted before this field
    /// existed use zero.
    #[serde(default)]
    pub not_before: u64,
    /// Claim token while a worker is posting this entry.
    #[serde(default)]
    pub claim_token: Option<String>,
    /// Whether an earlier attempt may have created the comment. Every entry
    /// written now says; `None` means an earlier daemon wrote it last, so its
    /// attempts are unknown. Such daemons ignore the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unconfirmed: Option<bool>,
    /// The comment to post.
    pub request: CommentRequest,
}

/// Errors raised by queue store operations.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// Underlying filesystem failure.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// Entry serialization failed.
    #[error("entry serialization failed: {0}")]
    Serde(#[from] serde_json::Error),
    /// No entry carries the requested identifier.
    #[error("no queued comment has id '{0}'")]
    UnknownId(String),
    /// An identifier is not safe to use as a queue-entry filename.
    #[error("queue entry id '{0}' must be eight hexadecimal characters")]
    InvalidId(String),
    /// A GitHub repository component is unsafe to persist or render.
    #[error("GitHub repository {0} contains unsafe characters")]
    InvalidRepositoryComponent(&'static str),
    /// The persisted last-post marker cannot be parsed as a Unix timestamp.
    #[error("last-post marker is invalid: {0}")]
    LastPost(#[from] ParseIntError),
    /// The persisted last-attempt marker cannot be parsed as a Unix timestamp.
    #[error("last-attempt marker is invalid: {0}")]
    LastAttempt(ParseIntError),
    /// The blocking queue operation did not complete.
    #[error("queue operation task failed: {0}")]
    BlockingTask(#[from] tokio::task::JoinError),
    /// The queue has reached its configured pending-entry limit.
    #[error("queue would exceed the maximum of {0} pending entries")]
    QueueFull(usize),
    /// An entry exceeds the maximum serialized file size.
    #[error("queue entry is {size} bytes, exceeding the per-entry limit of {limit} bytes")]
    EntryTooLarge {
        /// Serialized entry size in bytes.
        size: u64,
        /// Maximum allowed serialized size in bytes.
        limit: u64,
    },
    /// Persisted queue bytes plus the requested write exceed the durable budget.
    #[error(
        "queue byte budget exceeded: {used} bytes used, {requested} more requested, {limit} allowed"
    )]
    QueueByteBudgetExceeded {
        /// Persisted queue size before the requested write, in bytes.
        used: u64,
        /// Size of the requested write, in bytes.
        requested: u64,
        /// Configured maximum queue size, in bytes.
        limit: u64,
    },
}

impl StoreError {
    /// Return a bounded classification that does not expose stored values.
    pub(crate) fn category(&self) -> &'static str {
        match self {
            Self::Io(error) => match error.kind() {
                io::ErrorKind::NotFound => "not_found",
                io::ErrorKind::PermissionDenied => "permission_denied",
                io::ErrorKind::InvalidData => "invalid_data",
                _ => "io_error",
            },
            Self::Serde(_) => "invalid_json",
            Self::UnknownId(_) => "unknown_identifier",
            Self::InvalidId(_) => "unsafe_identifier",
            Self::InvalidRepositoryComponent(_) => "invalid_repository_component",
            Self::LastPost(_) => "invalid_last_post",
            Self::LastAttempt(_) => "invalid_last_attempt",
            Self::BlockingTask(_) => "blocking_task",
            Self::QueueFull(_) => "queue_full",
            Self::EntryTooLarge { .. } => "entry_too_large",
            Self::QueueByteBudgetExceeded { .. } => "byte_budget_exceeded",
        }
    }

    /// Whether this error represents an unexpected persistence or task failure.
    pub(crate) fn is_unexpected(&self) -> bool {
        matches!(
            self,
            Self::Io(_)
                | Self::Serde(_)
                | Self::LastPost(_)
                | Self::LastAttempt(_)
                | Self::BlockingTask(_)
        )
    }
}

impl StoredEntry {
    /// Whether the comment may already exist: unknown counts as yes.
    pub(crate) fn may_have_posted(&self) -> bool {
        self.unconfirmed.unwrap_or(true)
    }
}

/// Result alias for store operations.
pub type Result<T> = std::result::Result<T, StoreError>;
/// Scheduling inputs for [`QueueStore::put`].
#[derive(Debug, Clone, Copy)]
pub struct PutOptions {
    /// Cooldown between posts, in seconds.
    pub cooldown: u64,
    /// Flutter sampled by the daemon when it accepts the put request.
    pub flutter_seconds: u64,
    /// Post as soon as the queue allows instead of waiting a full cooldown
    /// from enqueue.
    pub immediate: bool,
}

/// Filesystem-backed queue of pending comments.
#[derive(Debug, Clone)]
pub struct QueueStore {
    entries_dir: PathBuf,
    await_deletions_dir: PathBuf,
    last_post_path: PathBuf,
    last_attempt_path: PathBuf,
    completion_path: PathBuf,
    history_path: PathBuf,
    /// Removal-record count below which the next pruning pass is skipped,
    /// shared so that only one pass runs at a time.
    prune_floor: Arc<Mutex<usize>>,
    /// Held to replace or unlink a removal record, so pruning cannot unlink
    /// one recorded since it looked. Guards the last sequence number given.
    record_lock: Arc<Mutex<u64>>,
}

impl QueueStore {
    /// Open (creating if necessary) the store rooted at `queue_path`.
    pub fn open(queue_path: &Path) -> Result<Self> {
        let entries_dir = queue_path.join(ENTRIES_DIR);
        fs::create_dir_all(&entries_dir)?;
        let await_deletions_dir = queue_path.join(await_deletions::AWAIT_DELETIONS_DIR);
        fs::create_dir_all(&await_deletions_dir)?;
        let store = Self {
            entries_dir,
            await_deletions_dir,
            last_post_path: queue_path.join(LAST_POST_FILE),
            last_attempt_path: queue_path.join(LAST_ATTEMPT_FILE),
            completion_path: queue_path.join(COMPLETION_FILE),
            history_path: queue_path.join(HISTORY_FILE),
            prune_floor: Arc::default(),
            record_lock: Arc::default(),
        };
        store.reconcile_completion()?;
        store.validate_existing_limits()?;
        store.reclaim_claims()?;
        store.reconcile_await_deletions()?;
        store.resume_record_sequence()?;
        Ok(store)
    }

    /// Unix time of the most recent successful post, when any.
    pub fn last_post(&self) -> Result<Option<u64>> {
        match fs::read_to_string(&self.last_post_path) {
            Ok(text) => Ok(Some(text.trim().parse()?)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Unix time of the most recent failed post attempt, when any.
    pub fn last_attempt(&self) -> Result<Option<u64>> {
        match fs::read_to_string(&self.last_attempt_path) {
            Ok(text) => Ok(Some(text.trim().parse().map_err(StoreError::LastAttempt)?)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Append a posting attempt to the history log.
    pub(crate) fn append_history(&self, record: &HistoryRecord) -> Result<()> {
        history::append(&self.history_path, record)
    }

    /// Append a recovered completion unless it is already durable in history.
    fn append_completion_history(&self, record: &HistoryRecord, search_from: u64) -> Result<()> {
        history::append_once(&self.history_path, record, search_from)
    }

    /// Read one bounded posting-history page.
    pub(crate) fn history_page(
        &self,
        position: Option<history::HistoryPosition>,
        recent_limit: Option<usize>,
        page_size: usize,
    ) -> Result<history::HistoryPage> {
        history::read_page(&self.history_path, position, recent_limit, page_size)
    }

    /// Resolve a validated identifier to its persisted entry path.
    fn entry_path(&self, id: &str) -> Result<PathBuf> {
        if is_valid_id(id) {
            Ok(self.entries_dir.join(format!("{id}.json")))
        } else {
            Err(StoreError::InvalidId(id.to_owned()))
        }
    }

    /// Read one entry by identifier, preserving typed missing-entry errors.
    fn find(&self, id: &str) -> Result<StoredEntry> {
        let path = self.entry_path(id)?;
        let entry = match bounds::read_entry(&path) {
            Ok(entry) => entry,
            Err(StoreError::Io(e)) if e.kind() == io::ErrorKind::NotFound => {
                return Err(StoreError::UnknownId(id.to_owned()));
            }
            Err(e) => return Err(e),
        };
        if entry.id != id {
            return Err(StoreError::InvalidId(entry.id));
        }
        Ok(entry)
    }

    /// Replace a file through a temporary sibling so partial writes are unseen.
    fn write_atomic(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        let tmp = path.with_extension("tmp");
        let parent = path.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "entry path has no parent")
        })?;
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.flush()?;
        file.sync_all()?;
        let directory = fs::File::open(parent)?;
        directory.sync_all()?;
        fs::rename(&tmp, path)?;
        directory.sync_all()?;
        Ok(())
    }
}

/// Check whether an identifier is safe as a queue-entry filename.
fn is_valid_id(id: &str) -> bool {
    id.len() == 8 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

mod await_lookup;
pub(crate) use await_lookup::{AwaitCursor, AwaitState};
mod await_deletions;
pub(crate) use await_deletions::Removal;
mod bounds;
mod completion;
mod history;
mod removal_retention;
mod repository;
mod scheduling;
pub(crate) use scheduling::store_error_from_queue;

#[cfg(test)]
pub(crate) use history::HistoryRecordAt;
pub(crate) use history::{HistoryPage, HistoryPosition, HistoryRecord};

#[cfg(test)]
mod tests;
