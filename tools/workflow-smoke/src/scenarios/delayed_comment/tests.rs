//! Basic delayed-comment scenario tests.

#![expect(
    clippy::expect_used,
    reason = "test fixtures use expect to state their assumptions"
)]

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use mockall::predicate::eq;
use rstest::rstest;

use crate::{
    github::{GitHubError, IssueComment, Job, MockGitHubApi, PullRequest},
    report::ExitStatus,
};

use super::run;
use super::test_support::{
    capture_token, completed_run, config, deps, expect_completed_run, job, token_comment,
};

#[tokio::test]
async fn a_dry_run_passes_with_a_skipped_comment_step() {
    let store = Arc::new(Mutex::new(String::new()));
    let mut api = MockGitHubApi::new();
    capture_token(&mut api, Arc::clone(&store));
    expect_completed_run(&mut api, Arc::clone(&store), "success");
    api.expect_list_jobs()
        .returning(|_| Ok(vec![job("skipped", 1)]));
    api.expect_list_issue_comments()
        .returning(|_, _| Ok(Vec::new()));

    let outcome = run(&config(1, false), &deps(&api)).await;

    assert_eq!(outcome.status, ExitStatus::Pass);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("comment step was skipped"))
    );
}

#[rstest]
#[case::shorter(0)]
#[case::longer(2)]
#[tokio::test]
async fn a_wait_outside_the_tolerance_fails(#[case] wait_minutes: i64) {
    let store = Arc::new(Mutex::new(String::new()));
    let mut api = MockGitHubApi::new();
    capture_token(&mut api, Arc::clone(&store));
    expect_completed_run(&mut api, Arc::clone(&store), "success");
    api.expect_list_jobs()
        .returning(move |_| Ok(vec![job("skipped", wait_minutes)]));
    api.expect_list_issue_comments()
        .returning(|_, _| Ok(Vec::new()));

    let outcome = run(&config(1, false), &deps(&api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("outside the accepted range"))
    );
}

#[tokio::test]
async fn a_dry_run_that_leaves_a_token_comment_fails() {
    let store = Arc::new(Mutex::new(String::new()));
    let mut api = MockGitHubApi::new();
    capture_token(&mut api, Arc::clone(&store));
    expect_completed_run(&mut api, Arc::clone(&store), "success");
    api.expect_list_jobs()
        .returning(|_| Ok(vec![job("skipped", 1)]));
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
            .any(|note| note.contains("left a token-bearing comment"))
    );
}

#[tokio::test]
async fn a_failed_run_fails_without_cancelling_a_completed_run() {
    let store = Arc::new(Mutex::new(String::new()));
    let mut api = MockGitHubApi::new();
    capture_token(&mut api, Arc::clone(&store));
    expect_completed_run(&mut api, Arc::clone(&store), "failure");
    api.expect_list_jobs()
        .returning(|_| Ok(vec![job("skipped", 1)]));
    api.expect_list_issue_comments()
        .returning(|_, _| Ok(Vec::new()));

    let outcome = run(&config(1, false), &deps(&api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("concluded failure"))
    );
}

#[tokio::test]
async fn a_dry_run_checks_for_a_comment_even_when_the_run_failed() {
    let store = Arc::new(Mutex::new(String::new()));
    let mut api = MockGitHubApi::new();
    capture_token(&mut api, Arc::clone(&store));
    expect_completed_run(&mut api, Arc::clone(&store), "failure");
    api.expect_list_jobs()
        .returning(|_| Ok(vec![job("skipped", 1)]));
    let comments_store = Arc::clone(&store);
    api.expect_list_issue_comments().returning(move |_, _| {
        let token = comments_store.lock().expect("token store lock").clone();
        Ok(vec![token_comment(9, &token)])
    });

    let outcome = run(&config(1, false), &deps(&api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("concluded failure"))
    );
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("left a token-bearing comment")),
        "the failed run's comment must still be reported"
    );
}

#[tokio::test(start_paused = true)]
async fn a_queue_timeout_reports_an_unavailable_runner() {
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
    api.expect_list_issue_comments()
        .returning(|_, _| Ok(Vec::new()));

    let outcome = run(&config(1, false), &deps(&api)).await;

    assert_eq!(outcome.status, ExitStatus::RunnerUnavailable);
    assert_eq!(outcome.report.cleanup, vec!["cancelled".to_owned()]);
}

#[tokio::test]
async fn comment_mode_refuses_a_closed_pull_request() {
    let mut api = MockGitHubApi::new();
    api.expect_get_pull_request().with(eq(167)).returning(|_| {
        Ok(PullRequest {
            number: 167,
            state: "closed".to_owned(),
            labels: vec!["workflow-smoke".to_owned()],
        })
    });

    let outcome = run(&config(1, true), &deps(&api)).await;

    assert_eq!(outcome.status, ExitStatus::Config);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("is closed"))
    );
}

#[tokio::test]
async fn comment_mode_refuses_an_unlabelled_pull_request() {
    let mut api = MockGitHubApi::new();
    api.expect_get_pull_request().with(eq(167)).returning(|_| {
        Ok(PullRequest {
            number: 167,
            state: "open".to_owned(),
            labels: Vec::new(),
        })
    });

    let outcome = run(&config(1, true), &deps(&api)).await;

    assert_eq!(outcome.status, ExitStatus::Config);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("lacks the workflow-smoke label"))
    );
}

#[tokio::test]
async fn comment_mode_reports_an_api_failure_as_a_failure() {
    let mut api = MockGitHubApi::new();
    api.expect_get_pull_request().returning(|_| {
        Err(GitHubError::Http {
            method: "GET",
            path: "/pulls/167".to_owned(),
            status: 500,
            body: "boom".to_owned(),
        })
    });

    let outcome = run(&config(1, true), &deps(&api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("HTTP 500"))
    );
}

#[tokio::test]
async fn comment_mode_deletes_only_the_token_comment() {
    let store = Arc::new(Mutex::new(String::new()));
    let deleted = Arc::new(AtomicBool::new(false));
    let mut api = MockGitHubApi::new();
    api.expect_get_pull_request().returning(|_| {
        Ok(PullRequest {
            number: 167,
            state: "open".to_owned(),
            labels: vec!["workflow-smoke".to_owned()],
        })
    });
    capture_token(&mut api, Arc::clone(&store));
    expect_completed_run(&mut api, Arc::clone(&store), "success");
    api.expect_list_jobs()
        .returning(|_| Ok(vec![job("success", 1)]));
    let comments_store = Arc::clone(&store);
    let comments_deleted = Arc::clone(&deleted);
    api.expect_list_issue_comments().returning(move |_, _| {
        if comments_deleted.load(Ordering::SeqCst) {
            return Ok(Vec::new());
        }
        let token = comments_store.lock().expect("token store lock").clone();
        Ok(vec![
            token_comment(5, &token),
            IssueComment {
                id: 6,
                user: crate::github::CommentUser {
                    login: "someone".to_owned(),
                },
                body: "unrelated".to_owned(),
            },
        ])
    });
    let delete_flag = Arc::clone(&deleted);
    api.expect_delete_issue_comment()
        .with(eq(5))
        .returning(move |_| {
            delete_flag.store(true, Ordering::SeqCst);
            Ok(())
        });

    let outcome = run(&config(1, true), &deps(&api)).await;

    assert_eq!(outcome.status, ExitStatus::Pass);
    assert_eq!(outcome.report.cleanup, vec!["deleted comment 5".to_owned()]);
}

#[tokio::test]
async fn comment_mode_rejects_two_token_comments() {
    let store = Arc::new(Mutex::new(String::new()));
    let mut api = MockGitHubApi::new();
    api.expect_get_pull_request().returning(|_| {
        Ok(PullRequest {
            number: 167,
            state: "open".to_owned(),
            labels: vec!["workflow-smoke".to_owned()],
        })
    });
    capture_token(&mut api, Arc::clone(&store));
    expect_completed_run(&mut api, Arc::clone(&store), "success");
    api.expect_list_jobs()
        .returning(|_| Ok(vec![job("success", 1)]));
    let comments_store = Arc::clone(&store);
    api.expect_list_issue_comments().returning(move |_, _| {
        let token = comments_store.lock().expect("token store lock").clone();
        Ok(vec![token_comment(5, &token), token_comment(6, &token)])
    });

    let outcome = run(&config(1, true), &deps(&api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("found 2"))
    );
}

#[tokio::test]
async fn comment_mode_cleans_up_when_validation_fails() {
    let store = Arc::new(Mutex::new(String::new()));
    let deleted = Arc::new(AtomicBool::new(false));
    let mut api = MockGitHubApi::new();
    api.expect_get_pull_request().returning(|_| {
        Ok(PullRequest {
            number: 167,
            state: "open".to_owned(),
            labels: vec!["workflow-smoke".to_owned()],
        })
    });
    capture_token(&mut api, Arc::clone(&store));
    expect_completed_run(&mut api, Arc::clone(&store), "success");
    api.expect_list_jobs().returning(|_| {
        let mut observed = job("success", 1);
        observed.labels = vec!["namespace-profile-default".to_owned()];
        Ok(vec![observed])
    });
    let comments_store = Arc::clone(&store);
    let comments_deleted = Arc::clone(&deleted);
    api.expect_list_issue_comments().returning(move |_, _| {
        if comments_deleted.load(Ordering::SeqCst) {
            return Ok(Vec::new());
        }
        let token = comments_store.lock().expect("token store lock").clone();
        Ok(vec![token_comment(5, &token)])
    });
    let delete_flag = Arc::clone(&deleted);
    api.expect_delete_issue_comment()
        .with(eq(5))
        .returning(move |_| {
            delete_flag.store(true, Ordering::SeqCst);
            Ok(())
        });

    let outcome = run(&config(1, true), &deps(&api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("no declared job requests"))
    );
    assert_eq!(outcome.report.cleanup, vec!["deleted comment 5".to_owned()]);
}
