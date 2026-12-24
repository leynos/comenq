//! One-shot status answers through the real connection handler.

use crate::config::Config;
use crate::listener::{connection::handle_client_with_control, protocol::dispatch_request};
use crate::queue::SharedQueue;
use comenq_lib::{
    CommentRequest,
    protocol::{AwaitEvent, Request, RequestState, Response},
};
use rstest::rstest;
use std::sync::Arc;
use tempfile::TempDir;
use test_support::temp_config;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{Semaphore, watch};

const URL: &str = "https://github.com/o/r/issues/1#issuecomment-1";

fn open(dir: &TempDir) -> anyhow::Result<Arc<SharedQueue>> {
    let config = Config::from(temp_config(dir).with_cooldown(0));
    Ok(SharedQueue::open(Arc::new(config))?)
}

async fn put(queue: &SharedQueue, body: &str) -> anyhow::Result<String> {
    let request = CommentRequest {
        owner: "o".into(),
        repo: "r".into(),
        pr_number: 1,
        body: body.into(),
    };
    let put = Request::Put {
        request,
        immediate: true,
    };
    match dispatch_request(queue, put).await {
        Response::Ok {
            entry: Some(entry), ..
        } => Ok(entry.id),
        other => anyhow::bail!("put failed: {other:?}"),
    }
}

/// Send one request and half-close, as the client does.
async fn send(
    queue: Arc<SharedQueue>,
    request: Request,
    permits: Arc<Semaphore>,
    shutdown: watch::Receiver<()>,
) -> anyhow::Result<BufReader<UnixStream>> {
    let (mut client, server) = UnixStream::pair()?;
    tokio::spawn(handle_client_with_control(server, queue, shutdown, permits));
    client.write_all(&serde_json::to_vec(&request)?).await?;
    client.shutdown().await?;
    Ok(BufReader::new(client))
}

/// Ask over a socket, with no waiter permit to be had.
async fn ask(queue: &Arc<SharedQueue>, id: &str) -> anyhow::Result<Response> {
    let (_shutdown, rx) = watch::channel(());
    let request = Request::Status { id: id.into() };
    let mut client = send(queue.clone(), request, Arc::new(Semaphore::new(0)), rx).await?;
    let mut reply = Vec::new();
    client.read_to_end(&mut reply).await?;
    Ok(serde_json::from_slice(&reply)?)
}

async fn post_next(queue: &SharedQueue) -> anyhow::Result<()> {
    let Some((entry, _)) = queue.next_due().await? else {
        anyhow::bail!("nothing due");
    };
    queue.complete(&entry, "hash", URL).await?;
    Ok(())
}

fn posted() -> RequestState {
    RequestState::Posted {
        comment_url: Some(URL.into()),
    }
}

#[tokio::test]
async fn tells_queued_posted_removed_and_unknown_apart_across_a_restart() {
    let dir = TempDir::new().expect("tempdir");
    let queue = open(&dir).expect("queue");
    let sent = put(&queue, "sent").await.expect("put");
    assert_eq!(
        ask(&queue, &sent).await.expect("ask"),
        Response::status(RequestState::Queued { eta_seconds: 0 })
    );
    post_next(&queue).await.expect("post");
    let removed = put(&queue, "removed").await.expect("put");
    queue.del(&removed).await.expect("del");

    for queue in [queue.clone(), open(&dir).expect("reopened")] {
        for (id, state) in [
            (sent.as_str(), posted()),
            (removed.as_str(), RequestState::Removed),
            ("deadbeef", RequestState::Unknown),
        ] {
            assert_eq!(
                ask(&queue, id).await.expect("ask"),
                Response::status(state),
                "{id}"
            );
        }
    }
}

#[rstest]
#[case::malformed("../badid")]
#[case::short("abc")]
#[tokio::test]
async fn a_malformed_identifier_is_refused(#[case] id: &str) {
    let dir = TempDir::new().expect("tempdir");
    let queue = open(&dir).expect("queue");
    let reply = ask(&queue, id).await.expect("ask");
    assert!(
        matches!(reply, Response::Error { ref message } if message.contains("hexadecimal")),
        "{reply:?}"
    );
}

#[tokio::test]
async fn rapid_polls_leave_waiters_their_places() {
    let dir = TempDir::new().expect("tempdir");
    let queue = open(&dir).expect("queue");
    let id = put(&queue, "wanted").await.expect("put");
    let permits = Arc::new(Semaphore::new(2));
    let (_shutdown, rx) = watch::channel(());
    let mut waiters = Vec::new();
    for _ in 0..2 {
        let request = Request::Await { id: id.clone() };
        let mut waiter = send(queue.clone(), request, permits.clone(), rx.clone())
            .await
            .expect("await");
        let mut line = String::new();
        waiter.read_line(&mut line).await.expect("first frame");
        waiters.push(waiter);
    }

    for _ in 0..200 {
        let request = Request::Status { id: id.clone() };
        let mut poll = send(queue.clone(), request, permits.clone(), rx.clone())
            .await
            .expect("poll");
        let mut reply = Vec::new();
        poll.read_to_end(&mut reply).await.expect("reply");
        assert!(matches!(
            serde_json::from_slice(&reply).expect("response"),
            Response::Ok {
                status: Some(RequestState::Queued { .. }),
                ..
            }
        ));
        assert_eq!(permits.available_permits(), 0);
    }

    post_next(&queue).await.expect("post");
    for mut waiter in waiters {
        let mut frames = String::new();
        waiter.read_to_string(&mut frames).await.expect("frames");
        let last = frames.lines().last().expect("terminal frame");
        assert_eq!(
            serde_json::from_str::<AwaitEvent>(last).expect("event"),
            AwaitEvent::Posted {
                comment_url: URL.into()
            }
        );
    }
}

/// How a post that was in flight when its entry was removed turns out.
#[derive(Clone, Copy)]
enum PostEnd {
    Accepted,
    Refused,
}

#[rstest]
#[case::accepted(PostEnd::Accepted, posted())]
#[case::refused(PostEnd::Refused, RequestState::Removed)]
#[tokio::test]
async fn removing_an_entry_being_posted_is_pending_until_the_attempt_ends(
    #[case] end: PostEnd,
    #[case] state: RequestState,
) {
    let dir = TempDir::new().expect("tempdir");
    let queue = open(&dir).expect("queue");
    let id = put(&queue, "in flight").await.expect("put");
    let claimed = queue.claim_next_due_domain().await.expect("claim");
    let entry = claimed.expect("due").entry;
    queue.del(&id).await.expect("del");

    assert_eq!(
        ask(&queue, &id).await.expect("ask"),
        Response::status(RequestState::RemovalPending)
    );

    match end {
        PostEnd::Accepted => queue
            .complete_entry(&entry, "hash", Some(URL.into()))
            .await
            .expect("complete"),
        PostEnd::Refused => {
            let token = entry.claim_token.as_ref().expect("claimed");
            queue
                .release_claim(&id, token.as_str())
                .await
                .expect("release");
        }
    }
    assert_eq!(
        ask(&queue, &id).await.expect("ask"),
        Response::status(state)
    );
}

#[tokio::test]
async fn after_a_restart_no_post_is_in_flight_so_the_removal_stands() {
    let dir = TempDir::new().expect("tempdir");
    let queue = open(&dir).expect("queue");
    let id = put(&queue, "interrupted").await.expect("put");
    queue.claim_next_due_domain().await.expect("claim");
    queue.del(&id).await.expect("del");

    let reopened = open(&dir).expect("reopened");

    assert_eq!(
        ask(&reopened, &id).await.expect("ask"),
        Response::status(RequestState::Removed)
    );
}

#[tokio::test]
async fn an_unreadable_removal_record_is_not_reported_as_removed() {
    let dir = TempDir::new().expect("tempdir");
    let queue = open(&dir).expect("queue");
    let id = put(&queue, "damaged").await.expect("put");
    queue.del(&id).await.expect("del");
    let record = queue.config().queue_path.join("await-deletions").join(&id);
    assert!(record.is_file(), "{}", record.display());
    std::fs::write(record, b"{").expect("damage");

    let reply = ask(&queue, &id).await.expect("ask");

    assert!(matches!(reply, Response::Error { .. }), "{reply:?}");
}

/// Pruning runs behind `del`, which neither waits for it nor fails with it.
#[rstest]
#[case::prunes(false, 4_096)]
#[case::cannot_prune(true, 4_354)]
#[tokio::test]
async fn del_succeeds_whether_or_not_pruning_does(#[case] broken: bool, #[case] expected: usize) {
    let dir = TempDir::new().expect("tempdir");
    let queue = open(&dir).expect("queue");
    let records = queue.config().queue_path.join("await-deletions");
    for number in 0..4_353 {
        std::fs::write(records.join(format!("{number:08x}")), b"{}").expect("record");
    }
    if broken {
        // Pruning must read history to spare records; a directory cannot be read.
        std::fs::create_dir(queue.config().queue_path.join("history.jsonl")).expect("block");
    }
    let id = put(&queue, "one more").await.expect("put");

    queue.del(&id).await.expect("del");

    let count = || std::fs::read_dir(&records).expect("list").count();
    for _ in 0..200 {
        if !broken && count() == expected {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(count(), expected);
}
