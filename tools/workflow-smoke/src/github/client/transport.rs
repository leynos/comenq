//! Transport, request deadlines, and the bounded rate-limit retry policy.

use std::time::Duration;

use chrono::{DateTime, Utc};
use octocrab::Octocrab;

use crate::github::GitHubError;

use super::request::{Method, RawResponse, parse_json, rate_limit_wait};

/// The maximum number of rate-limit retries.
const MAX_ATTEMPTS: u32 = 3;
/// The longest retry the harness will wait before giving up.
const MAX_RETRY_WAIT: Duration = Duration::from_secs(60);
/// GitHub's minimum wait for a secondary rate limit with no reset header.
const SECONDARY_LIMIT_WAIT: Duration = Duration::from_secs(60);
/// The deadline for one HTTP request, including its response body.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The raw HTTP client, its deadlines, and its retry policy.
pub(super) struct Transport {
    client: Octocrab,
    pub(super) request_timeout: Duration,
    pub(super) secondary_limit_wait: Duration,
    max_retry_wait: Duration,
    pub(super) clock: fn() -> DateTime<Utc>,
}

impl Transport {
    pub(super) fn new(client: Octocrab) -> Self {
        Self {
            client,
            request_timeout: REQUEST_TIMEOUT,
            secondary_limit_wait: SECONDARY_LIMIT_WAIT,
            max_retry_wait: MAX_RETRY_WAIT,
            clock: Utc::now,
        }
    }

    pub(super) async fn get_json<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
    ) -> Result<T, GitHubError> {
        let response = self.send(Method::Get, path, None).await?;
        parse_json(path, &response.body)
    }

    pub(super) async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<RawResponse, GitHubError> {
        let mut attempt = 0u32;
        loop {
            let response = self.exchange(method, path, body).await?;
            if let Some(wait) = self.retry_wait(&response) {
                if wait > self.max_retry_wait {
                    return Err(GitHubError::RetryAfterTooLong {
                        wait_seconds: wait.as_secs(),
                    });
                }
                if attempt + 1 >= MAX_ATTEMPTS {
                    return Err(GitHubError::RateLimited {
                        attempts: MAX_ATTEMPTS,
                    });
                }
                tokio::time::sleep(wait).await;
                attempt += 1;
                continue;
            }
            if !(200..300).contains(&response.status) {
                return Err(GitHubError::Http {
                    method: method.name(),
                    path: path.to_owned(),
                    status: response.status,
                    body: response.body,
                });
            }
            return Ok(response);
        }
    }

    /// Perform one request and read its body, each under the request deadline.
    async fn exchange(
        &self,
        method: Method,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<RawResponse, GitHubError> {
        let deadline = tokio::time::Instant::now() + self.request_timeout;
        let response = tokio::time::timeout_at(deadline, async {
            match method {
                Method::Get => self.client._get(path.to_owned()).await,
                Method::Post => self.client._post(path.to_owned(), body).await,
                Method::Delete => {
                    self.client
                        ._delete(path.to_owned(), None::<&serde_json::Value>)
                        .await
                }
            }
        })
        .await
        .map_err(|_| GitHubError::Timeout {
            path: path.to_owned(),
        })?
        .map_err(|error| GitHubError::Transport(error.to_string()))?;
        let headers = response.headers().clone();
        let status = response.status().as_u16();
        let body_text = tokio::time::timeout_at(deadline, self.client.body_to_string(response))
            .await
            .map_err(|_| GitHubError::Timeout {
                path: path.to_owned(),
            })?
            .map_err(|error| GitHubError::Transport(error.to_string()))?;
        Ok(RawResponse {
            status,
            headers,
            body: body_text,
        })
    }

    /// Return the wait a rate-limited response asks for, if it is one.
    pub(super) fn retry_wait(&self, response: &RawResponse) -> Option<Duration> {
        rate_limit_wait(response, (self.clock)(), self.secondary_limit_wait)
    }
}
