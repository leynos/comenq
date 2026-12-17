//! Exercise `isdone` exit codes through the production command-line binary.

use comenq_lib::protocol::{
    AWAIT_ERROR_POSTED_WITHOUT_URL, AWAIT_ERROR_UNKNOWN_IDENTIFIER, AwaitEvent, Request, Response,
};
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

fn frame(event: &AwaitEvent) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(event).expect("event serializes");
    bytes.push(b'\n');
    bytes
}

fn error_frame(message: &str) -> Vec<u8> {
    frame(&AwaitEvent::Error {
        message: message.into(),
    })
}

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
            Request::Await { id: ID.into() }
        );
        stream.write_all(&reply).await?;
        stream.shutdown().await?;
        Ok::<_, Box<dyn Error + Send + Sync>>(())
    });
    let output = tokio::time::timeout(Duration::from_secs(10), run_isdone(&socket, ID)).await??;
    server.await?.map_err(|error| error.to_string())?;
    Ok(output)
}

#[rstest]
#[case::posted(frame(&AwaitEvent::Posted { comment_url: COMMENT_URL.into() }), 0, "posted https://github.com/o/r/issues/1#issuecomment-1\n")]
#[case::posted_without_url(error_frame(AWAIT_ERROR_POSTED_WITHOUT_URL), 0, "posted\n")]
#[case::unknown(
    error_frame(AWAIT_ERROR_UNKNOWN_IDENTIFIER),
    0,
    "not queued: removed or unknown identifier\n"
)]
#[case::queued(frame(&AwaitEvent::Waiting { eta_seconds: 90 }), 1, "queued (1m 30s remaining)\n")]
#[tokio::test]
async fn reports_ended_and_queued_requests_on_stdout(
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
#[case::capacity(
    error_frame("too many concurrent await requests"),
    "daemon refused the request: too many concurrent await requests\n"
)]
#[case::shutdown(
    error_frame("daemon is shutting down"),
    "daemon refused the request: daemon is shutting down\n"
)]
#[case::empty(Vec::new(), "daemon closed the connection without a reply")]
#[case::old_daemon(serde_json::to_vec(&Response::error("unknown variant `await`")).expect("encodes"), "daemon rejected the await request: unknown variant `await`")]
#[tokio::test]
async fn undetermined_answers_exit_two_with_a_stderr_message(
    #[case] reply: Vec<u8>,
    #[case] stderr_prefix: &str,
) -> Result<(), Box<dyn Error>> {
    let output = isdone_against(reply).await?;

    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8(output.stderr)?.starts_with(stderr_prefix));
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
