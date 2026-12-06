//! Read-only verification and injected-dependency tests.

#![expect(
    clippy::expect_used,
    reason = "test fixtures use expect to state their assumptions"
)]

use std::sync::{Arc, Mutex};

use crate::{
    github::{DispatchOutcome, MockGitHubApi},
    report::ExitStatus,
};

use super::run;
use super::test_support::{
    TOKEN, capture_token, completed_run, config, deps, empty_report, expect_completed_run, job,
    start, token_comment,
};
use super::verify::verify_completed_run;

#[tokio::test]
async fn verification_reads_the_comment_without_deleting_it() {
    let mut api = MockGitHubApi::new();
    api.expect_list_issue_comments()
        .returning(|_, _| Ok(vec![token_comment(5, TOKEN)]));
    let check = super::CommentCheck {
        api: &api,
        pr_number: 167,
        token: TOKEN,
        dispatched_at: start(),
        dry_run: false,
    };
    let observation = crate::run::Observation {
        run: completed_run(TOKEN, "success"),
        jobs: vec![job("success", 1)],
    };
    let mut report = empty_report();
    let config = config(1, true);
    let deps = deps(&api);
    let harness = super::Harness {
        config: &config,
        deps: &deps,
    };

    let comment = verify_completed_run(&harness, &check, &observation, &mut report)
        .await
        .expect("verification finds the comment");

    assert_eq!(comment, Some(5));
    assert!(report.cleanup.is_empty(), "verification must not delete");
}

#[tokio::test]
async fn the_injected_token_reaches_the_dispatch_and_the_report() {
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow()
        .withf(|_, _, inputs| {
            inputs
                .get("correlation_id")
                .and_then(serde_json::Value::as_str)
                == Some(TOKEN)
        })
        .returning(|_, _, _| {
            Ok(DispatchOutcome::Run {
                id: 7,
                html_url: Some("https://example.test/runs/7".to_owned()),
            })
        });
    api.expect_get_run()
        .returning(|_| Ok(completed_run(TOKEN, "success")));
    api.expect_list_jobs()
        .returning(|_| Ok(vec![job("skipped", 1)]));
    api.expect_list_issue_comments()
        .returning(|_, _| Ok(Vec::new()));

    let outcome = run(&config(1, false), &deps(&api)).await;

    assert_eq!(outcome.status, ExitStatus::Pass);
    assert_eq!(outcome.report.token, TOKEN);
}

#[tokio::test]
async fn a_run_on_another_revision_fails_runner_verification() {
    let store = Arc::new(Mutex::new(String::new()));
    let mut api = MockGitHubApi::new();
    capture_token(&mut api, Arc::clone(&store));
    expect_completed_run(&mut api, Arc::clone(&store), "success");
    api.expect_list_jobs()
        .returning(|_| Ok(vec![job("skipped", 1)]));
    api.expect_list_issue_comments()
        .returning(|_, _| Ok(Vec::new()));
    let mut deps = deps(&api);
    deps.local_revision = Some("ffffffffffffffffffffffffffffffffffffffff".to_owned());

    let outcome = run(&config(1, false), &deps).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("local checkout is"))
    );
}
