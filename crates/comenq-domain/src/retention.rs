//! Which removal records have expired.
//!
//! The daemon's store asks it on each pruning pass, so that which records may
//! go is decided in one place, apart from reading and unlinking them.

/// What retention needs to know about one removal record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemovalCandidate<T> {
    /// The caller's handle on the record.
    pub record: T,
    /// Its place in the order of removals; records from earlier releases, and
    /// ones that cannot be parsed, have none.
    pub sequence: Option<u64>,
    /// Whether a post of its identifier is on record, which the removal hides.
    pub hides_earlier_post: bool,
    /// Whether a post of its identifier is under way, for whichever request: a
    /// success may still arrive for the removal to hide.
    pub post_in_flight: bool,
}

impl<T> RemovalCandidate<T> {
    /// Whether the record could ever be dropped: no success for its identifier
    /// is on record, and none can still arrive.
    #[must_use]
    pub const fn may_go(&self) -> bool {
        !self.hides_earlier_post && !self.post_in_flight
    }
}

/// The records that may go: those outside the newest `keep`.
///
/// Two kinds are not eligible, and take none of the places. A record without a
/// number cannot be ordered. Dropping one that hides an earlier post, or may
/// yet have one to hide, would let that post's URL be reported for a reused
/// identifier; see [`RemovalCandidate::may_go`].
///
/// # Examples
///
/// ```
/// use comenq_domain::{RemovalCandidate, expired_records};
///
/// let numbered = |record, sequence| RemovalCandidate {
///     record,
///     sequence: Some(sequence),
///     hides_earlier_post: false,
///     post_in_flight: false,
/// };
/// let records = vec![numbered("new", 2), numbered("old", 1)];
/// assert_eq!(expired_records(records, 1), vec!["old"]);
/// ```
#[must_use]
pub fn expired_records<T>(candidates: Vec<RemovalCandidate<T>>, keep: usize) -> Vec<T> {
    let mut eligible: Vec<(u64, T)> = candidates
        .into_iter()
        .filter(RemovalCandidate::may_go)
        .filter_map(|candidate| Some((candidate.sequence?, candidate.record)))
        .collect();
    eligible.sort_by_key(|(sequence, _)| std::cmp::Reverse(*sequence));
    eligible
        .into_iter()
        .skip(keep)
        .map(|(_, record)| record)
        .collect()
}
