//! Raw request helpers and response envelopes for the GitHub adapter.

use std::{fmt::Write as _, time::Duration};

use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::github::{Artifact, Job, WorkflowRun};

/// The HTTP methods the adapter sends.
#[derive(Debug, Clone, Copy)]
pub(super) enum Method {
    Get,
    Post,
    Delete,
}

impl Method {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Delete => "DELETE",
        }
    }
}

/// A raw response kept alongside its status and headers.
pub(super) struct RawResponse {
    pub(super) status: u16,
    pub(super) headers: http::HeaderMap,
    pub(super) body: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct DispatchDetails {
    pub(super) workflow_run_id: u64,
    #[serde(default)]
    pub(super) html_url: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct RunList {
    /// The total number of runs matching the filters.
    #[serde(default)]
    pub(super) total_count: Option<u64>,
    pub(super) workflow_runs: Vec<WorkflowRun>,
}

#[derive(Debug, Deserialize)]
pub(super) struct JobList {
    /// The total number of jobs in the run.
    #[serde(default)]
    pub(super) total_count: Option<u64>,
    pub(super) jobs: Vec<Job>,
}

#[derive(Debug, Deserialize)]
pub(super) struct ArtifactList {
    /// The total number of artefacts in the run.
    #[serde(default)]
    pub(super) total_count: Option<u64>,
    /// The page of artefacts. The field is required: a response that omits it
    /// is malformed, not an empty listing.
    pub(super) artifacts: Vec<Artifact>,
}

#[derive(Debug, Deserialize)]
pub(super) struct PullRequestResponse {
    pub(super) number: u64,
    pub(super) state: String,
    #[serde(default)]
    pub(super) labels: Vec<Label>,
}

#[derive(Debug, Deserialize)]
pub(super) struct Label {
    pub(super) name: String,
}

pub(super) fn parse_json<T: serde::de::DeserializeOwned>(
    path: &str,
    body: &str,
) -> Result<T, crate::github::GitHubError> {
    serde_json::from_str(body).map_err(|error| crate::github::GitHubError::Json {
        path: path.to_owned(),
        detail: error.to_string(),
    })
}

pub(super) fn retry_after_delay(headers: &http::HeaderMap) -> Option<Duration> {
    headers
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}

pub(super) fn parse_reset_delay(value: &str, now: DateTime<Utc>) -> Option<Duration> {
    let reset = value.trim().parse::<i64>().ok()?;
    let seconds = reset.saturating_sub(now.timestamp()).max(0);
    u64::try_from(seconds).ok().map(Duration::from_secs)
}

pub(super) fn is_rate_limited(
    status: u16,
    retry_after: Option<Duration>,
    remaining: Option<&str>,
    body: &str,
) -> bool {
    if status != 403 && status != 429 {
        return false;
    }
    status == 429
        || retry_after.is_some()
        || remaining == Some("0")
        || body.to_ascii_lowercase().contains("rate limit")
}

/// Return the wait a rate-limited response asks for, if it is one.
///
/// The `Retry-After` and a primary-limit reset are both honoured; the larger
/// wins. The reset is used only when the remaining count is exhausted. With
/// neither header present, the caller's fallback applies.
pub(super) fn rate_limit_wait(
    response: &RawResponse,
    now: DateTime<Utc>,
    fallback: Duration,
) -> Option<Duration> {
    let retry_after = retry_after_delay(&response.headers);
    let remaining = response
        .headers
        .get("x-ratelimit-remaining")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    if !is_rate_limited(
        response.status,
        retry_after,
        remaining.as_deref(),
        &response.body,
    ) {
        return None;
    }
    let reset_wait = if remaining.as_deref() == Some("0") {
        response
            .headers
            .get("x-ratelimit-reset")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| parse_reset_delay(value, now))
    } else {
        None
    };
    Some(retry_after.max(reset_wait).unwrap_or(fallback))
}

/// Report whether a listing page is the last one.
///
/// GitHub omits `total_count` from some older responses; in that case a short
/// page is the only signal that the listing ended.
pub(super) fn is_last_page(collected: u64, total: Option<u64>, page_len: usize) -> bool {
    match total {
        Some(total) => collected >= total,
        None => page_len < super::PAGE_SIZE,
    }
}

/// Check that a paginated listing returned everything GitHub advertised.
pub(super) fn ensure_complete(
    path: &str,
    collected: u64,
    total: Option<u64>,
) -> Result<(), crate::github::GitHubError> {
    match total {
        Some(total) if total != collected => Err(crate::github::GitHubError::IncompleteListing {
            path: path.to_owned(),
            collected,
            total,
        }),
        _ => Ok(()),
    }
}

pub(super) fn encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(char::from(byte));
            }
            _ => {
                let _ = write!(encoded, "%{byte:02X}");
            }
        }
    }
    encoded
}

/// A GitHub listing page that advertises how many items exist in total.
pub(super) trait CountedPage {
    /// The item carried by the page.
    type Item;

    /// The total count GitHub reported, when it did.
    fn total_count(&self) -> Option<u64>;
    /// Take the page's items.
    fn into_items(self) -> Vec<Self::Item>;
    /// The total count, by shared reference.
    fn total_ref(&self) -> Option<u64> {
        self.total_count()
    }
}

impl CountedPage for RunList {
    type Item = WorkflowRun;

    fn total_count(&self) -> Option<u64> {
        self.total_count
    }

    fn into_items(self) -> Vec<WorkflowRun> {
        self.workflow_runs
    }
}

impl CountedPage for JobList {
    type Item = Job;

    fn total_count(&self) -> Option<u64> {
        self.total_count
    }

    fn into_items(self) -> Vec<Job> {
        self.jobs
    }
}

impl CountedPage for ArtifactList {
    type Item = Artifact;

    fn total_count(&self) -> Option<u64> {
        self.total_count
    }

    fn into_items(self) -> Vec<Artifact> {
        self.artifacts
    }
}
