//! Errors from dispatch correlation, polling, and cleanup.

use thiserror::Error;

use crate::github::GitHubError;

/// An error from dispatch correlation or polling.
#[derive(Debug, Error)]
pub(crate) enum RunError {
    /// A GitHub API call failed.
    #[error("GitHub API call failed: {0}")]
    Api(#[from] GitHubError),
    /// No run carried the token.
    #[error("dispatch outcome unknown: no run carried the correlation token")]
    NoCorrelatedRun,
    /// A dispatch failed and no run could be discovered afterwards.
    #[error(
        "dispatch outcome unknown: the dispatch call failed ({detail}) and no          run carried the correlation token"
    )]
    DispatchOutcomeUnknown {
        /// The underlying dispatch error.
        detail: String,
    },
    /// A returned identifier could not be verified and discovery found nothing.
    #[error(
        "dispatched run {run_id} could not be verified ({detail}); it was left          in place and not cancelled"
    )]
    UnverifiedReturned {
        /// The returned run identifier.
        run_id: u64,
        /// Why verification failed.
        detail: String,
    },
    /// An observation stalled past the deadline that applied to it.
    #[error("the run observation stalled past its deadline")]
    ObservationTimeout,
    /// The operator interrupted the harness before a run was owned.
    #[error(
        "the operator interrupted the harness before a run was owned; a          workflow dispatch may still have been accepted"
    )]
    Interrupted,
    /// Several runs carried the token; none is cancelled.
    #[error(
        "dispatch matched {count} runs carrying the correlation token \
         (run ids {run_ids:?}); none was cancelled"
    )]
    AmbiguousCorrelation {
        /// The number of matching runs.
        count: usize,
        /// The candidate run identifiers, for manual action.
        run_ids: Vec<u64>,
    },
    /// One run carried the token but the listing did not confirm it twice
    /// before the queue budget expired; it is not cancelled.
    #[error(
        "run {run_id} carried the correlation token, but the listing did not \
         confirm it before the queue budget expired; it was not cancelled"
    )]
    UnconfirmedCorrelation {
        /// The candidate run identifier.
        run_id: u64,
    },
}
