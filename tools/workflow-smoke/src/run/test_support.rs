//! Shared fixtures for the run unit tests.

use std::time::Duration;

use crate::github::{Job, WorkflowRun};

use super::PollBudget;

pub(super) fn run(status: &str, conclusion: Option<&str>, title: &str) -> WorkflowRun {
    WorkflowRun {
        id: 7,
        status: Some(status.to_owned()),
        conclusion: conclusion.map(str::to_owned),
        display_title: Some(title.to_owned()),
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
