//! The adapter clock seam.

#![expect(
    clippy::expect_used,
    reason = "test fixtures use expect to state their assumptions"
)]

use std::time::Duration;

use chrono::{TimeZone, Utc};
use http::{HeaderMap, HeaderValue};
use wiremock::MockServer;

use super::request::RawResponse;

fn fixed_now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 6, 10, 30, 0)
        .single()
        .expect("the fixture timestamp is valid")
}

#[tokio::test]
async fn the_retry_wait_uses_the_injected_clock() {
    let server = MockServer::start().await;
    let mut client = super::tests::adapter(&server);
    client.transport.clock = fixed_now;
    let mut headers = HeaderMap::new();
    headers.insert("x-ratelimit-remaining", HeaderValue::from_static("0"));
    let reset = (fixed_now().timestamp() + 90).to_string();
    headers.insert(
        "x-ratelimit-reset",
        HeaderValue::from_str(&reset).expect("a digit string is a valid header value"),
    );
    let response = RawResponse {
        status: 403,
        headers,
        body: String::new(),
    };

    assert_eq!(
        client.transport.retry_wait(&response),
        Some(Duration::from_secs(90))
    );
}
