//! `wiremock` tests for the bounded rate-limit retry.

#![expect(
    clippy::expect_used,
    reason = "test fixtures use expect to state their assumptions"
)]

use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use chrono::Utc;
use comenq::RepoSlug;
use serde_json::json;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate, matchers::method};

use crate::github::{DispatchOutcome, GitHubApi, GitHubError};

use super::OctocrabGitHub;
use super::request::{encode, is_rate_limited, parse_reset_delay, retry_after_delay};

fn repo() -> RepoSlug {
    "leynos/comenq".parse().expect("the test slug parses")
}

fn adapter(server: &MockServer) -> OctocrabGitHub {
    OctocrabGitHub::for_server("test-token", &repo(), server)
}

struct RateLimitThenOk {
    calls: AtomicUsize,
}

impl Respond for RateLimitThenOk {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            ResponseTemplate::new(429).insert_header("retry-after", "0")
        } else {
            ResponseTemplate::new(200).set_body_json(json!({
                "workflow_run_id": 7,
                "html_url": "https://example.test/runs/7"
            }))
        }
    }
}

struct TooLongRetryAfter;

impl Respond for TooLongRetryAfter {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        ResponseTemplate::new(429).insert_header("retry-after", "120")
    }
}

struct SecondaryLimit;

impl Respond for SecondaryLimit {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        ResponseTemplate::new(403)
            .insert_header("x-ratelimit-remaining", "0")
            .set_body_string("You have exceeded a secondary rate limit")
    }
}

struct SecondaryResetThenOk {
    calls: AtomicUsize,
}

impl Respond for SecondaryResetThenOk {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            let reset = Utc::now().timestamp() + 3600;
            ResponseTemplate::new(403)
                .insert_header("x-ratelimit-remaining", "42")
                .insert_header("x-ratelimit-reset", reset.to_string())
                .set_body_string("secondary rate limit")
        } else {
            ResponseTemplate::new(200).set_body_json(json!({
                "workflow_run_id": 7,
                "html_url": "https://example.test/runs/7"
            }))
        }
    }
}

struct ResetOutranksRetryAfter;

impl Respond for ResetOutranksRetryAfter {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        let reset = Utc::now().timestamp() + 120;
        ResponseTemplate::new(403)
            .insert_header("x-ratelimit-remaining", "0")
            .insert_header("retry-after", "1")
            .insert_header("x-ratelimit-reset", reset.to_string())
    }
}

struct ResetThenOk {
    calls: AtomicUsize,
}

impl Respond for ResetThenOk {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            let reset = Utc::now().timestamp() + 1;
            ResponseTemplate::new(403)
                .insert_header("x-ratelimit-remaining", "0")
                .insert_header("x-ratelimit-reset", reset.to_string())
        } else {
            ResponseTemplate::new(200).set_body_json(json!({
                "workflow_run_id": 7,
                "html_url": "https://example.test/runs/7"
            }))
        }
    }
}

#[tokio::test]
async fn a_rate_limited_dispatch_is_retried() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(RateLimitThenOk {
            calls: AtomicUsize::new(0),
        })
        .mount(&server)
        .await;

    let outcome = adapter(&server)
        .dispatch_workflow("delayed-pr-comment.yml", "main", json!({}))
        .await
        .expect("the retry succeeds");

    assert!(matches!(outcome, DispatchOutcome::Run { id: 7, .. }));
    let requests = server
        .received_requests()
        .await
        .expect("the server records requests");
    assert_eq!(requests.len(), 2);
}

#[tokio::test]
async fn a_permission_403_is_not_retried() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(403).set_body_string("Resource not accessible by integration"),
        )
        .mount(&server)
        .await;

    let error = adapter(&server)
        .dispatch_workflow("delayed-pr-comment.yml", "main", json!({}))
        .await
        .expect_err("a permission 403 is terminal");

    assert!(matches!(error, GitHubError::Http { status: 403, .. }));
    let requests = server
        .received_requests()
        .await
        .expect("the server records requests");
    assert_eq!(requests.len(), 1);
}

#[tokio::test]
async fn a_too_long_retry_after_is_terminal() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(TooLongRetryAfter)
        .mount(&server)
        .await;

    let error = adapter(&server)
        .dispatch_workflow("delayed-pr-comment.yml", "main", json!({}))
        .await
        .expect_err("the requested wait exceeds the budget");

    assert!(matches!(
        error,
        GitHubError::RetryAfterTooLong { wait_seconds: 120 }
    ));
    let requests = server
        .received_requests()
        .await
        .expect("the server records requests");
    assert_eq!(requests.len(), 1, "the harness must not retry early");
}

#[tokio::test]
async fn a_secondary_limit_retries_before_giving_up() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(SecondaryLimit)
        .mount(&server)
        .await;

    let error = adapter(&server)
        .dispatch_workflow("delayed-pr-comment.yml", "main", json!({}))
        .await
        .expect_err("the secondary limit does not clear");

    assert!(matches!(error, GitHubError::RateLimited { attempts: 3 }));
    let requests = server
        .received_requests()
        .await
        .expect("the server records requests");
    assert_eq!(requests.len(), 3);
}

#[tokio::test]
async fn a_reset_header_schedules_the_retry() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResetThenOk {
            calls: AtomicUsize::new(0),
        })
        .mount(&server)
        .await;

    let outcome = adapter(&server)
        .dispatch_workflow("delayed-pr-comment.yml", "main", json!({}))
        .await
        .expect("the retry succeeds after the reset");

    assert!(matches!(outcome, DispatchOutcome::Run { id: 7, .. }));
    let requests = server
        .received_requests()
        .await
        .expect("the server records requests");
    assert_eq!(requests.len(), 2);
}

#[tokio::test]
async fn a_primary_reset_outranks_a_shorter_retry_after() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResetOutranksRetryAfter)
        .mount(&server)
        .await;

    let error = adapter(&server)
        .dispatch_workflow("delayed-pr-comment.yml", "main", json!({}))
        .await
        .expect_err("the reset wait exceeds the retry budget");

    match error {
        GitHubError::RetryAfterTooLong { wait_seconds } => {
            assert!(wait_seconds > 60, "the wait must exceed the budget");
        }
        other => panic!("unexpected error: {other:?}"),
    }
    let requests = server
        .received_requests()
        .await
        .expect("the server records requests");
    assert_eq!(requests.len(), 1);
}

#[tokio::test]
async fn a_secondary_limit_ignores_an_unrelated_primary_reset() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(SecondaryResetThenOk {
            calls: AtomicUsize::new(0),
        })
        .mount(&server)
        .await;

    let outcome = adapter(&server)
        .dispatch_workflow("delayed-pr-comment.yml", "main", json!({}))
        .await
        .expect("the secondary limit retries after its fallback");

    assert!(matches!(outcome, DispatchOutcome::Run { id: 7, .. }));
    let requests = server
        .received_requests()
        .await
        .expect("the server records requests");
    assert_eq!(requests.len(), 2);
}

#[test]
fn percent_encoding_escapes_path_and_query_separators() {
    assert_eq!(encode("a/b c"), "a%2Fb%20c");
    assert_eq!(encode("release-dry-run.yml"), "release-dry-run.yml");
}

#[test]
fn retry_after_is_preserved() {
    let mut headers = http::HeaderMap::new();
    headers.insert("retry-after", "120".parse().expect("a header value"));
    assert_eq!(retry_after_delay(&headers), Some(Duration::from_secs(120)));
}

#[test]
fn reset_delay_uses_the_server_epoch() {
    let now = Utc::now();
    let reset = (now.timestamp() + 90).to_string();
    assert_eq!(
        parse_reset_delay(&reset, now),
        Some(Duration::from_secs(90))
    );
}

#[test]
fn the_reset_delay_is_measured_at_the_check() {
    let now = Utc::now();
    let reset = (now.timestamp() + 61).to_string();
    assert_eq!(
        parse_reset_delay(&reset, now),
        Some(Duration::from_secs(61))
    );
    assert_eq!(
        parse_reset_delay(&reset, now + chrono::Duration::seconds(2)),
        Some(Duration::from_secs(59))
    );
    assert_eq!(
        parse_reset_delay(&(now.timestamp() - 10).to_string(), now),
        Some(Duration::ZERO)
    );
}

#[test]
fn rate_limit_classification_keeps_permission_errors_terminal() {
    assert!(is_rate_limited(429, None, None, ""));
    assert!(is_rate_limited(403, None, Some("0"), ""));
    assert!(is_rate_limited(403, None, None, "API rate limit exceeded"));
    assert!(!is_rate_limited(403, None, Some("42"), "forbidden"));
}
