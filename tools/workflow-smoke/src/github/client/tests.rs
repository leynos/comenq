//! `wiremock` tests for the GitHub adapter's paths, bodies, and error mapping.

#![expect(
    clippy::expect_used,
    reason = "test fixtures use expect to state their assumptions"
)]

use std::time::Duration;

use chrono::{TimeZone, Utc};
use comenq::RepoSlug;
use serde_json::json;
use wiremock::{
    Mock, MockServer, Request, Respond, ResponseTemplate,
    matchers::{body_json, header, method, path, query_param},
};

use crate::github::{DispatchOutcome, GitHubApi, GitHubError, RunFilter};

use super::OctocrabGitHub;

fn repo() -> RepoSlug {
    "leynos/comenq".parse().expect("the test slug parses")
}

pub(super) fn adapter(server: &MockServer) -> OctocrabGitHub {
    OctocrabGitHub::for_server("test-token", &repo(), server)
}

fn base(path: &str) -> String {
    format!("/repos/leynos/comenq{path}")
}

fn timestamp() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 6, 10, 30, 0)
        .single()
        .expect("the fixture timestamp is valid")
}

#[tokio::test]
async fn dispatch_reads_the_returned_run_details() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(base(
            "/actions/workflows/delayed-pr-comment.yml/dispatches",
        )))
        .and(header("x-github-api-version", "2022-11-28"))
        .and(body_json(json!({
            "ref": "main",
            "inputs": {"correlation_id": "token"},
            "return_run_details": true,
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "workflow_run_id": 7,
            "html_url": "https://example.test/runs/7",
        })))
        .expect(1)
        .mount(&server)
        .await;

    let outcome = adapter(&server)
        .dispatch_workflow(
            "delayed-pr-comment.yml",
            "main",
            json!({"correlation_id": "token"}),
        )
        .await
        .expect("the dispatch succeeds");

    assert_eq!(
        outcome,
        DispatchOutcome::Run {
            id: 7,
            html_url: Some("https://example.test/runs/7".to_owned()),
        }
    );
}

#[tokio::test]
async fn dispatch_without_details_is_accepted() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(base(
            "/actions/workflows/release-dry-run.yml/dispatches",
        )))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let outcome = adapter(&server)
        .dispatch_workflow("release-dry-run.yml", "main", json!({}))
        .await
        .expect("the dispatch succeeds");

    assert_eq!(outcome, DispatchOutcome::Accepted);
}

#[tokio::test]
async fn a_stalled_response_times_out() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(2)))
        .mount(&server)
        .await;

    let error = adapter(&server)
        .dispatch_workflow("delayed-pr-comment.yml", "main", json!({}))
        .await
        .expect_err("the stalled body exceeds the request deadline");

    assert!(matches!(error, GitHubError::Timeout { .. }));
}

#[tokio::test]
async fn dispatch_http_errors_carry_the_status_and_body() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(base("/actions/workflows/absent.yml/dispatches")))
        .respond_with(ResponseTemplate::new(404).set_body_string("not found"))
        .mount(&server)
        .await;

    let error = adapter(&server)
        .dispatch_workflow("absent.yml", "main", json!({}))
        .await
        .expect_err("a 404 is an error");

    match error {
        GitHubError::Http { status, body, .. } => {
            assert_eq!(status, 404);
            assert_eq!(body, "not found");
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[tokio::test]
async fn list_runs_sends_the_correlation_filters() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(base("/actions/workflows/release-dry-run.yml/runs")))
        .and(query_param("event", "workflow_dispatch"))
        .and(query_param("branch", "main"))
        .and(query_param("created", ">=2026-12-06T10:30:00Z"))
        .and(query_param("per_page", "100"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "workflow_runs": [{
                "id": 11,
                "status": "completed",
                "conclusion": "success",
                "display_title": "Release Dry Run [token]",
                "html_url": "https://example.test/runs/11",
            }]
        })))
        .mount(&server)
        .await;

    let runs = adapter(&server)
        .list_runs(
            &RunFilter {
                workflow: "release-dry-run.yml".to_owned(),
                event: "workflow_dispatch".to_owned(),
                branch: "main".to_owned(),
            },
            timestamp(),
        )
        .await
        .expect("the run list parses");

    assert_eq!(runs.len(), 1);
    let run = runs.first().expect("one run");
    assert_eq!(run.id, 11);
    assert_eq!(run.conclusion.as_deref(), Some("success"));
}

#[tokio::test]
async fn list_jobs_parses_runner_fields_and_steps() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(base("/actions/runs/9/jobs")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "total_count": 1,
            "jobs": [{
                "id": 1,
                "name": "delayed-comment",
                "status": "completed",
                "conclusion": "success",
                "runner_name": "runner-1",
                "runner_group_name": "Default",
                "labels": ["ubuntu-latest"],
                "steps": [{
                    "name": "Validate inputs and wait",
                    "status": "completed",
                    "conclusion": "success",
                    "started_at": "2026-12-06T10:31:00Z",
                    "completed_at": "2026-12-06T10:32:00Z"
                }]
            }]
        })))
        .mount(&server)
        .await;

    let jobs = adapter(&server)
        .list_jobs(9)
        .await
        .expect("the job list parses");

    assert_eq!(jobs.len(), 1);
    let job = jobs.first().expect("one job");
    assert_eq!(job.runner_name.as_deref(), Some("runner-1"));
    assert_eq!(job.labels, vec!["ubuntu-latest".to_owned()]);
    assert_eq!(
        job.steps.first().expect("one step").name,
        "Validate inputs and wait"
    );
}

#[tokio::test]
async fn list_artifacts_parses_identifiers() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(base("/actions/runs/9/artifacts")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "total_count": 1,
            "artifacts": [{"id": 3, "name": "build"}]
        })))
        .mount(&server)
        .await;

    let artifacts = adapter(&server)
        .list_artifacts(9)
        .await
        .expect("the artefact list parses");

    let artifact = artifacts.first().expect("one artefact");
    assert_eq!(artifact.id, 3);
    assert_eq!(artifact.name, "build");
}

#[tokio::test]
async fn cancel_run_posts_to_the_cancel_endpoint() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(base("/actions/runs/9/cancel")))
        .respond_with(ResponseTemplate::new(202))
        .expect(1)
        .mount(&server)
        .await;

    adapter(&server)
        .cancel_run(9)
        .await
        .expect("the cancel succeeds");
}

#[tokio::test]
async fn pull_request_labels_are_reduced_to_names() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(base("/pulls/167")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "number": 167,
            "state": "open",
            "labels": [{"name": "workflow-smoke"}]
        })))
        .mount(&server)
        .await;

    let pull = adapter(&server)
        .get_pull_request(167)
        .await
        .expect("the pull request parses");

    assert_eq!(pull.number, 167);
    assert_eq!(pull.state, "open");
    assert_eq!(pull.labels, vec!["workflow-smoke".to_owned()]);
}

#[tokio::test]
async fn comments_are_filtered_by_creation_time() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(base("/issues/167/comments")))
        .and(query_param("since", "2026-12-06T10:30:00Z"))
        .and(query_param("per_page", "100"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
            "id": 5,
            "user": {"login": "github-actions[bot]"},
            "body": "workflow-smoke validation token: token",
        }])))
        .mount(&server)
        .await;

    let comments = adapter(&server)
        .list_issue_comments(167, timestamp())
        .await
        .expect("the comment list parses");

    assert_eq!(comments.len(), 1);
    let comment = comments.first().expect("one comment");
    assert_eq!(comment.id, 5);
    assert_eq!(comment.user.login, "github-actions[bot]");
}

struct FullCommentPage;

impl Respond for FullCommentPage {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        let comments: Vec<serde_json::Value> = (0..100)
            .map(|id| {
                json!({
                    "id": id,
                    "user": {"login": "someone"},
                    "body": "unrelated"
                })
            })
            .collect();
        ResponseTemplate::new(200).set_body_json(comments)
    }
}

#[tokio::test]
async fn a_comment_listing_that_continues_past_the_cap_is_terminal() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(base("/issues/167/comments")))
        .respond_with(FullCommentPage)
        .mount(&server)
        .await;

    let error = adapter(&server)
        .list_issue_comments(167, timestamp())
        .await
        .expect_err("a full last page is not a complete listing");

    assert!(matches!(error, GitHubError::TooManyPages { pages: 10, .. }));
}

/// A comment listing that exactly fills the page cap and then ends.
struct ExactCapComments;

impl Respond for ExactCapComments {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let page: u32 = request
            .url
            .query_pairs()
            .find(|(key, _)| key == "page")
            .and_then(|(_, value)| value.parse().ok())
            .unwrap_or(1);
        if page > 10 {
            return ResponseTemplate::new(200).set_body_json(json!([]));
        }
        let comments: Vec<serde_json::Value> = (0..100)
            .map(|id| {
                json!({
                    "id": id,
                    "user": {"login": "someone"},
                    "body": "unrelated"
                })
            })
            .collect();
        ResponseTemplate::new(200).set_body_json(comments)
    }
}

#[tokio::test]
async fn a_comment_listing_that_exactly_fills_the_cap_is_accepted() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(base("/issues/167/comments")))
        .respond_with(ExactCapComments)
        .mount(&server)
        .await;

    let comments = adapter(&server)
        .list_issue_comments(167, timestamp())
        .await
        .expect("an exact cap is a complete listing");

    assert_eq!(comments.len(), 1_000);
}

#[tokio::test]
async fn deleting_a_comment_uses_the_comment_endpoint() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .and(path(base("/issues/comments/5")))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    adapter(&server)
        .delete_issue_comment(5)
        .await
        .expect("the delete succeeds");
}
