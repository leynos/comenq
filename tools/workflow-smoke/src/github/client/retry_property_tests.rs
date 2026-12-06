//! Property tests for the rate-limit retry precedence.

#![expect(
    clippy::expect_used,
    reason = "test fixtures use expect to state their assumptions"
)]

use std::time::Duration;

use chrono::{TimeZone, Utc};
use http::{HeaderMap, HeaderValue};
use proptest::prelude::*;

use super::request::{RawResponse, is_rate_limited, rate_limit_wait, retry_after_delay};

const FALLBACK: Duration = Duration::from_secs(60);

fn base_time() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 6, 10, 30, 0)
        .single()
        .expect("the fixture timestamp is valid")
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn the_wait_is_the_larger_advertised_delay_or_the_fallback(
        status in prop_oneof![Just(200u16), Just(403), Just(429), Just(500)],
        retry_after_seconds in prop::option::of(0u64..=120),
        remaining in prop::option::of(prop_oneof![
            Just("0".to_owned()),
            Just("42".to_owned()),
        ]),
        reset_offset in -100i64..=3600,
        rate_limit_body in any::<bool>(),
    ) {
        let now = base_time();
        let body = if rate_limit_body {
            "API rate limit exceeded"
        } else {
            "forbidden"
        };
        let mut headers = HeaderMap::new();
        if let Some(seconds) = retry_after_seconds {
            let value = HeaderValue::from_str(&seconds.to_string())
                .expect("a digit string is a valid header value");
            headers.insert("retry-after", value);
        }
        if let Some(value) = &remaining {
            let header = HeaderValue::from_str(value)
                .expect("a digit string is a valid header value");
            headers.insert("x-ratelimit-remaining", header);
            let reset = now.timestamp() + reset_offset;
            let header = HeaderValue::from_str(&reset.to_string())
                .expect("a digit string is a valid header value");
            headers.insert("x-ratelimit-reset", header);
        }
        let response = RawResponse {
            status,
            headers,
            body: body.to_owned(),
        };
        let retry_after = retry_after_delay(&response.headers);
        let expected = if is_rate_limited(
            response.status,
            retry_after,
            remaining.as_deref(),
            &response.body,
        ) {
            let reset_wait = (remaining.as_deref() == Some("0")).then(|| {
                Duration::from_secs(
                    u64::try_from(reset_offset.max(0))
                        .expect("a clamped reset offset is non-negative"),
                )
            });
            Some(retry_after.max(reset_wait).unwrap_or(FALLBACK))
        } else {
            None
        };
        prop_assert_eq!(rate_limit_wait(&response, now, FALLBACK), expected);
    }
}
