//! Read-only verification and injected-dependency tests.

#![expect(
    clippy::expect_used,
    reason = "test fixtures use expect to state their assumptions"
)]

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use mockall::predicate::eq;

use crate::{
    github::{DispatchOutcome, Job, MockGitHubApi},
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
        settle: std::time::Duration::ZERO,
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

#[tokio::test]
async fn a_comment_appearing_after_the_first_absence_read_fails() {
    let store = Arc::new(Mutex::new(String::new()));
    let calls = Arc::new(AtomicUsize::new(0));
    let mut api = MockGitHubApi::new();
    capture_token(&mut api, Arc::clone(&store));
    expect_completed_run(&mut api, Arc::clone(&store), "success");
    api.expect_list_jobs()
        .returning(|_| Ok(vec![job("skipped", 1)]));
    let comments_store = Arc::clone(&store);
    let comments_calls = Arc::clone(&calls);
    api.expect_list_issue_comments().returning(move |_, _| {
        if comments_calls.fetch_add(1, Ordering::SeqCst) == 1 {
            let token = comments_store.lock().expect("token store lock").clone();
            Ok(vec![token_comment(9, &token)])
        } else {
            Ok(Vec::new())
        }
    });

    let outcome = run(&config(1, false), &deps(&api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("left a token-bearing comment"))
    );
}

#[tokio::test(start_paused = true)]
async fn a_dry_run_that_posts_during_a_cancelled_run_fails() {
    let store = Arc::new(Mutex::new(String::new()));
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut api = MockGitHubApi::new();
    capture_token(&mut api, Arc::clone(&store));
    let flag = Arc::clone(&cancelled);
    api.expect_cancel_run().with(eq(7)).returning(move |_| {
        flag.store(true, Ordering::SeqCst);
        Ok(())
    });
    let flag = Arc::clone(&cancelled);
    let get_store = Arc::clone(&store);
    api.expect_get_run().returning(move |_| {
        let token = get_store.lock().expect("token store lock").clone();
        if flag.load(Ordering::SeqCst) {
            Ok(completed_run(&token, "cancelled"))
        } else {
            let mut run = completed_run(&token, "success");
            run.status = Some("queued".to_owned());
            run.conclusion = None;
            Ok(run)
        }
    });
    api.expect_list_jobs().returning(|_| {
        Ok(vec![Job {
            name: "delayed-comment".to_owned(),
            status: Some("queued".to_owned()),
            ..Job::default()
        }])
    });
    let comments_store = Arc::clone(&store);
    api.expect_list_issue_comments().returning(move |_, _| {
        let token = comments_store.lock().expect("token store lock").clone();
        Ok(vec![token_comment(5, &token)])
    });

    let outcome = run(&config(1, false), &deps(&api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("comment absence check failed"))
    );
}

#[test]
fn an_interrupted_dispatch_marks_the_scenario_interrupted() {
    let context = crate::scenarios::support::ScenarioContext {
        scenario: "delayed-comment",
        token: "token",
    };

    let outcome =
        crate::scenarios::support::dispatch_failure(&context, &crate::run::RunError::Interrupted);

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(outcome.interrupted);
}

#[test]
fn a_missing_correlated_run_reports_an_unknown_outcome() {
    let context = crate::scenarios::support::ScenarioContext {
        scenario: "delayed-comment",
        token: "token",
    };

    let outcome = crate::scenarios::support::dispatch_failure(
        &context,
        &crate::run::RunError::NoCorrelatedRun,
    );

    assert_eq!(outcome.report.status, "dispatch outcome unknown");
    assert!(!outcome.interrupted);
}

fn cleanup_check<'a>(api: &'a MockGitHubApi) -> super::CommentCheck<'a> {
    super::CommentCheck {
        api,
        pr_number: 167,
        token: TOKEN,
        dispatched_at: start(),
        dry_run: false,
        settle: std::time::Duration::ZERO,
    }
}

#[tokio::test]
async fn cleanup_rechecks_an_empty_listing() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let mut api = MockGitHubApi::new();
    api.expect_list_issue_comments().returning(move |_, _| {
        if counter.fetch_add(1, Ordering::SeqCst) == 1 {
            Ok(vec![token_comment(5, TOKEN)])
        } else {
            Ok(Vec::new())
        }
    });
    api.expect_delete_issue_comment()
        .with(eq(5))
        .times(1)
        .returning(|_| Ok(()));
    let check = cleanup_check(&api);
    let mut report = empty_report();

    super::verify::cleanup_token_comment(&check, &mut report)
        .await
        .expect("a late comment is removed");

    assert_eq!(report.cleanup, vec!["deleted comment 5".to_owned()]);
}

#[tokio::test]
async fn cleanup_reports_comments_it_cannot_safely_delete() {
    let mut api = MockGitHubApi::new();
    api.expect_list_issue_comments()
        .returning(|_, _| Ok(vec![token_comment(5, TOKEN), token_comment(6, TOKEN)]));
    api.expect_delete_issue_comment().times(0);
    let check = cleanup_check(&api);
    let mut report = empty_report();

    let error = super::verify::cleanup_token_comment(&check, &mut report)
        .await
        .expect_err("ambiguous comments are left in place");

    assert!(error.contains("found 2"), "{error}");
}

#[tokio::test]
async fn cleanup_reports_a_comment_from_another_author() {
    let mut api = MockGitHubApi::new();
    api.expect_list_issue_comments().returning(|_, _| {
        Ok(vec![crate::github::IssueComment {
            id: 5,
            user: crate::github::CommentUser {
                login: "someone".to_owned(),
            },
            body: format!("workflow-smoke validation token: {TOKEN}"),
        }])
    });
    api.expect_delete_issue_comment().times(0);
    let check = cleanup_check(&api);
    let mut report = empty_report();

    let error = super::verify::cleanup_token_comment(&check, &mut report)
        .await
        .expect_err("another author's comment is left in place");

    assert!(error.contains("posted by someone"), "{error}");
}
