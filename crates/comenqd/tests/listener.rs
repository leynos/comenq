//! Tests for listener behaviour. Freezes Tokio time, advances beyond the client
//! read timeout, and asserts idle connections time out. Also pins the documented
//! request-size limit and exercises the accept/reject boundary just below, at,
//! and just above it.

use std::sync::Arc;
use std::time::Duration;

use comenq_lib::CommentRequest;
use comenq_lib::protocol::{PendingEntry, Request, Response};
use comenqd::config::Config;
use comenqd::daemon::SharedQueue;
use comenqd::daemon::listener::{
    CLIENT_READ_TIMEOUT_SECS, MAX_REQUEST_BYTES, dispatch_request, handle_client,
};
use rstest::rstest;
use tempfile::tempdir;
use test_support::temp_config;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::task::yield_now;
use tokio::time::{advance, timeout};

/// Deadline for one complete exchange in these tests.
///
/// It is comfortably above the daemon's five-second read deadline so a healthy
/// exchange never trips it, while a mutated limit that stalls the handler fails
/// the test instead of hanging the suite.
const EXCHANGE_DEADLINE: Duration = Duration::from_secs(30);

/// Convert a test configuration into the runtime `Config`.
///
/// Mirrors the helper in `daemon.rs`: the `From` conversion needs the
/// `test-support` feature, which coverage builds disable.
#[cfg(feature = "test-support")]
fn cfg_from(cfg: test_support::daemon::TestConfig) -> Config {
    Config::from(cfg)
}

#[cfg(not(feature = "test-support"))]
fn cfg_from(cfg: test_support::daemon::TestConfig) -> Config {
    Config {
        github_token: cfg.github_token,
        github_token_file: None,
        github_token_files: Vec::new(),
        socket_path: cfg.socket_path,
        queue_path: cfg.queue_path,
        cooldown_period_seconds: cfg.cooldown_period_seconds,
        cooldown_flutter_seconds: 0,
        restart_min_delay_ms: cfg.restart_min_delay_ms,
        github_api_timeout_secs: cfg.github_api_timeout_secs,
    }
}

fn open_queue(dir: &tempfile::TempDir) -> Arc<SharedQueue> {
    let cfg: Arc<Config> = Arc::new(cfg_from(temp_config(dir)));
    SharedQueue::open(cfg).expect("open queue")
}

/// Build a `put` payload whose serialized size is exactly `target` bytes.
///
/// Returns the payload and the comment body it carries so callers can assert
/// the body survives the round trip rather than only agreeing between outputs.
fn payload_of_size(target: usize) -> (Vec<u8>, String) {
    let base = Request::Put {
        request: CommentRequest {
            owner: "o".into(),
            repo: "r".into(),
            pr_number: 0,
            body: String::new(),
        },
        immediate: false,
    };
    let base_len = serde_json::to_vec(&base).expect("serialize").len();
    let Some(body_len) = target.checked_sub(base_len) else {
        panic!("target payload size {target} bytes is below the {base_len}-byte JSON overhead");
    };
    let body = "a".repeat(body_len);
    let request = Request::Put {
        request: CommentRequest {
            owner: "o".into(),
            repo: "r".into(),
            pr_number: 0,
            body: body.clone(),
        },
        immediate: false,
    };
    let payload = serde_json::to_vec(&request).expect("serialize");
    assert_eq!(payload.len(), target);
    (payload, body)
}

/// Exchange one request with `handle_client` over a socket pair.
///
/// Returns the handler result and the response bytes read from the socket.
/// Socket creation, write, and half-close failures surface as errors. Read
/// failures are tolerated because a handler rejecting an oversized payload may
/// reset the connection; the caller only needs the bytes that did arrive.
async fn exchange(
    queue: Arc<SharedQueue>,
    payload: &[u8],
    half_close: bool,
) -> std::io::Result<(anyhow::Result<()>, Vec<u8>)> {
    let (mut client, server) = UnixStream::pair()?;
    let handler = tokio::spawn(handle_client(server, queue));
    client.write_all(payload).await?;
    if half_close {
        client.shutdown().await?;
    }
    let mut reply = Vec::new();
    let _ = client.read_to_end(&mut reply).await;
    let result = handler.await.expect("handler task should not panic");
    Ok((result, reply))
}

/// Pending entries as reported through the listener's protocol adapter.
async fn queued_entries(queue: &Arc<SharedQueue>) -> Vec<PendingEntry> {
    match dispatch_request(queue, Request::List).await {
        Response::Ok {
            entries: Some(entries),
            ..
        } => entries,
        other => panic!("expected list to succeed, got {other:?}"),
    }
}

/// Return the entry reported by a successful `put` reply.
fn accepted_entry(response: &Response) -> &PendingEntry {
    match response {
        Response::Ok {
            entry: Some(entry), ..
        } => entry,
        other => panic!("expected put to succeed with an entry, got {other:?}"),
    }
}

/// Assert a queued entry describes the same comment as the handler's reply.
///
/// `eta_seconds` is projected against the wall clock on each call, so the reply
/// and the later list may legitimately differ by one second.
fn assert_matches_reply(queued: &PendingEntry, reply: &PendingEntry) {
    assert_eq!(queued.id, reply.id);
    assert_eq!(queued.owner, reply.owner);
    assert_eq!(queued.repo, reply.repo);
    assert_eq!(queued.pr_number, reply.pr_number);
    assert_eq!(queued.body, reply.body);
}

/// Pin the documented 1 MiB limit.
///
/// A mutation of the arithmetic that computes the constant would otherwise
/// leave the relative boundary tests passing. Revising the limit deliberately
/// requires updating this assertion and the protocol documentation together.
#[test]
fn max_request_bytes_is_one_mebibyte() {
    assert_eq!(MAX_REQUEST_BYTES, 1_048_576);
}

#[tokio::test(start_paused = true)]
async fn handle_client_times_out_if_client_does_not_close() {
    let dir = tempdir().expect("tempdir");
    let queue = open_queue(&dir);
    let (client, server) = UnixStream::pair().expect("pair");
    let handle = tokio::spawn(handle_client(server, queue));
    // Ensure the handler registers its timeout before advancing time.
    yield_now().await;
    advance(Duration::from_secs(CLIENT_READ_TIMEOUT_SECS + 1)).await;
    let err = handle.await.expect("join").expect_err("expected timeout");
    assert!(err.to_string().contains("client read timed out"));
    drop(client);
}

#[rstest]
#[case::under_limit(MAX_REQUEST_BYTES - 1, true)]
#[case::at_limit(MAX_REQUEST_BYTES, true)]
#[case::over_limit(MAX_REQUEST_BYTES + 1, true)]
#[case::over_limit_without_half_close(MAX_REQUEST_BYTES + 1, false)]
#[tokio::test]
async fn handle_client_honours_the_request_size_boundary(
    #[case] size: usize,
    #[case] half_close: bool,
) {
    let dir = tempdir().expect("tempdir");
    let queue = open_queue(&dir);
    let (payload, submitted_body) = payload_of_size(size);

    let (handler_result, reply) = timeout(
        EXCHANGE_DEADLINE,
        exchange(Arc::clone(&queue), &payload, half_close),
    )
    .await
    .expect("exchange should finish within the deadline")
    .expect("socket exchange should succeed");

    if size <= MAX_REQUEST_BYTES {
        handler_result.expect("payload at or under the limit should be accepted");
        let response: Response = serde_json::from_slice(&reply).expect("parse reply");
        let accepted = accepted_entry(&response);
        assert_eq!(
            accepted.body, submitted_body,
            "accepted body should be preserved"
        );
        let entries = queued_entries(&queue).await;
        assert_eq!(entries.len(), 1, "accepted payload should queue one entry");
        assert_matches_reply(&entries[0], accepted);
    } else {
        let error = handler_result.expect_err("payload over the limit should be rejected");
        assert!(
            error.to_string().contains("client payload exceeds"),
            "unexpected rejection: {error}"
        );
        assert!(
            serde_json::from_slice::<Response>(&reply).is_err(),
            "rejected payload should not receive a response"
        );
        assert!(
            queued_entries(&queue).await.is_empty(),
            "rejected payload should not queue an entry"
        );
    }
}
