//! Doubt left by one attempt outlives it.

use super::*;

/// Claim the next entry and end the attempt without a post.
async fn attempt(queue: &SharedQueue, refused: bool) -> anyhow::Result<()> {
    let due = queue.claim_next_due_domain().await?;
    let Some(entry) = due.map(|due| due.entry) else {
        anyhow::bail!("nothing due");
    };
    let token = entry
        .claim_token
        .as_ref()
        .map_or("", |token| token.as_str());
    queue
        .release_attempt(entry.id.as_str(), token, refused)
        .await?;
    Ok(())
}

/// How an attempt's outcome was left open before the entry was removed.
#[derive(Clone, Copy)]
enum LeftOpen {
    NoAnswer,
    Restart,
}

/// The entry waited for a retry, and GitHub may already hold the comment.
#[rstest]
#[case::no_answer(LeftOpen::NoAnswer)]
#[case::restart(LeftOpen::Restart)]
#[tokio::test]
async fn removing_after_an_open_attempt_stays_in_doubt(#[case] how: LeftOpen) {
    let dir = TempDir::new().expect("tempdir");
    let mut queue = open(&dir).expect("queue");
    let id = put(&queue, "retrying").await.expect("put");
    match how {
        LeftOpen::NoAnswer => attempt(&queue, false).await.expect("attempt"),
        LeftOpen::Restart => {
            queue.claim_next_due_domain().await.expect("claim");
            queue = open(&dir).expect("reopened");
        }
    }

    queue.del(&id).await.expect("del");

    assert_eq!(
        ask(&queue, &id).await.expect("ask"),
        Response::status(RequestState::RemovedUnconfirmed)
    );
}

/// A refusal speaks only for its own attempt.
#[rstest]
#[case::removed_after_both(false)]
#[case::removed_during_the_second(true)]
#[tokio::test]
async fn a_later_refusal_does_not_settle_an_earlier_attempt(#[case] during: bool) {
    let dir = TempDir::new().expect("tempdir");
    let queue = open(&dir).expect("queue");
    let id = put(&queue, "twice").await.expect("put");
    attempt(&queue, false).await.expect("first");

    if during {
        let due = queue.claim_next_due_domain().await.expect("claim");
        let entry = due.expect("due").entry;
        queue.del(&id).await.expect("del");
        let token = entry.claim_token.expect("claimed");
        queue
            .release_claim(&id, token.as_str())
            .await
            .expect("refuse");
    } else {
        attempt(&queue, true).await.expect("second");
        queue.del(&id).await.expect("del");
    }

    assert_eq!(
        ask(&queue, &id).await.expect("ask"),
        Response::status(RequestState::RemovedUnconfirmed)
    );
}

/// The same comment queued again in the same second reuses the identifier.
#[tokio::test]
async fn a_fresh_put_under_a_reused_identifier_starts_without_doubt() {
    let dir = TempDir::new().expect("tempdir");
    let config = Config::from(temp_config(&dir).with_cooldown(0));
    let queue =
        SharedQueue::open_with_clock(Arc::new(config), Arc::new(At(12_345))).expect("queue");
    let id = put(&queue, "again").await.expect("put");
    attempt(&queue, false).await.expect("attempt");
    queue.del(&id).await.expect("del");

    assert_eq!(put(&queue, "again").await.expect("put again"), id);
    queue.del(&id).await.expect("del again");

    assert_eq!(
        ask(&queue, &id).await.expect("ask"),
        Response::status(RequestState::Removed)
    );
}

/// A bad record must not strand the entry it happens to share a name with.
#[tokio::test]
async fn a_refused_post_is_retried_despite_an_unreadable_removal_record() {
    let dir = TempDir::new().expect("tempdir");
    let queue = open(&dir).expect("queue");
    let id = put(&queue, "blocked").await.expect("put");
    let record = queue.config().queue_path.join("await-deletions").join(&id);
    std::fs::write(record, b"{").expect("damage");

    attempt(&queue, true).await.expect("release");

    let due = queue.claim_next_due_domain().await.expect("claim");
    assert_eq!(due.expect("due again").entry.id.as_str(), id);
}
