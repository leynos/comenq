//! Unit tests for the shared GitHub model helpers and request encoders.

use super::Job;

#[test]
fn queued_jobs_without_a_runner_are_detectable() {
    assert!(Job::default().is_queued_without_runner());

    let in_progress = Job {
        status: Some("in_progress".to_owned()),
        ..Job::default()
    };
    assert!(!in_progress.is_queued_without_runner());

    let assigned = Job {
        status: Some("in_progress".to_owned()),
        runner_name: Some("runner-1".to_owned()),
        ..Job::default()
    };
    assert!(!assigned.is_queued_without_runner());

    let skipped = Job {
        conclusion: Some("skipped".to_owned()),
        ..Job::default()
    };
    assert!(skipped.is_skipped());

    let empty_name = Job {
        status: Some("queued".to_owned()),
        runner_name: Some(String::new()),
        ..Job::default()
    };
    assert!(empty_name.is_queued_without_runner());
}
