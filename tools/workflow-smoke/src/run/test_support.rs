//! Shared fixtures for the run unit tests.

use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};

use crate::github::{Job, WorkflowRun};

use super::PollBudget;

/// The fixed dispatch time the run tests inject.
pub(super) fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 6, 10, 30, 0)
        .single()
        .expect("the fixture timestamp is valid")
}

pub(super) fn run(status: &str, conclusion: Option<&str>, title: &str) -> WorkflowRun {
    run_with_id(7, status, conclusion, title)
}

pub(super) fn run_with_id(
    id: u64,
    status: &str,
    conclusion: Option<&str>,
    title: &str,
) -> WorkflowRun {
    WorkflowRun {
        id,
        status: Some(status.to_owned()),
        conclusion: conclusion.map(str::to_owned),
        display_title: Some(title.to_owned()),
        head_sha: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
        html_url: Some("https://example.test/runs/7".to_owned()),
    }
}

pub(super) fn queued_job() -> Job {
    Job {
        name: "delayed-comment".to_owned(),
        status: Some("queued".to_owned()),
        ..Job::default()
    }
}

pub(super) fn budget(queue: u64, run: u64) -> PollBudget {
    PollBudget {
        queue_timeout: Duration::from_secs(queue),
        run_timeout: Duration::from_secs(run),
        interval: Duration::from_secs(10),
    }
}
