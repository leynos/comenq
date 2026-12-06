//! Timeout, interruption, and comment-cleanup tests.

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
    github::{GitHubError, Job, MockGitHubApi, PullRequest},
    report::ExitStatus,
};

use super::run;
use super::test_support::{
    capture_token, completed_run, config, deps, expect_completed_run, job, token_comment,
};

#[tokio::test]
async fn a_polling_error_preserves_the_owned_run() {
    let store = Arc::new(Mutex::new(String::new()));
    let calls = Arc::new(AtomicUsize::new(0));
    let mut api = MockGitHubApi::new();
    capture_token(&mut api, Arc::clone(&store));
    api.expect_cancel_run().with(eq(7)).returning(|_| Ok(()));
    let get_store = Arc::clone(&store);
    let get_calls = Arc::clone(&calls);
    api.expect_get_run().returning(move |_| {
        let call = get_calls.fetch_add(1, Ordering::SeqCst);
        let token = get_store.lock().expect("token store lock").clone();
        match call {
            0 => Ok(completed_run(&token, "success")),
            1 => Err(GitHubError::Transport("boom".to_owned())),
            _ => Ok(completed_run(&token, "cancelled")),
        }
    });
    api.expect_list_issue_comments()
        .returning(|_, _| Ok(Vec::new()));

    let outcome = run(&config(1, false), &deps(&api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert_eq!(outcome.report.run_id, 7);
    assert_eq!(outcome.report.cleanup, vec!["cancelled".to_owned()]);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("boom"))
    );
}

#[tokio::test(start_paused = true)]
async fn comment_mode_cleans_up_after_a_queue_timeout() {
    let store = Arc::new(Mutex::new(String::new()));
    let cancelled = Arc::new(AtomicBool::new(false));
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

    assert_eq!(outcome.status, ExitStatus::RunnerUnavailable);
    assert_eq!(
        outcome.report.cleanup,
        vec!["cancelled".to_owned(), "deleted comment 5".to_owned()]
    );
}

#[tokio::test(start_paused = true)]
async fn comment_mode_cleans_up_after_terminal_completion() {
    let store = Arc::new(Mutex::new(String::new()));
    let cancelled = Arc::new(AtomicBool::new(false));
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
            Ok(completed_run(&token, "success"))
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

    assert_eq!(outcome.status, ExitStatus::RunnerUnavailable);
    assert_eq!(
        outcome.report.cleanup,
        vec![
            "run completed with conclusion success".to_owned(),
            "deleted comment 5".to_owned()
        ]
    );
}

#[tokio::test]
async fn comment_mode_cleans_up_after_a_polling_error() {
    let store = Arc::new(Mutex::new(String::new()));
    let calls = Arc::new(AtomicUsize::new(0));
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
    api.expect_cancel_run().with(eq(7)).returning(|_| Ok(()));
    let get_store = Arc::clone(&store);
    let get_calls = Arc::clone(&calls);
    api.expect_get_run().returning(move |_| {
        let call = get_calls.fetch_add(1, Ordering::SeqCst);
        let token = get_store.lock().expect("token store lock").clone();
        match call {
            0 => Ok(completed_run(&token, "success")),
            1 => Err(GitHubError::Transport("boom".to_owned())),
            _ => Ok(completed_run(&token, "cancelled")),
        }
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
    assert_eq!(
        outcome.report.cleanup,
        vec!["cancelled".to_owned(), "deleted comment 5".to_owned()]
    );
}

#[tokio::test]
async fn a_runner_label_mismatch_fails() {
    let store = Arc::new(Mutex::new(String::new()));
    let mut api = MockGitHubApi::new();
    capture_token(&mut api, Arc::clone(&store));
    expect_completed_run(&mut api, Arc::clone(&store), "success");
    api.expect_list_jobs().returning(|_| {
        let mut observed = job("skipped", 1);
        observed.labels = vec!["namespace-profile-default".to_owned()];
        Ok(vec![observed])
    });
    api.expect_list_issue_comments()
        .returning(|_, _| Ok(Vec::new()));

    let outcome = run(&config(1, false), &deps(&api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("no declared job requests"))
    );
}

#[tokio::test(start_paused = true)]
async fn a_dispatch_whose_outcome_is_unknown_fails_without_owning_a_run() {
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow().returning(|_, _, _| {
        Err(GitHubError::Http {
            method: "POST",
            path: "/dispatch".to_owned(),
            status: 500,
            body: "boom".to_owned(),
        })
    });
    api.expect_list_runs().returning(|_, _| Ok(Vec::new()));

    let outcome = run(&config(1, false), &deps(&api)).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert_eq!(outcome.report.run_id, 0);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("outcome unknown"))
    );
}
