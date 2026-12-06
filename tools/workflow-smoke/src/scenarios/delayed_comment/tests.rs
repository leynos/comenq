//! `mockall` tests for the delayed-comment scenario's passing and failing paths.

#![expect(
    clippy::expect_used,
    reason = "test fixtures use expect to state their assumptions"
)]

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use mockall::predicate::eq;

use crate::{
    config::{Config, ScenarioSelection},
    github::{
        DispatchOutcome, GitHubError, IssueComment, Job, MockGitHubApi, PullRequest, Step,
        WorkflowRun,
    },
    report::ExitStatus,
};

use super::run;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the crate lives two levels below the repository root")
        .to_path_buf()
}

fn config(delay_minutes: u32, comment_mode: bool) -> Config {
    Config {
        repo: "leynos/comenq".parse().expect("the test slug parses"),
        token: "test-token".to_owned(),
        selection: ScenarioSelection::DelayedComment,
        git_ref: "main".to_owned(),
        pr_number: Some(167),
        delay_minutes,
        comment_mode,
        expected_label_prefix: None,
        queue_timeout: Duration::from_secs(20),
        run_timeout: Duration::from_secs(60),
        poll_interval: Duration::from_secs(10),
        workflow_dir: root().join(".github").join("workflows"),
    }
}

fn start() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 6, 10, 30, 0)
        .single()
        .expect("the fixture timestamp is valid")
}

fn step(name: &str, conclusion: &str, minutes: i64) -> Step {
    Step {
        name: name.to_owned(),
        conclusion: Some(conclusion.to_owned()),
        started_at: Some(start()),
        completed_at: Some(start() + ChronoDuration::minutes(minutes)),
    }
}

fn job(comment_conclusion: &str, wait_minutes: i64) -> Job {
    Job {
        name: "delayed-comment".to_owned(),
        status: Some("completed".to_owned()),
        conclusion: Some("success".to_owned()),
        runner_name: Some("runner-1".to_owned()),
        runner_group_name: Some("Default".to_owned()),
        labels: vec!["ubuntu-latest".to_owned()],
        steps: vec![
            step("Validate inputs and wait", "success", wait_minutes),
            step(
                "Comment on the pull request",
                comment_conclusion,
                wait_minutes,
            ),
        ],
    }
}

fn completed_run(token: &str, conclusion: &str) -> WorkflowRun {
    WorkflowRun {
        id: 7,
        status: Some("completed".to_owned()),
        conclusion: Some(conclusion.to_owned()),
        display_title: Some(format!("delayed-pr-comment [{token}]")),
        html_url: Some("https://example.test/runs/7".to_owned()),
    }
}

fn capture_token(api: &mut MockGitHubApi, store: Arc<Mutex<String>>) {
    api.expect_dispatch_workflow()
        .withf(|workflow, _, inputs| {
            workflow == "delayed-pr-comment.yml"
                && inputs
                    .get("dry_run")
                    .and_then(serde_json::Value::as_str)
                    .is_some()
                && inputs
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|message| message.starts_with("workflow-smoke validation token:"))
        })
        .returning(move |_, _, inputs| {
            let token = inputs
                .get("correlation_id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned();
            *store.lock().expect("token store lock") = token;
            Ok(DispatchOutcome::Run {
                id: 7,
                html_url: Some("https://example.test/runs/7".to_owned()),
            })
        });
}

fn expect_completed_run(
    api: &mut MockGitHubApi,
    store: Arc<Mutex<String>>,
    conclusion: &'static str,
) {
    api.expect_get_run().with(eq(7)).returning(move |_| {
        let title = store.lock().expect("token store lock").clone();
        Ok(completed_run(&title, conclusion))
    });
}

fn token_comment(id: u64, token: &str) -> IssueComment {
    IssueComment {
        id,
        user: crate::github::CommentUser {
            login: "github-actions[bot]".to_owned(),
        },
        body: format!("workflow-smoke validation token: {token}"),
    }
}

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

    let outcome = run(&config(1, false), &api).await;

    assert_eq!(outcome.status, ExitStatus::Pass);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("comment step was skipped"))
    );
}

#[tokio::test]
async fn a_wait_shorter_than_requested_fails() {
    let store = Arc::new(Mutex::new(String::new()));
    let mut api = MockGitHubApi::new();
    capture_token(&mut api, Arc::clone(&store));
    expect_completed_run(&mut api, Arc::clone(&store), "success");
    api.expect_list_jobs()
        .returning(|_| Ok(vec![job("skipped", 0)]));
    api.expect_list_issue_comments()
        .returning(|_, _| Ok(Vec::new()));

    let outcome = run(&config(1, false), &api).await;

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
async fn a_wait_longer_than_tolerated_fails() {
    let store = Arc::new(Mutex::new(String::new()));
    let mut api = MockGitHubApi::new();
    capture_token(&mut api, Arc::clone(&store));
    expect_completed_run(&mut api, Arc::clone(&store), "success");
    api.expect_list_jobs()
        .returning(|_| Ok(vec![job("skipped", 2)]));
    api.expect_list_issue_comments()
        .returning(|_, _| Ok(Vec::new()));

    let outcome = run(&config(1, false), &api).await;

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

    let outcome = run(&config(1, false), &api).await;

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

    let outcome = run(&config(1, false), &api).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("concluded failure"))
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

    let outcome = run(&config(1, false), &api).await;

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

    let outcome = run(&config(1, true), &api).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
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

    let outcome = run(&config(1, true), &api).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("lacks the workflow-smoke label"))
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

    let outcome = run(&config(1, true), &api).await;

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

    let outcome = run(&config(1, true), &api).await;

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

    let outcome = run(&config(1, true), &api).await;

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

    let outcome = run(&config(1, false), &api).await;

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

    let outcome = run(&config(1, true), &api).await;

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

    let outcome = run(&config(1, true), &api).await;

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

    let outcome = run(&config(1, true), &api).await;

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

    let outcome = run(&config(1, false), &api).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("no declared job requests"))
    );
}

#[tokio::test]
async fn a_dispatch_error_fails_before_a_run_exists() {
    let mut api = MockGitHubApi::new();
    api.expect_dispatch_workflow().returning(|_, _, _| {
        Err(GitHubError::Http {
            method: "POST",
            path: "/dispatch".to_owned(),
            status: 500,
            body: "boom".to_owned(),
        })
    });

    let outcome = run(&config(1, false), &api).await;

    assert_eq!(outcome.status, ExitStatus::Failure);
    assert_eq!(outcome.report.run_id, 0);
    assert!(
        outcome
            .report
            .notes
            .iter()
            .any(|note| note.contains("HTTP 500"))
    );
}
