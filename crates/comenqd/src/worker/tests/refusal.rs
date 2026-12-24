//! A request removed during its post is reported by how the attempt ended.
//!
//! They drive the delivery worker against a stand-in GitHub, so the mapping from
//! each HTTP failure to a status is covered end to end.

use super::*;
use crate::worker::delivery::deliver_entry;
use comenq_domain::RequestStatus;
use rstest::rstest;

/// How the fake GitHub treats the one post.
#[derive(Clone, Copy)]
enum Answer {
    Status(u16),
    TooLate,
    Unreachable,
}

/// Only GitHub saying no shows that the comment was not created. Whatever the
/// answer, the attempt is over, so no result may read as still pending.
#[rstest]
#[case::refused(Answer::Status(422), RequestStatus::Removed)]
#[case::server_error(Answer::Status(502), RequestStatus::RemovedUnconfirmed)]
#[case::timeout(Answer::TooLate, RequestStatus::RemovedUnconfirmed)]
#[case::lost_connection(Answer::Unreachable, RequestStatus::RemovedUnconfirmed)]
#[tokio::test]
async fn the_answer_decides_what_a_removed_request_reads_as(
    #[case] answer: Answer,
    #[case] expected: RequestStatus,
) {
    let server = MockServer::start().await;
    let reply = match answer {
        Answer::Status(code) => ResponseTemplate::new(code),
        Answer::TooLate | Answer::Unreachable => {
            ResponseTemplate::new(201).set_delay(Duration::from_secs(5))
        }
    };
    Mock::given(method("POST"))
        .and(path("/repos/o/r/issues/1/comments"))
        .respond_with(
            reply.set_body_json(serde_json::json!({"message": "no", "documentation_url": null})),
        )
        .mount(&server)
        .await;
    let dir = tempdir().expect("tempdir");
    let mut config = Config::from(temp_config(&dir).with_cooldown(0));
    config.github_api_timeout_secs = 1;
    let queue = SharedQueue::open(Arc::new(config)).expect("open queue");
    let put = Request::Put {
        request: CommentRequest {
            owner: "o".into(),
            repo: "r".into(),
            pr_number: 1,
            body: "in flight".into(),
        },
        immediate: true,
    };
    dispatch_request(&queue, put).await;
    let claimed = queue.claim_next_due_domain().await.expect("claim");
    let entry = claimed.expect("due").entry;
    queue.del(entry.id.as_str()).await.expect("del");

    let octocrab = match answer {
        // Nothing listens on port 1, so the connection fails.
        Answer::Unreachable => Arc::new(
            Octocrab::builder()
                .personal_token("t".to_owned())
                .base_uri("http://127.0.0.1:1")
                .expect("uri")
                .build()
                .expect("client"),
        ),
        Answer::Status(_) | Answer::TooLate => octocrab_for(&server).expect("client"),
    };
    let posted = deliver_entry(&queue, &client_pool(octocrab), &entry, queue.config())
        .await
        .expect("deliver");

    assert!(!posted);
    assert_eq!(
        queue.request_state(entry.id.as_str()).await.expect("state"),
        expected
    );
}
