//! Unit tests for the live-run opt-in gate and value validation.

#![expect(
    clippy::expect_used,
    reason = "test fixtures use expect to state their assumptions"
)]

use std::path::PathBuf;

use tempfile::TempDir;

use super::{Cli, Config, ConfigError, MAX_DELAY_MINUTES, ScenarioSelection};

fn cli(dir: &TempDir) -> Cli {
    Cli {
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
    }
}

#[test]
fn refuses_without_the_live_opt_in() {
    let dir = tempfile::tempdir().expect("tempdir");
    let error = Config::from_cli(cli(&dir), false, Some("token".to_owned()))
        .err()
        .expect("the live gate must refuse");
    assert!(matches!(error, ConfigError::NotOptedIn));
}

#[test]
fn requires_an_explicit_repository() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut raw = cli(&dir);
    raw.repo = None;
    let error = Config::from_cli(raw, true, Some("token".to_owned()))
        .err()
        .expect("a repository is mandatory");
    assert!(matches!(error, ConfigError::MissingRepo));
}

#[test]
fn requires_a_token() {
    let dir = tempfile::tempdir().expect("tempdir");
    let error = Config::from_cli(cli(&dir), true, None)
        .err()
        .expect("a token is mandatory");
    assert!(matches!(error, ConfigError::MissingToken));
}

#[test]
fn rejects_a_delay_above_the_workflow_cap() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut raw = cli(&dir);
    raw.delay_minutes = MAX_DELAY_MINUTES + 1;
    let error = Config::from_cli(raw, true, Some("token".to_owned()))
        .err()
        .expect("the delay must be bounded");
    assert!(matches!(error, ConfigError::DelayTooLong { .. }));
}

#[test]
fn requires_a_pull_request_for_the_delayed_scenario() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut raw = cli(&dir);
    raw.pr_number = None;
    raw.scenario = ScenarioSelection::DelayedComment;
    let error = Config::from_cli(raw, true, Some("token".to_owned()))
        .err()
        .expect("the delayed scenario needs a pull request");
    assert!(matches!(error, ConfigError::MissingPrNumber));
}

#[test]
fn rejects_comment_mode_without_the_delayed_scenario() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut raw = cli(&dir);
    raw.scenario = ScenarioSelection::ReleaseDryRun;
    raw.comment_mode = true;
    let error = Config::from_cli(raw, true, Some("token".to_owned()))
        .err()
        .expect("comment mode only belongs to the delayed scenario");
    assert!(matches!(error, ConfigError::CommentModeNotSelected));
}

#[test]
fn rejects_a_zero_pull_request() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut raw = cli(&dir);
    raw.pr_number = Some(0);
    let error = Config::from_cli(raw, true, Some("token".to_owned()))
        .err()
        .expect("pull request zero is not dispatchable");
    assert!(matches!(error, ConfigError::ZeroPrNumber));
}

#[test]
fn rejects_a_zero_poll_interval() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut raw = cli(&dir);
    raw.poll_interval_seconds = 0;
    let error = Config::from_cli(raw, true, Some("token".to_owned()))
        .err()
        .expect("polling must make progress");
    assert!(matches!(error, ConfigError::ZeroPollInterval));
}

#[test]
fn rejects_a_missing_workflow_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut raw = cli(&dir);
    raw.workflow_dir = dir.path().join("absent");
    let error = Config::from_cli(raw, true, Some("token".to_owned()))
        .err()
        .expect("the YAML source must exist");
    assert!(matches!(error, ConfigError::WorkflowDirMissing(_)));
}

#[test]
fn rejects_budgets_above_the_host_job_timeout() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut raw = cli(&dir);
    raw.queue_timeout_minutes = 100;
    raw.run_timeout_minutes = 100;
    let error = Config::from_cli(raw, true, Some("token".to_owned()))
        .err()
        .expect("the combined budget is too long");
    assert!(matches!(error, ConfigError::BudgetTooLong { .. }));
}

#[test]
fn a_single_scenario_may_use_more_of_the_budget() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut raw = cli(&dir);
    raw.scenario = ScenarioSelection::DelayedComment;
    raw.queue_timeout_minutes = 60;
    raw.run_timeout_minutes = 100;
    Config::from_cli(raw, true, Some("token".to_owned()))
        .expect("one scenario fits the host job timeout");
}

#[test]
fn accepts_a_valid_configuration() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = Config::from_cli(cli(&dir), true, Some("token".to_owned()))
        .expect("the configuration is valid");
    assert!(config.runs_delayed_comment());
    assert!(config.runs_release_dry_run());
    assert_eq!(config.repo.to_string(), "leynos/comenq");
    assert_eq!(config.queue_timeout.as_secs(), 15 * 60);
    assert_eq!(config.run_timeout.as_secs(), 60 * 60);
}

#[test]
fn scenario_selection_limits_the_run() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut raw = cli(&dir);
    raw.scenario = ScenarioSelection::ReleaseDryRun;
    let config =
        Config::from_cli(raw, true, Some("token".to_owned())).expect("the configuration is valid");
    assert!(!config.runs_delayed_comment());
    assert!(config.runs_release_dry_run());
}
