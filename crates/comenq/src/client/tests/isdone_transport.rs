//! `isdone` state-to-outcome mapping and one-shot transport behaviour.
//!
//! They run against a stand-in socket, to pin what scripts depend on: the line
//! printed and the exit status for each reply.

use super::super::isdone::report;
use super::super::{ClientError, CommandOutcome, run_with_writer};
use crate::{Args, Command};
use comenq_lib::protocol::{Request, RequestState, Response};
use rstest::rstest;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

const URL: &str = "https://github.com/o/r/issues/1#issuecomment-1";

#[rstest]
#[case::queued(RequestState::Queued { eta_seconds: 150 }, "queued (2m 30s remaining)", CommandOutcome::StillQueued)]
#[case::due(RequestState::Queued { eta_seconds: 0 }, "queued (due now)", CommandOutcome::StillQueued)]
#[case::posted(RequestState::Posted { comment_url: Some(URL.into()) }, "posted https://github.com/o/r/issues/1#issuecomment-1", CommandOutcome::Finished)]
#[case::posted_legacy(RequestState::Posted { comment_url: None }, "posted", CommandOutcome::Finished)]
#[case::removed(RequestState::Removed, "removed", CommandOutcome::Finished)]
#[case::removed_unconfirmed(
    RequestState::RemovedUnconfirmed,
    "removed, but it may have been posted",
    CommandOutcome::Finished
)]
#[case::removal_pending(
    RequestState::RemovalPending,
    "removal pending: a post is in progress",
    CommandOutcome::StillQueued
)]
fn completed_and_queued_states_map_to_an_outcome(
    #[case] state: RequestState,
    #[case] line: &str,
    #[case] outcome: CommandOutcome,
) {
    assert_eq!(report(state).expect("classified"), (line.into(), outcome));
}

#[test]
fn an_unknown_identifier_is_undetermined() {
    assert!(matches!(
        report(RequestState::Unknown),
        Err(ClientError::UnknownRequest)
    ));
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

#[tokio::test]
async fn run_dispatches_isdone_to_one_status_request() -> Result<(), ClientError> {
    let directory = tempfile::tempdir()?;
    let socket = directory.path().join("socket");
    let listener = UnixListener::bind(&socket)?;
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await?;
        let mut request = Vec::new();
        stream.read_to_end(&mut request).await?;
        let reply = serde_json::to_vec(&Response::status(RequestState::Removed))?;
        stream.write_all(&reply).await?;
        stream.shutdown().await?;
        Ok::<Request, ClientError>(serde_json::from_slice(&request)?)
    });
    let args = Args {
        socket: Some(socket),
        command: Command::Isdone {
            id: "1a2b3c4d".into(),
        },
    };
    let mut stdout = Vec::new();

    run_with_writer(args, &mut stdout).await?;

    assert_eq!(stdout, b"removed\n");
    let request = server.await.expect("server completes")?;
    assert_eq!(
        request,
        Request::Status {
            id: "1a2b3c4d".into()
        }
    );
    Ok(())
}
