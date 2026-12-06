//! Command-line configuration and the live-run opt-in gate.
//!
//! Every value has a flag with an environment fallback. The repository must
//! still be named explicitly, either with `--repo` or with
//! `COMENQ_SMOKE_REPO`, so an unrelated variable cannot silently select a
//! repository. The binary refuses to run unless `COMENQ_SMOKE_LIVE=1` is also
//! set.

use std::{env, path::PathBuf, time::Duration};

use clap::{Parser, ValueEnum};
use comenq::RepoSlug;
use thiserror::Error;

/// The largest delay the delayed-comment workflow accepts.
pub(crate) const MAX_DELAY_MINUTES: u32 = 340;
/// The job timeout of `.github/workflows/workflow-smoke.yml`.
pub(crate) const HOST_JOB_TIMEOUT_MINUTES: u64 = 180;
/// Headroom left for dispatch, correlation, and reporting inside that job.
const HOST_JOB_MARGIN_MINUTES: u64 = 20;
/// Time reserved inside a run budget for setup and the comment step.
const SETUP_MARGIN_MINUTES: u64 = 10;

/// The scenario sets a run may select.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum ScenarioSelection {
    /// Run every scenario.
    All,
    /// Dispatch the delayed-comment workflow.
    DelayedComment,
    /// Dispatch the release dry-run workflow.
    ReleaseDryRun,
}

impl ScenarioSelection {
    /// Report whether this set includes the delayed-comment scenario.
    fn runs_delayed_comment(self) -> bool {
        matches!(self, Self::All | Self::DelayedComment)
    }
}

/// The raw command-line arguments.
#[derive(Debug, Parser)]
#[command(
    name = "workflow-smoke",
    about = "Dispatch and verify the repository-owned GitHub Actions workflows"
)]
struct Cli {
    /// The repository to dispatch against, in `owner/name` form.
    #[arg(long, value_name = "OWNER/NAME", env = "COMENQ_SMOKE_REPO")]
    repo: Option<String>,

    /// The scenario set to run.
    #[arg(
        long,
        value_enum,
        env = "COMENQ_SMOKE_SCENARIO",
        default_value_t = ScenarioSelection::All
    )]
    scenario: ScenarioSelection,

    /// The branch or tag to dispatch from.
    #[arg(long = "ref", env = "COMENQ_SMOKE_REF", default_value = "main")]
    git_ref: String,

    /// The pull request the delayed-comment scenario uses.
    #[arg(long, env = "COMENQ_SMOKE_PR_NUMBER")]
    pr_number: Option<u64>,

    /// The wait the delayed-comment scenario requests, in minutes.
    #[arg(long, env = "COMENQ_SMOKE_DELAY_MINUTES", default_value_t = 1)]
    delay_minutes: u32,

    /// Post a real comment instead of the default dry run.
    #[arg(
        long,
        env = "COMENQ_SMOKE_COMMENT_MODE",
        default_value_t = false,
        action = clap::ArgAction::Set,
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    comment_mode: bool,

    /// Require every runner label to carry this prefix.
    #[arg(long, env = "COMENQ_SMOKE_EXPECTED_LABEL_PREFIX")]
    expected_label_prefix: Option<String>,

    /// How long a run may stay queued before the harness reports a runner fault.
    #[arg(long, env = "COMENQ_SMOKE_QUEUE_TIMEOUT_MINUTES", default_value_t = 15)]
    queue_timeout_minutes: u64,

    /// How long a dispatched run may take in total.
    #[arg(long, env = "COMENQ_SMOKE_RUN_TIMEOUT_MINUTES", default_value_t = 60)]
    run_timeout_minutes: u64,

    /// How often to poll the run and its jobs.
    #[arg(long, env = "COMENQ_SMOKE_POLL_INTERVAL_SECONDS", default_value_t = 10)]
    poll_interval_seconds: u64,

    /// The checkout directory holding the workflow YAML.
    #[arg(
        long,
        env = "COMENQ_SMOKE_WORKFLOW_DIR",
        default_value = ".github/workflows"
    )]
    workflow_dir: PathBuf,
}

/// A validated configuration for one harness run.
///
/// The structure deliberately does not derive `Debug`: it holds the access
/// token, and a stray debug print must not be able to reveal it.
pub(crate) struct Config {
    /// The repository the workflows belong to.
    pub(crate) repo: RepoSlug,
    /// The token used for every GitHub API call.
    pub(crate) token: String,
    /// The scenario set to run.
    pub(crate) selection: ScenarioSelection,
    /// The branch or tag to dispatch from.
    pub(crate) git_ref: String,
    /// The pull request the delayed-comment scenario uses.
    pub(crate) pr_number: Option<u64>,
    /// The wait the delayed-comment scenario requests.
    pub(crate) delay_minutes: u32,
    /// Whether the delayed-comment scenario posts a real comment.
    pub(crate) comment_mode: bool,
    /// The prefix every runner label must carry, when set.
    pub(crate) expected_label_prefix: Option<String>,
    /// How long a run may stay queued.
    pub(crate) queue_timeout: Duration,
    /// How long a dispatched run may take in total.
    pub(crate) run_timeout: Duration,
    /// How often to poll a run.
    pub(crate) poll_interval: Duration,
    /// The checkout directory holding the workflow YAML.
    pub(crate) workflow_dir: PathBuf,
    /// The step-summary file GitHub set for this run, when any.
    pub(crate) step_summary: Option<PathBuf>,
}

impl Config {
    /// Read the arguments and the process environment.
    ///
    /// # Errors
    ///
    /// Returns a [`ConfigError`] when the live-run opt-in is absent, the
    /// repository or token is missing, or a value is outside its accepted
    /// range.
    pub(crate) fn load() -> Result<Self, ConfigError> {
        let cli = Cli::parse();
        let live = env::var("COMENQ_SMOKE_LIVE").ok().as_deref() == Some("1");
        let token = env::var("GH_TOKEN")
            .ok()
            .filter(|value| !value.is_empty())
            .or_else(|| {
                env::var("GITHUB_TOKEN")
                    .ok()
                    .filter(|value| !value.is_empty())
            });
        let mut config = Self::from_cli(cli, live, token)?;
        config.step_summary = step_summary_from(env::var_os("GITHUB_STEP_SUMMARY"));
        Ok(config)
    }

    /// Validate already-collected values.
    ///
    /// # Errors
    ///
    /// Returns a [`ConfigError`] when the live-run opt-in is absent, the
    /// repository or token is missing, or a value is outside its accepted
    /// range.
    fn from_cli(cli: Cli, live: bool, token: Option<String>) -> Result<Self, ConfigError> {
        if !live {
            return Err(ConfigError::NotOptedIn);
        }
        let repo = cli
            .repo
            .as_deref()
            .ok_or(ConfigError::MissingRepo)?
            .parse()?;
        let token = token.ok_or(ConfigError::MissingToken)?;
        Self::validate_ranges(&cli)?;
        Self::validate_scenario(&cli)?;
        Ok(Self {
            repo,
            token,
            selection: cli.scenario,
            git_ref: cli.git_ref,
            pr_number: cli.pr_number,
            delay_minutes: cli.delay_minutes,
            comment_mode: cli.comment_mode,
            expected_label_prefix: cli.expected_label_prefix,
            queue_timeout: Duration::from_secs(cli.queue_timeout_minutes * 60),
            run_timeout: Duration::from_secs(cli.run_timeout_minutes * 60),
            poll_interval: Duration::from_secs(cli.poll_interval_seconds),
            workflow_dir: cli.workflow_dir,
            step_summary: None,
        })
    }

    fn validate_ranges(cli: &Cli) -> Result<(), ConfigError> {
        if cli.delay_minutes > MAX_DELAY_MINUTES {
            return Err(ConfigError::DelayTooLong {
                requested: cli.delay_minutes,
                max: MAX_DELAY_MINUTES,
            });
        }
        if cli.poll_interval_seconds == 0 {
            return Err(ConfigError::ZeroPollInterval);
        }
        if cli.queue_timeout_minutes == 0 || cli.run_timeout_minutes == 0 {
            return Err(ConfigError::ZeroTimeout);
        }
        if cli.scenario.runs_delayed_comment() {
            validate_delay_budget(cli)?;
        }
        validate_budget(cli)?;
        if !cli.workflow_dir.is_dir() {
            return Err(ConfigError::WorkflowDirMissing(cli.workflow_dir.clone()));
        }
        Ok(())
    }

    fn validate_scenario(cli: &Cli) -> Result<(), ConfigError> {
        let delayed = matches!(
            cli.scenario,
            ScenarioSelection::All | ScenarioSelection::DelayedComment
        );
        if delayed && cli.pr_number.is_none() {
            return Err(ConfigError::MissingPrNumber);
        }
        if cli.comment_mode && !delayed {
            return Err(ConfigError::CommentModeNotSelected);
        }
        if cli.pr_number == Some(0) {
            return Err(ConfigError::ZeroPrNumber);
        }
        Ok(())
    }

    /// Report whether the delayed-comment scenario is selected.
    pub(crate) fn runs_delayed_comment(&self) -> bool {
        matches!(
            self.selection,
            ScenarioSelection::All | ScenarioSelection::DelayedComment
        )
    }

    /// Report whether the release dry-run scenario is selected.
    pub(crate) fn runs_release_dry_run(&self) -> bool {
        matches!(
            self.selection,
            ScenarioSelection::All | ScenarioSelection::ReleaseDryRun
        )
    }
}

/// Refuse a requested wait that cannot finish inside the whole-run budget.
///
/// The wait plus a fixed setup margin must fit in the run timeout; otherwise
/// the harness would report a run timeout for a configuration it accepted.
fn validate_delay_budget(cli: &Cli) -> Result<(), ConfigError> {
    let max_delay = maximum_delay_minutes(cli.run_timeout_minutes);
    if cli.delay_minutes > max_delay {
        return Err(ConfigError::DelayExceedsRunTimeout {
            requested: cli.delay_minutes,
            max: max_delay,
            run_timeout_minutes: cli.run_timeout_minutes,
        });
    }
    Ok(())
}

/// Interpret `GITHUB_STEP_SUMMARY` without touching the process environment.
pub(crate) fn step_summary_from(value: Option<std::ffi::OsString>) -> Option<PathBuf> {
    value
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

/// The largest wait that fits inside `run_timeout_minutes` with headroom for
/// dispatch, setup, and the comment step.
pub(crate) fn maximum_delay_minutes(run_timeout_minutes: u64) -> u32 {
    let usable = run_timeout_minutes.saturating_sub(SETUP_MARGIN_MINUTES);
    u32::try_from(usable.min(u64::from(MAX_DELAY_MINUTES))).unwrap_or(MAX_DELAY_MINUTES)
}

fn validate_budget(cli: &Cli) -> Result<(), ConfigError> {
    let scenarios: u64 = match cli.scenario {
        ScenarioSelection::All => 2,
        ScenarioSelection::DelayedComment | ScenarioSelection::ReleaseDryRun => 1,
    };
    validate_scenario_budget(
        scenarios,
        cli.queue_timeout_minutes,
        cli.run_timeout_minutes,
    )
}

/// Refuse a per-scenario timeout pair whose sequential worst case, plus the
/// reporting margin, would outlive the host job.
fn validate_scenario_budget(
    scenarios: u64,
    queue_minutes: u64,
    run_minutes: u64,
) -> Result<(), ConfigError> {
    let per_scenario = queue_minutes.saturating_add(run_minutes);
    let total = scenarios
        .saturating_mul(per_scenario)
        .saturating_add(HOST_JOB_MARGIN_MINUTES);
    if total > HOST_JOB_TIMEOUT_MINUTES {
        return Err(ConfigError::BudgetTooLong {
            total_minutes: total,
            max_minutes: HOST_JOB_TIMEOUT_MINUTES,
        });
    }
    Ok(())
}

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

#[cfg(test)]
mod tests;
