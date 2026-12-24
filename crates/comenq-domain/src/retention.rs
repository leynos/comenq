//! Which removal records have expired.

use std::time::SystemTime;

/// How old a removal record is. Later values are newer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RecordAge {
    /// A record with no sequence number, from an earlier release: older than
    /// every numbered one, and dated by times that may tie.
    Unnumbered {
        /// The removal second on record, or else the file's.
        seconds: u64,
        /// The record's file time.
        modified: SystemTime,
    },
    /// The record's place in the order of removals.
    Numbered(u64),
}

/// The records outside the newest `keep`.
///
/// Nothing orders records of equal age, so every record as old as the last one
/// with a place is kept too.
///
/// # Examples
///
/// ```
/// use comenq_domain::{RecordAge, expired_records};
///
/// let records = vec![("new", RecordAge::Numbered(2)), ("old", RecordAge::Numbered(1))];
/// assert_eq!(expired_records(records, 1), vec!["old"]);
/// ```
#[must_use]
pub fn expired_records<T>(mut records: Vec<(T, RecordAge)>, keep: usize) -> Vec<T> {
    records.sort_by_key(|(_, age)| std::cmp::Reverse(*age));
    let oldest_kept = keep
        .checked_sub(1)
        .and_then(|last| records.get(last))
        .map(|(_, age)| *age);
    records
        .into_iter()
        .skip(keep)
        .skip_while(|(_, age)| Some(*age) == oldest_kept)
        .map(|(record, _)| record)
        .collect()
}
