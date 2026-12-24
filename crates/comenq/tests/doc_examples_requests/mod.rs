//! Request-content assertions for the guide's client examples.
//!
//! `assert_requests` checks the two `put` requests (including the `--now`
//! flag), the list/bump/bust/delete sequence, the await identifier, and the
//! default and explicit history limits. `doc_examples_cli.rs` calls it after
//! running each example against the fixture daemon.

use comenq_lib::CommentRequest;
use comenq_lib::protocol::Request;

use crate::doc_examples_support::ENTRY_ID;

/// Assert the target fields of a documented `put` request.
fn assert_comment(request: &CommentRequest, body: &str) {
    assert_eq!(request.owner, "owner");
    assert_eq!(request.repo, "repository");
    assert_eq!(request.pr_number, 123);
    assert_eq!(request.body, body);
}

/// Assert the request contents for an executable example.
pub(super) fn assert_requests(identifier: &str, requests: &[Request]) {
    match identifier {
        "queue-comment" => assert_queue_comment(requests),
        "queue-management" => assert_queue_management(requests),
        "await" | "await-capture" => assert_await(requests),
        "isdone" | "isdone-poll" => assert_status(requests),
        "hist" => assert_hist(requests),
        _ => panic!("no request assertions for example '{identifier}'"),
    }
}

/// Assert both documented `put` requests, including the `--now` flag.
fn assert_queue_comment(requests: &[Request]) {
    match requests {
        [
            Request::Put {
                request: first,
                immediate: false,
            },
            Request::Put {
                request: second,
                immediate: true,
            },
        ] => {
            assert_comment(first, "Please review this change");
            assert_comment(second, "Post as soon as possible");
        }
        other => panic!("unexpected queue-comment requests: {other:?}"),
    }
}

/// Assert the list, bump, bust, and delete requests.
fn assert_queue_management(requests: &[Request]) {
    match requests {
        [
            Request::List,
            Request::Bump { id: bump },
            Request::Bust { id: bust },
            Request::Del { id: del },
        ] => {
            assert_eq!(bump, ENTRY_ID);
            assert_eq!(bust, ENTRY_ID);
            assert_eq!(del, ENTRY_ID);
        }
        other => panic!("unexpected queue-management requests: {other:?}"),
    }
}

/// Assert the await request's identifier.
fn assert_await(requests: &[Request]) {
    match requests {
        [Request::Await { id }] => assert_eq!(id, ENTRY_ID),
        other => panic!("unexpected await requests: {other:?}"),
    }
}

/// Assert the status request's identifier.
fn assert_status(requests: &[Request]) {
    match requests {
        [Request::Status { id }] => assert_eq!(id, ENTRY_ID),
        other => panic!("unexpected status requests: {other:?}"),
    }
}

/// Assert the default and explicit history limits.
fn assert_hist(requests: &[Request]) {
    match requests {
        [
            Request::Hist { limit: None, .. },
            Request::Hist {
                limit: Some(20), ..
            },
            Request::Hist {
                limit: Some(20), ..
            },
        ] => {}
        other => panic!("unexpected hist requests: {other:?}"),
    }
}
