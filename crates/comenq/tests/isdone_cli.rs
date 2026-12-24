//! Exercise `isdone` exit codes through the production command-line binary.
//!
//! Only a real process shows the exit status a script sees, including when the
//! runtime cannot start.

use comenq_lib::protocol::{Request, RequestState, Response};
use rstest::rstest;
use std::error::Error;
use std::path::Path;
use std::process::{Output, Stdio};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;
use tokio::process::Command;

const COMMENT_URL: &str = "https://github.com/o/r/issues/1#issuecomment-1";
const ID: &str = "1a2b3c4d";

async fn run_isdone(socket: &Path, id: &str) -> Result<Output, Box<dyn Error>> {
    Ok(Command::new(env!("CARGO_BIN_EXE_comenq"))
        .arg("--socket")
        .arg(socket)
        .args(["isdone", id])
        .env("RUST_LOG", "off")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output()
        .await?)
}

/// Run the binary against a daemon that answers one request with `reply`.
async fn isdone_against(reply: Vec<u8>) -> Result<Output, Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let socket = directory.path().join("daemon.sock");
    let listener = UnixListener::bind(&socket)?;
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await?;
        let mut request = Vec::new();
        stream.read_to_end(&mut request).await?;
        assert_eq!(
            serde_json::from_slice::<Request>(&request)?,
            Request::Status { id: ID.into() }
        );
        stream.write_all(&reply).await?;
        stream.shutdown().await?;
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    });
    let output = tokio::time::timeout(Duration::from_secs(10), run_isdone(&socket, ID)).await??;
    server.await?.map_err(|error| error.to_string())?;
    Ok(output)
}

fn encoded(response: &Response) -> Vec<u8> {
    serde_json::to_vec(response).expect("response serializes")
}

fn state(state: RequestState) -> Vec<u8> {
    encoded(&Response::status(state))
}

#[rstest]
#[case::posted(state(RequestState::Posted { comment_url: Some(COMMENT_URL.into()) }), 0, "posted https://github.com/o/r/issues/1#issuecomment-1\n")]
#[case::posted_without_url(state(RequestState::Posted { comment_url: None }), 0, "posted\n")]
#[case::removed(state(RequestState::Removed), 0, "removed\n")]
#[case::removal_pending(
    state(RequestState::RemovalPending),
    1,
    "removal pending: a post is in progress\n"
)]
#[case::queued(state(RequestState::Queued { eta_seconds: 90 }), 1, "queued (1m 30s remaining)\n")]
#[tokio::test]
async fn reports_completed_and_queued_requests_on_stdout(
    #[case] reply: Vec<u8>,
    #[case] code: i32,
    #[case] stdout: &str,
) -> Result<(), Box<dyn Error>> {
    let output = isdone_against(reply).await?;

    assert_eq!(output.status.code(), Some(code));
    assert_eq!(String::from_utf8(output.stdout)?, stdout);
    assert!(output.stderr.is_empty());
    Ok(())
}

#[rstest]
#[case::unknown(state(RequestState::Unknown), "unknown identifier:")]
#[case::old_daemon(
    encoded(&Response::error("invalid request: unknown variant `status`, expected one of `put`")),
    "comenqd is too old for isdone; update the daemon"
)]
#[case::refused(
    encoded(&Response::error("await lookup failed (io)")),
    "daemon refused the request: await lookup failed (io)\n"
)]
#[case::wrong_shape(encoded(&Response::ok()), "unexpected reply from daemon")]
#[case::empty(Vec::new(), "failed to encode or decode a daemon message")]
#[tokio::test]
async fn undetermined_answers_exit_two_with_a_stderr_message(
    #[case] reply: Vec<u8>,
    #[case] stderr_prefix: &str,
) -> Result<(), Box<dyn Error>> {
    let output = isdone_against(reply).await?;

    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr)?;
    assert!(stderr.starts_with(stderr_prefix), "{stderr}");
    Ok(())
}

/// A reply carrying a state and another payload does not match the request.
#[rstest]
#[case::entry(
    r#""entry":{"id":"1a2b3c4d","eta_seconds":1,"owner":"o","repo":"r","pr_number":1,"body":"b"}"#
)]
#[case::entries(r#""entries":[]"#)]
#[case::history(r#""history":[]"#)]
#[case::cursor(r#""next_cursor":{"offset":1,"end_offset":2}"#)]
#[tokio::test]
async fn a_mixed_reply_exits_two(#[case] extra: &str) -> Result<(), Box<dyn Error>> {
    let reply = String::from_utf8(state(RequestState::Removed))?;
    let mixed = reply.replacen(r#""status""#, &format!(r#"{extra},"status""#), 1);
    serde_json::from_str::<Response>(&mixed)?;

    let output = isdone_against(mixed.into_bytes()).await?;

    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert_eq!(
        String::from_utf8(output.stderr)?,
        "unexpected reply from daemon\n"
    );
    Ok(())
}

/// A runtime that cannot start must not read as "still queued".
///
/// Tokio panics when asked for no workers, and returns an error when it cannot
/// open its I/O driver for want of file descriptors.
#[rstest]
#[tokio::test]
async fn a_runtime_that_cannot_start_keeps_the_commands_error_status(
    #[values("export TOKIO_WORKER_THREADS=0", "ulimit -n 4")] sabotage: &str,
    #[values(("isdone 1a2b3c4d", 2), ("list", 1))] expected: (&str, i32),
) -> Result<(), Box<dyn Error>> {
    let (arguments, code) = expected;
    let script = format!("{sabotage}; exec \"$0\" {arguments}");
    let output = Command::new("sh")
        .args(["-c", &script, env!("CARGO_BIN_EXE_comenq")])
        .env("RUST_LOG", "off")
        .output()
        .await?;

    assert_eq!(output.status.code(), Some(code));
    let stderr = String::from_utf8(output.stderr)?;
    assert!(
        stderr.contains("Tokio runtime") || stderr.contains("TOKIO_WORKER_THREADS"),
        "{stderr}"
    );
    Ok(())
}

/// A daemon that accepts and never answers is abandoned at the reply deadline.
#[tokio::test]
async fn a_daemon_that_does_not_reply_exits_two() -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let socket = directory.path().join("daemon.sock");
    let listener = UnixListener::bind(&socket)?;
    let silent = tokio::spawn(async move {
        let connection = listener.accept().await;
        std::future::pending::<()>().await;
        drop(connection);
    });

    let output = tokio::time::timeout(Duration::from_secs(10), run_isdone(&socket, ID)).await??;
    silent.abort();

    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert_eq!(
        String::from_utf8(output.stderr)?,
        "timed out waiting for daemon reply\n"
    );
    Ok(())
}

#[tokio::test]
async fn a_missing_daemon_exits_two() -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;

    let output = run_isdone(&directory.path().join("absent.sock"), ID).await?;

    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8(output.stderr)?.starts_with("failed to connect to daemon"));
    Ok(())
}

#[tokio::test]
async fn other_commands_still_exit_one_on_error() -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let output = Command::new(env!("CARGO_BIN_EXE_comenq"))
        .arg("--socket")
        .arg(directory.path().join("absent.sock"))
        .arg("list")
        .env("RUST_LOG", "off")
        .output()
        .await?;

    assert_eq!(output.status.code(), Some(1));
    Ok(())
}

#[tokio::test]
async fn an_invalid_identifier_is_rejected_before_connecting() -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;

    let output = run_isdone(&directory.path().join("absent.sock"), "nothex").await?;

    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8(output.stderr)?.contains("eight hexadecimal characters"));
    Ok(())
}
