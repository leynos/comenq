//! Configuration failures.

use std::path::PathBuf;

use thiserror::Error;

/// A configuration error that prevents every scenario from running.
#[derive(Debug, Error)]
pub(crate) enum ConfigError {
    /// The live-run opt-in was not set.
    #[error("live dispatch is refused; set COMENQ_SMOKE_LIVE=1 to opt in")]
    NotOptedIn,
    /// No repository was named.
    #[error("the repository must be named explicitly with --repo owner/name")]
    MissingRepo,
    /// The repository slug did not parse.
    #[error("invalid repository: {0}")]
    InvalidRepo(#[from] comenq::RepoSlugParseError),
    /// No GitHub token was available.
    #[error(
        "set GH_TOKEN or GITHUB_TOKEN to a token with Actions read and write, \
         Contents read, and Pull requests read (write for comment mode)"
    )]
    MissingToken,
    /// The requested delay is above the workflow's cap.
    #[error("delay {requested} minutes exceeds the workflow maximum of {max}")]
    DelayTooLong {
        /// The requested delay.
        requested: u32,
        /// The largest accepted delay.
        max: u32,
    },
    /// The requested delay cannot finish inside the whole-run budget.
    #[error(
        "delay {requested} minutes cannot finish inside the {run_timeout_minutes}-minute \
         run budget; the maximum for this budget is {max} minutes, because ten \
         minutes are reserved for setup"
    )]
    DelayExceedsRunTimeout {
        /// The requested delay.
        requested: u32,
        /// The largest delay this budget can accept.
        max: u32,
        /// The configured whole-run budget.
        run_timeout_minutes: u64,
    },
    /// The poll interval is zero.
    #[error("the poll interval must be at least one second")]
    ZeroPollInterval,
    /// A timeout is zero.
    #[error("the queue and run timeouts must each be at least one minute")]
    ZeroTimeout,
    /// The run budget is smaller than the setup reserve.
    #[error(
        "the run timeout must be at least ten minutes to cover setup, but it is          {run_timeout_minutes}"
    )]
    RunBudgetTooShort {
        /// The configured run timeout.
        run_timeout_minutes: u64,
    },
    /// An environment value could not be parsed.
    #[error("{variable} must be a whole number, got {value:?}")]
    InvalidEnvironmentNumber {
        /// The variable name.
        variable: String,
        /// The rejected value.
        value: String,
    },
    /// The selected scenarios cannot fit inside the host job timeout.
    #[error(
        "the selected scenario budgets total {total_minutes} minutes, above the \
         {max_minutes}-minute host job timeout; lower --queue-timeout-minutes or \
         --run-timeout-minutes"
    )]
    BudgetTooLong {
        /// The calculated worst-case total.
        total_minutes: u64,
        /// The host job timeout.
        max_minutes: u64,
    },
    /// The workflow directory is absent.
    #[error("the workflow directory {0} does not exist")]
    WorkflowDirMissing(PathBuf),
    /// The delayed-comment scenario has no pull request.
    #[error("the delayed-comment scenario requires --pr-number")]
    MissingPrNumber,
    /// The pull request number is zero.
    #[error("the pull request number must be positive")]
    ZeroPrNumber,
    /// Comment mode was requested without the delayed-comment scenario.
    #[error("comment mode requires the delayed-comment scenario")]
    CommentModeNotSelected,
}
