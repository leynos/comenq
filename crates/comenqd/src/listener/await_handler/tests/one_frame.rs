//! A client that reads one await frame and leaves, as `comenq isdone` does.

use super::*;

#[tokio::test]
async fn reading_one_frame_then_disconnecting_leaves_the_queue_unchanged() {
    let dir = TempDir::new().expect("tempdir");
    let queue = queue(&dir).expect("queue");
    let id = put(&queue).await.expect("put");
    let before = queue.list().await.expect("list before");
    let (_shutdown, rx) = watch::channel(());
    let (mut client_stream, mut server) = UnixStream::pair().expect("pair");
    client_stream.shutdown().await.expect("half-close");
    let task_queue = queue.clone();
    let task_id = id.clone();
    let task = tokio::spawn(async move {
        await_entry(
            &mut server,
            &task_queue,
            &task_id,
            rx,
            Duration::from_millis(50),
        )
        .await
    });
    let mut client = BufReader::new(client_stream);

    assert!(matches!(
        frame(&mut client).await.expect("first frame"),
        AwaitEvent::Waiting { .. }
    ));
    drop(client);

    assert_eq!(task.await.expect("join"), "client_gone");
    let after = queue.list().await.expect("list after");
    assert_eq!((before.len(), after.len()), (1, 1));
    assert!(matches!(
        queue.resolve_await(&id, None).await.expect("still queued"),
        AwaitOutcome::Pending { .. }
    ));
}
