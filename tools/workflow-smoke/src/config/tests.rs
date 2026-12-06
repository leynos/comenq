//! Unit tests for the live-run opt-in gate and value validation.

#![expect(
    clippy::expect_used,
    reason = "test fixtures use expect to state their assumptions"
)]

use std::path::PathBuf;

use clap::Parser;
use proptest::prelude::*;
use rstest::{fixture, rstest};
use tempfile::TempDir;

use super::{
    Cli, Config, ConfigError, HOST_JOB_MARGIN_MINUTES, HOST_JOB_TIMEOUT_MINUTES, MAX_DELAY_MINUTES,
    ScenarioSelection, validate_scenario_budget,
};

/// The temporary checkout and the valid command line that points at it.
struct Setup {
    /// Keeps the temporary checkout alive for the test.
    dir: TempDir,
    /// A valid baseline that each case adjusts.
    cli: Cli,
}

#[fixture]
fn setup() -> Setup {
    let dir = tempfile::tempdir().expect("tempdir");
    let cli = Cli {
        repo: Some("leynos/comenq".to_owned()),
        scenario: ScenarioSelection::All,
        git_ref: "main".to_owned(),
        pr_number: Some(167),
        delay_minutes: 1,
        comment_mode: false,
        expected_label_prefix: None,
        queue_timeout_minutes: 15,
        run_timeout_minutes: 60,
        poll_interval_seconds: 10,
        workflow_dir: PathBuf::from(dir.path()),
    };
    Setup { dir, cli }
}

#[test]
fn comment_mode_accepts_an_explicit_boolean() {
    let cli = Cli::try_parse_from([
        "workflow-smoke",
        "--repo",
        "leynos/comenq",
        "--pr-number",
        "167",
        "--comment-mode",
        "true",
    ])
    .expect("the documented command line parses");
    assert!(cli.comment_mode);
}

#[rstest]
fn refuses_without_the_live_opt_in(setup: Setup) {
    let error = Config::from_cli(setup.cli, false, Some("token".to_owned()))
        .err()
        .expect("the live gate must refuse");
    assert!(matches!(error, ConfigError::NotOptedIn));
}

#[rstest]
fn requires_an_explicit_repository(mut setup: Setup) {
    setup.cli.repo = None;
    let error = Config::from_cli(setup.cli, true, Some("token".to_owned()))
        .err()
        .expect("a repository is mandatory");
    assert!(matches!(error, ConfigError::MissingRepo));
}

#[rstest]
fn requires_a_token(setup: Setup) {
    let error = Config::from_cli(setup.cli, true, None)
        .err()
        .expect("a token is mandatory");
    assert!(matches!(error, ConfigError::MissingToken));
}

#[rstest]
fn rejects_a_delay_above_the_workflow_cap(mut setup: Setup) {
    setup.cli.delay_minutes = MAX_DELAY_MINUTES + 1;
    let error = Config::from_cli(setup.cli, true, Some("token".to_owned()))
        .err()
        .expect("the delay must be bounded");
    assert!(matches!(error, ConfigError::DelayTooLong { .. }));
}

#[rstest]
fn requires_a_pull_request_for_the_delayed_scenario(mut setup: Setup) {
    setup.cli.pr_number = None;
    setup.cli.scenario = ScenarioSelection::DelayedComment;
    let error = Config::from_cli(setup.cli, true, Some("token".to_owned()))
        .err()
        .expect("the delayed scenario needs a pull request");
    assert!(matches!(error, ConfigError::MissingPrNumber));
}

#[rstest]
fn rejects_comment_mode_without_the_delayed_scenario(mut setup: Setup) {
    setup.cli.scenario = ScenarioSelection::ReleaseDryRun;
    setup.cli.comment_mode = true;
    let error = Config::from_cli(setup.cli, true, Some("token".to_owned()))
        .err()
        .expect("comment mode only belongs to the delayed scenario");
    assert!(matches!(error, ConfigError::CommentModeNotSelected));
}

#[rstest]
fn rejects_a_zero_pull_request(mut setup: Setup) {
    setup.cli.pr_number = Some(0);
    let error = Config::from_cli(setup.cli, true, Some("token".to_owned()))
        .err()
        .expect("pull request zero is not dispatchable");
    assert!(matches!(error, ConfigError::ZeroPrNumber));
}

#[rstest]
fn rejects_a_zero_poll_interval(mut setup: Setup) {
    setup.cli.poll_interval_seconds = 0;
    let error = Config::from_cli(setup.cli, true, Some("token".to_owned()))
        .err()
        .expect("polling must make progress");
    assert!(matches!(error, ConfigError::ZeroPollInterval));
}

#[rstest]
fn rejects_a_missing_workflow_directory(mut setup: Setup) {
    setup.cli.workflow_dir = setup.dir.path().join("absent");
    let error = Config::from_cli(setup.cli, true, Some("token".to_owned()))
        .err()
        .expect("the YAML source must exist");
    assert!(matches!(error, ConfigError::WorkflowDirMissing(_)));
}

#[rstest]
fn rejects_budgets_above_the_host_job_timeout(mut setup: Setup) {
    setup.cli.queue_timeout_minutes = 100;
    setup.cli.run_timeout_minutes = 100;
    let error = Config::from_cli(setup.cli, true, Some("token".to_owned()))
        .err()
        .expect("the combined budget is too long");
    assert!(matches!(error, ConfigError::BudgetTooLong { .. }));
}

#[rstest]
fn a_single_scenario_may_use_more_of_the_budget(mut setup: Setup) {
    setup.cli.scenario = ScenarioSelection::DelayedComment;
    setup.cli.queue_timeout_minutes = 60;
    setup.cli.run_timeout_minutes = 100;
    Config::from_cli(setup.cli, true, Some("token".to_owned()))
        .expect("one scenario fits the host job timeout");
}

#[rstest]
fn accepts_a_valid_configuration(setup: Setup) {
    let config = Config::from_cli(setup.cli, true, Some("token".to_owned()))
        .expect("the configuration is valid");
    assert!(config.runs_delayed_comment());
    assert!(config.runs_release_dry_run());
    assert_eq!(config.repo.to_string(), "leynos/comenq");
    assert_eq!(config.queue_timeout.as_secs(), 15 * 60);
    assert_eq!(config.run_timeout.as_secs(), 60 * 60);
}

#[rstest]
fn scenario_selection_limits_the_run(mut setup: Setup) {
    setup.cli.scenario = ScenarioSelection::ReleaseDryRun;
    let config = Config::from_cli(setup.cli, true, Some("token".to_owned()))
        .expect("the configuration is valid");
    assert!(!config.runs_delayed_comment());
    assert!(config.runs_release_dry_run());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn the_budget_check_matches_the_saturating_sum(
        scenarios in 1u64..=2,
        queue_minutes in 0u64..=200,
        run_minutes in 0u64..=200,
    ) {
        let total = scenarios
            .saturating_mul(queue_minutes.saturating_add(run_minutes))
            .saturating_add(HOST_JOB_MARGIN_MINUTES);
        let result = validate_scenario_budget(scenarios, queue_minutes, run_minutes);
        prop_assert_eq!(result.is_err(), total > HOST_JOB_TIMEOUT_MINUTES);
        match result {
            Err(ConfigError::BudgetTooLong {
                total_minutes,
                max_minutes,
            }) => {
                prop_assert_eq!(total_minutes, total);
                prop_assert_eq!(max_minutes, HOST_JOB_TIMEOUT_MINUTES);
            }
            other => prop_assert!(other.is_ok(), "unexpected result: {other:?}"),
        }
    }
}

#[rstest]
fn a_delay_that_cannot_fit_the_run_budget_is_refused(mut setup: Setup) {
    setup.cli.delay_minutes = 340;
    setup.cli.run_timeout_minutes = 60;

    let error = Config::from_cli(setup.cli, true, Some("token".to_owned()))
        .err()
        .expect("the wait cannot finish inside the run budget");

    match error {
        ConfigError::DelayExceedsRunTimeout {
            requested,
            max,
            run_timeout_minutes,
        } => {
            assert_eq!(requested, 340);
            assert_eq!(max, 50);
            assert_eq!(run_timeout_minutes, 60);
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn the_maximum_delay_keeps_setup_headroom() {
    assert_eq!(super::maximum_delay_minutes(60), 50);
    assert_eq!(super::maximum_delay_minutes(10), 0);
    assert_eq!(super::maximum_delay_minutes(1_000), 340);
}

#[rstest]
fn a_release_only_run_ignores_the_unused_delay(mut setup: Setup) {
    setup.cli.scenario = ScenarioSelection::ReleaseDryRun;
    setup.cli.delay_minutes = 340;
    setup.cli.run_timeout_minutes = 10;
    setup.cli.pr_number = None;

    let config = Config::from_cli(setup.cli, true, Some("token".to_owned()))
        .expect("the release scenario does not use the delay");

    assert!(config.runs_release_dry_run());
    assert!(!config.runs_delayed_comment());
}

#[test]
fn the_step_summary_path_ignores_empty_values() {
    assert_eq!(super::step_summary_from(None), None);
    assert_eq!(super::step_summary_from(Some("".into())), None);
    assert_eq!(
        super::step_summary_from(Some("/tmp/workflow-smoke-summary".into())),
        Some(PathBuf::from("/tmp/workflow-smoke-summary"))
    );
}

#[test]
fn an_empty_optional_number_is_absent() {
    assert_eq!(super::optional_number("VALUE", None).expect("absent"), None);
    assert_eq!(
        super::optional_number("VALUE", Some(String::new())).expect("empty"),
        None
    );
    assert_eq!(
        super::optional_number("VALUE", Some("12".to_owned())).expect("valid"),
        Some(12)
    );
}

#[test]
fn an_invalid_optional_number_is_rejected() {
    let error = match super::optional_number("COMENQ_SMOKE_PR_NUMBER", Some("abc".to_owned())) {
        Err(error) => error,
        Ok(_) => panic!("an invalid number is rejected"),
    };

    assert!(matches!(
        error,
        ConfigError::InvalidEnvironmentNumber { .. }
    ));
}

#[rstest]
fn a_run_budget_below_the_setup_margin_is_refused(mut setup: Setup) {
    setup.cli.delay_minutes = 0;
    setup.cli.run_timeout_minutes = 1;

    let error = Config::from_cli(setup.cli, true, Some("token".to_owned()))
        .err()
        .expect("the budget cannot cover setup");

    assert!(matches!(
        error,
        ConfigError::RunBudgetTooShort {
            run_timeout_minutes: 1
        }
    ));
}

#[rstest]
fn a_zero_delay_fits_a_ten_minute_budget(mut setup: Setup) {
    setup.cli.delay_minutes = 0;
    setup.cli.run_timeout_minutes = 10;

    Config::from_cli(setup.cli, true, Some("token".to_owned()))
        .expect("a zero delay needs no wait budget");
}
