//! `isdone` frame-to-outcome mapping and one-shot transport behaviour.

use super::super::await_stream::read_first_event;
use super::super::isdone::IsdoneStatus;
use super::super::{ClientError, CommandOutcome, isdone_with_writer, run_with_writer};
use crate::{Args, Command};
use comenq_lib::protocol::{
    AWAIT_ERROR_POSTED_WITHOUT_URL, AWAIT_ERROR_UNKNOWN_IDENTIFIER, AwaitEvent, Request, Response,
};
use rstest::rstest;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

const URL: &str = "https://github.com/o/r/issues/1#issuecomment-1";

fn error(message: &str) -> AwaitEvent {
    AwaitEvent::Error {
        message: message.into(),
    }
}

/// Render the first frame the way the daemon would send it.
fn frame(event: &AwaitEvent) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(event).expect("event serializes");
    bytes.push(b'\n');
    bytes
}

#[rstest]
#[case::queued(AwaitEvent::Waiting { eta_seconds: 150 }, "queued (2m 30s remaining)", CommandOutcome::StillQueued)]
#[case::due(AwaitEvent::Waiting { eta_seconds: 0 }, "queued (due now)", CommandOutcome::StillQueued)]
#[case::posted(AwaitEvent::Posted { comment_url: URL.into() }, "posted https://github.com/o/r/issues/1#issuecomment-1", CommandOutcome::Finished)]
#[case::posted_legacy(
    error(AWAIT_ERROR_POSTED_WITHOUT_URL),
    "posted",
    CommandOutcome::Finished
)]
#[case::unknown(
    error(AWAIT_ERROR_UNKNOWN_IDENTIFIER),
    "not queued: removed or unknown identifier",
    CommandOutcome::Finished
)]
fn terminal_and_queued_frames_map_to_an_outcome(
    #[case] event: AwaitEvent,
    #[case] line: &str,
    #[case] outcome: CommandOutcome,
) {
    let status = IsdoneStatus::from_event(event).expect("classified");
    assert_eq!(status.render(), line);
    assert_eq!(status.outcome(), outcome);
}

#[rstest]
#[case::capacity("too many concurrent await requests")]
#[case::shutdown("daemon is shutting down")]
#[case::removed_during_wait("comment was removed")]
#[case::lookup("queue lookup failed")]
#[case::empty("")]
fn every_other_daemon_error_is_undetermined(#[case] message: &str) {
    let error = IsdoneStatus::from_event(error(message)).expect_err("undetermined");
    assert!(matches!(error, ClientError::Daemon(found) if found == message));
}

#[test]
fn exit_codes_distinguish_queued_from_finished() {
    assert_eq!(CommandOutcome::Finished.exit_code(), 0);
    assert_eq!(CommandOutcome::StillQueued.exit_code(), 1);
    let isdone = Command::Isdone {
        id: "1a2b3c4d".into(),
    };
    assert_eq!(isdone.error_exit_code(), 2);
    assert_eq!(Command::List.error_exit_code(), 1);
}

#[rstest]
#[case::legacy_rejection(serde_json::to_vec(&Response::error("unknown variant `await`")).expect("encodes"), "rejected")]
#[case::legacy_ok(br#"{"outcome":"ok"}"#.to_vec(), "unexpected")]
#[case::empty(Vec::new(), "no-reply")]
#[case::unterminated_frame(br#"{"status":"waiting","eta_seconds":1}"#.to_vec(), "no-reply")]
#[case::malformed(b"not json\n".to_vec(), "unexpected")]
#[tokio::test]
async fn first_frame_failures_keep_await_classification(
    #[case] bytes: Vec<u8>,
    #[case] expected: &str,
) {
    let error = read_first_event(&mut bytes.as_slice())
        .await
        .expect_err("not a frame");
    assert!(match expected {
        "rejected" => matches!(error, ClientError::AwaitRejected(_)),
        "unexpected" => matches!(error, ClientError::UnexpectedResponse),
        "no-reply" => matches!(error, ClientError::NoInitialReply),
        _ => false,
    });
}

#[tokio::test(start_paused = true)]
async fn a_silent_daemon_times_out_after_the_reply_deadline() {
    let (reader, _writer) = tokio::io::duplex(64);
    let mut reader = BufReader::new(reader);
    let future = read_first_event(&mut reader);
    tokio::pin!(future);
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(std::future::Future::poll(future.as_mut(), &mut context).is_pending());
    tokio::time::advance(Duration::from_secs(5)).await;
    assert!(matches!(future.await, Err(ClientError::ReplyTimeout)));
}

/// Serve one connection with `reply`; yield the request and whether the
/// client closed its end without sending further bytes.
async fn serve_once(
    listener: UnixListener,
    reply: Vec<u8>,
) -> Result<(Request, bool), ClientError> {
    let (mut stream, _) = listener.accept().await?;
    let mut request = Vec::new();
    stream.read_to_end(&mut request).await?;
    stream.write_all(&reply).await?;
    // Keep the connection open as a daemon streaming heartbeats would; the
    // client must disconnect after one frame, so this read sees EOF.
    let mut rest = Vec::new();
    let closed = tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut rest))
        .await
        .is_ok();
    Ok((serde_json::from_slice(&request)?, closed))
}

#[rstest]
#[case::queued(AwaitEvent::Waiting { eta_seconds: 60 }, "queued (1m 00s remaining)\n", CommandOutcome::StillQueued)]
#[case::posted(AwaitEvent::Posted { comment_url: URL.into() }, "posted https://github.com/o/r/issues/1#issuecomment-1\n", CommandOutcome::Finished)]
#[tokio::test]
async fn reads_one_frame_then_disconnects(
    #[case] event: AwaitEvent,
    #[case] line: &str,
    #[case] outcome: CommandOutcome,
) -> Result<(), ClientError> {
    let directory = tempfile::tempdir()?;
    let socket = directory.path().join("socket");
    let listener = UnixListener::bind(&socket)?;
    // A second frame that a waiting client would consume must stay unread.
    let mut reply = frame(&event);
    reply.extend(frame(&AwaitEvent::Waiting { eta_seconds: 1 }));
    let server = tokio::spawn(serve_once(listener, reply));
    let mut stdout = Vec::new();

    let found = isdone_with_writer(&[socket], "1a2b3c4d", &mut stdout).await?;

    assert_eq!(found, outcome);
    assert_eq!(stdout, line.as_bytes());
    let (request, closed) = server.await.expect("server completes")?;
    assert_eq!(
        request,
        Request::Await {
            id: "1a2b3c4d".into()
        }
    );
    assert!(closed, "client must disconnect after the first frame");
    Ok(())
}

#[tokio::test]
async fn daemon_errors_print_nothing_and_fail() -> Result<(), ClientError> {
    let directory = tempfile::tempdir()?;
    let socket = directory.path().join("socket");
    let listener = UnixListener::bind(&socket)?;
    let server = tokio::spawn(serve_once(
        listener,
        frame(&error("too many concurrent await requests")),
    ));
    let mut stdout = Vec::new();

    let failure = isdone_with_writer(&[socket], "1a2b3c4d", &mut stdout)
        .await
        .expect_err("capacity rejection is undetermined");

    assert!(matches!(failure, ClientError::Daemon(_)));
    assert!(stdout.is_empty());
    server.await.expect("server completes")?;
    Ok(())
}

#[tokio::test]
async fn run_dispatches_isdone_to_the_one_shot_transport() -> Result<(), ClientError> {
    let directory = tempfile::tempdir()?;
    let socket = directory.path().join("socket");
    let listener = UnixListener::bind(&socket)?;
    let server = tokio::spawn(serve_once(
        listener,
        frame(&error(AWAIT_ERROR_UNKNOWN_IDENTIFIER)),
    ));
    let args = Args {
        socket: Some(socket),
        command: Command::Isdone {
            id: "1a2b3c4d".into(),
        },
    };
    let mut stdout = Vec::new();

    run_with_writer(args, &mut stdout).await?;

    assert_eq!(stdout, b"not queued: removed or unknown identifier\n");
    server.await.expect("server completes")?;
    Ok(())
}
