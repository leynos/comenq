//! Which removal records have expired.

/// The records outside the newest `keep`, each given with its sequence number:
/// its place in the order of removals.
///
/// Only numbered records are offered. The order of the others cannot be known,
/// so they neither expire nor take a place.
///
/// # Examples
///
/// ```
/// use comenq_domain::expired_records;
///
/// assert_eq!(expired_records(vec![("new", 2), ("old", 1)], 1), vec!["old"]);
/// ```
#[must_use]
pub fn expired_records<T>(mut records: Vec<(T, u64)>, keep: usize) -> Vec<T> {
    records.sort_by_key(|(_, sequence)| std::cmp::Reverse(*sequence));
    records
        .into_iter()
        .skip(keep)
        .map(|(record, _)| record)
        .collect()
}
