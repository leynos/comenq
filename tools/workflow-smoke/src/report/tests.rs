//! Unit tests for report rendering and exit-status selection.

#![expect(
    clippy::expect_used,
    reason = "test fixtures use expect to state their assumptions"
)]

use std::fs;

use super::{ExitStatus, JobReport, ScenarioReport, append};

fn report() -> ScenarioReport {
    ScenarioReport {
        scenario: "delayed-comment".to_owned(),
        token: "smoke-token".to_owned(),
        run_id: 42,
        html_url: Some("https://example.test/runs/42".to_owned()),
        status: "completed".to_owned(),
        conclusion: "success".to_owned(),
        jobs: vec![JobReport {
            name: "delayed-comment".to_owned(),
            status: "completed".to_owned(),
            conclusion: "success".to_owned(),
            runner_name: "runner-1".to_owned(),
            runner_group: "Default".to_owned(),
            labels: vec!["ubuntu-latest".to_owned()],
        }],
        skipped_jobs: vec!["release / Publish GitHub release".to_owned()],
        failed_steps: Vec::new(),
        cleanup: vec!["cancelled run 42".to_owned()],
        notes: vec!["artefact 7: unexpected".to_owned()],
    }
}

#[test]
fn renders_every_section() {
    let markdown = report().to_markdown();
    assert!(markdown.contains("## workflow-smoke: delayed-comment"));
    assert!(markdown.contains("- Token: `smoke-token`"));
    assert!(markdown.contains("[42](https://example.test/runs/42)"));
    assert!(markdown.contains("| delayed-comment | completed | success |"));
    assert!(markdown.contains("### Skipped jobs"));
    assert!(markdown.contains("- release / Publish GitHub release"));
    assert!(markdown.contains("### Cleanup"));
    assert!(markdown.contains("### Notes"));
}

#[test]
fn omits_a_run_link_when_the_url_is_unknown() {
    let mut value = report();
    value.html_url = None;
    assert!(value.to_markdown().contains("- Run: 42"));
}

#[test]
fn exit_codes_match_the_documented_contract() {
    assert_eq!(ExitStatus::Pass.code(), 0);
    assert_eq!(ExitStatus::Failure.code(), 1);
    assert_eq!(ExitStatus::Config.code(), 2);
    assert_eq!(ExitStatus::RunnerUnavailable.code(), 3);
}

#[test]
fn merging_keeps_the_more_severe_status() {
    assert_eq!(
        ExitStatus::Pass.merge(ExitStatus::RunnerUnavailable),
        ExitStatus::RunnerUnavailable
    );
    assert_eq!(
        ExitStatus::RunnerUnavailable.merge(ExitStatus::Failure),
        ExitStatus::RunnerUnavailable
    );
    assert_eq!(
        ExitStatus::Failure.merge(ExitStatus::Pass),
        ExitStatus::Failure
    );
}

#[test]
fn append_creates_and_extends_the_summary_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("summary.md");
    append(&path, "first\n").expect("first append");
    append(&path, "second\n").expect("second append");
    let written = fs::read_to_string(&path).expect("read summary");
    assert_eq!(written, "first\nsecond\n");
}

#[test]
fn markdown_mentions_a_missing_conclusion_as_a_dash() {
    let mut value = report();
    value.conclusion = "-".to_owned();
    let markdown = value.to_markdown();
    assert!(markdown.contains("- Conclusion: -"));
}

#[test]
fn empty_lists_are_not_rendered() {
    let mut value = report();
    value.jobs.clear();
    value.skipped_jobs.clear();
    value.cleanup.clear();
    value.notes.clear();
    let markdown = value.to_markdown();
    assert!(!markdown.contains("### Jobs"));
    assert!(!markdown.contains("### Skipped jobs"));
    assert!(!markdown.contains("### Cleanup"));
    assert!(!markdown.contains("### Notes"));
}

#[test]
fn appending_to_an_absent_directory_reports_an_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("absent").join("summary.md");
    assert!(append(&path, "text").is_err());
}
