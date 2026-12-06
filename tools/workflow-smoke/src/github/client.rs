//! The `octocrab`-backed adapter and its raw request helpers.

use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use http::header::HeaderName;
use octocrab::Octocrab;
use octocrab::service::middleware::retry::RetryConfig;

use comenq::RepoSlug;

mod request;

use request::{
    ArtifactList, DispatchDetails, JobList, Method, PullRequestResponse, RawResponse, RunList,
    encode, ensure_complete, is_last_page, parse_json,
};

use super::{
    Artifact, DispatchOutcome, GitHubApi, GitHubError, IssueComment, Job, PullRequest, Release,
    RunFilter, WorkflowRun,
};

/// The API version every request asks for.
const API_VERSION: &str = "2022-11-28";
/// The maximum number of rate-limit retries.
const MAX_ATTEMPTS: u32 = 3;
/// The longest retry the harness will wait before giving up.
const MAX_RETRY_WAIT: Duration = Duration::from_secs(60);
/// GitHub's minimum wait for a secondary rate limit with no reset header.
const SECONDARY_LIMIT_WAIT: Duration = Duration::from_secs(60);
/// The deadline for one HTTP request, including its response body.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// The page size used for every list request.
const PAGE_SIZE: usize = 100;
/// The largest number of comment pages a single read follows.
const MAX_COMMENT_PAGES: u32 = 10;
/// The largest number of pages a run, job, or artefact listing follows.
const MAX_LIST_PAGES: u32 = 10;

/// The length of a listing collected so far, as GitHub's count type.
fn len_as_u64<T>(items: &[T]) -> u64 {
    u64::try_from(items.len()).unwrap_or(u64::MAX)
}

/// The real adapter over `octocrab`.
pub(crate) struct OctocrabGitHub {
    client: Octocrab,
    owner: String,
    repo: String,
    request_timeout: Duration,
    max_retry_wait: Duration,
    secondary_limit_wait: Duration,
}

impl OctocrabGitHub {
    /// Build an adapter for `repo`, authenticating with `token`.
    ///
    /// # Errors
    ///
    /// Returns a transport error when the HTTP client cannot be built.
    pub(crate) fn new(token: &str, repo: &RepoSlug) -> Result<Self, GitHubError> {
        let mut builder = Octocrab::builder()
            .personal_token(token.to_owned())
            .add_header(
                HeaderName::from_static("x-github-api-version"),
                API_VERSION.to_owned(),
            );
        builder.add_retry_config(RetryConfig::None);
        let client = builder
            .build()
            .map_err(|error| GitHubError::Transport(error.to_string()))?;
        Ok(Self::with_client(client, repo))
    }

    fn with_client(client: Octocrab, repo: &RepoSlug) -> Self {
        Self {
            client,
            owner: repo.owner().to_owned(),
            repo: repo.repo().to_owned(),
            request_timeout: REQUEST_TIMEOUT,
            max_retry_wait: MAX_RETRY_WAIT,
            secondary_limit_wait: SECONDARY_LIMIT_WAIT,
        }
    }

    #[cfg(test)]
    #[expect(clippy::expect_used, reason = "wiremock URIs are always valid")]
    pub(super) fn for_server(token: &str, repo: &RepoSlug, server: &wiremock::MockServer) -> Self {
        let mut builder = Octocrab::builder()
            .personal_token(token.to_owned())
            .add_header(
                HeaderName::from_static("x-github-api-version"),
                API_VERSION.to_owned(),
            )
            .base_uri(server.uri())
            .expect("mock server URI is valid");
        builder.add_retry_config(RetryConfig::None);
        let client = builder.build().expect("the mock client builds");
        let mut adapter = Self::with_client(client, repo);
        adapter.request_timeout = Duration::from_secs(1);
        adapter.secondary_limit_wait = Duration::ZERO;
        adapter
    }

    async fn get_json<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, GitHubError> {
        let response = self.send(Method::Get, path, None).await?;
        parse_json(path, &response.body)
    }

    async fn send(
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
    fn retry_wait(&self, response: &RawResponse) -> Option<Duration> {
        request::rate_limit_wait(response, Utc::now(), self.secondary_limit_wait)
    }
}

#[async_trait]
impl GitHubApi for OctocrabGitHub {
    async fn dispatch_workflow(
        &self,
        workflow: &str,
        git_ref: &str,
        inputs: serde_json::Value,
    ) -> Result<DispatchOutcome, GitHubError> {
        let path = format!(
            "/repos/{}/{}/actions/workflows/{}/dispatches",
            self.owner,
            self.repo,
            encode(workflow)
        );
        let body = serde_json::json!({
            "ref": git_ref,
            "inputs": inputs,
            "return_run_details": true,
        });
        let response = self.send(Method::Post, &path, Some(&body)).await?;
        if response.status == 204 || response.body.trim().is_empty() {
            return Ok(DispatchOutcome::Accepted);
        }
        let details: DispatchDetails = parse_json(&path, &response.body)?;
        Ok(DispatchOutcome::Run {
            id: details.workflow_run_id,
            html_url: details.html_url,
        })
    }

    async fn get_run(&self, run_id: u64) -> Result<WorkflowRun, GitHubError> {
        let path = format!("/repos/{}/{}/actions/runs/{run_id}", self.owner, self.repo);
        self.get_json(&path).await
    }

    async fn list_runs(
        &self,
        filter: &RunFilter,
        created_at: DateTime<Utc>,
    ) -> Result<Vec<WorkflowRun>, GitHubError> {
        let created = format!(
            ">={}",
            created_at.to_rfc3339_opts(SecondsFormat::Secs, true)
        );
        let base = format!(
            "/repos/{}/{}/actions/workflows/{}/runs?event={}&branch={}&created={}&per_page={PAGE_SIZE}",
            self.owner,
            self.repo,
            encode(&filter.workflow),
            encode(&filter.event),
            encode(&filter.branch),
            encode(&created)
        );
        let mut runs = Vec::new();
        for page in 1..=MAX_LIST_PAGES {
            let path = format!("{base}&page={page}");
            let response: RunList = self.get_json(&path).await?;
            let count = response.workflow_runs.len();
            runs.extend(response.workflow_runs);
            if is_last_page(len_as_u64(&runs), response.total_count, count) {
                ensure_complete(&base, len_as_u64(&runs), response.total_count)?;
                return Ok(runs);
            }
        }
        Err(GitHubError::TooManyPages {
            path: base,
            pages: MAX_LIST_PAGES,
        })
    }

    async fn list_jobs(&self, run_id: u64) -> Result<Vec<Job>, GitHubError> {
        let base = format!(
            "/repos/{}/{}/actions/runs/{run_id}/jobs?per_page={PAGE_SIZE}",
            self.owner, self.repo
        );
        let mut jobs = Vec::new();
        for page in 1..=MAX_LIST_PAGES {
            let path = format!("{base}&page={page}");
            let response: JobList = self.get_json(&path).await?;
            let count = response.jobs.len();
            jobs.extend(response.jobs);
            if is_last_page(len_as_u64(&jobs), response.total_count, count) {
                ensure_complete(&base, len_as_u64(&jobs), response.total_count)?;
                return Ok(jobs);
            }
        }
        Err(GitHubError::TooManyPages {
            path: base,
            pages: MAX_LIST_PAGES,
        })
    }

    async fn list_artifacts(&self, run_id: u64) -> Result<Vec<Artifact>, GitHubError> {
        let base = format!(
            "/repos/{}/{}/actions/runs/{run_id}/artifacts?per_page={PAGE_SIZE}",
            self.owner, self.repo
        );
        let mut artifacts = Vec::new();
        for page in 1..=MAX_LIST_PAGES {
            let path = format!("{base}&page={page}");
            let response: ArtifactList = self.get_json(&path).await?;
            let count = response.artifacts.len();
            artifacts.extend(response.artifacts);
            if is_last_page(len_as_u64(&artifacts), response.total_count, count) {
                ensure_complete(&base, len_as_u64(&artifacts), response.total_count)?;
                return Ok(artifacts);
            }
        }
        Err(GitHubError::TooManyPages {
            path: base,
            pages: MAX_LIST_PAGES,
        })
    }

    async fn list_releases(&self) -> Result<Vec<Release>, GitHubError> {
        let base = format!(
            "/repos/{}/{}/releases?per_page={PAGE_SIZE}",
            self.owner, self.repo
        );
        let mut releases = Vec::new();
        for page in 1..=MAX_LIST_PAGES {
            let path = format!("{base}&page={page}");
            let mut batch: Vec<Release> = self.get_json(&path).await?;
            let count = batch.len();
            releases.append(&mut batch);
            if is_last_page(len_as_u64(&releases), None, count) {
                return Ok(releases);
            }
        }
        Err(GitHubError::TooManyPages {
            path: base,
            pages: MAX_LIST_PAGES,
        })
    }

    async fn cancel_run(&self, run_id: u64) -> Result<(), GitHubError> {
        let path = format!(
            "/repos/{}/{}/actions/runs/{run_id}/cancel",
            self.owner, self.repo
        );
        self.send(Method::Post, &path, None).await?;
        Ok(())
    }

    async fn get_pull_request(&self, number: u64) -> Result<PullRequest, GitHubError> {
        let path = format!("/repos/{}/{}/pulls/{number}", self.owner, self.repo);
        let response: PullRequestResponse = self.get_json(&path).await?;
        Ok(PullRequest {
            number: response.number,
            state: response.state,
            labels: response
                .labels
                .into_iter()
                .map(|label| label.name)
                .collect(),
        })
    }

    async fn list_issue_comments(
        &self,
        number: u64,
        since: DateTime<Utc>,
    ) -> Result<Vec<IssueComment>, GitHubError> {
        let since = since.to_rfc3339_opts(SecondsFormat::Secs, true);
        let mut comments = Vec::new();
        for page in 1..=MAX_COMMENT_PAGES {
            let path = format!(
                "/repos/{}/{}/issues/{number}/comments?since={}&per_page={PAGE_SIZE}&page={page}",
                self.owner,
                self.repo,
                encode(&since)
            );
            let mut batch: Vec<IssueComment> = self.get_json(&path).await?;
            let count = batch.len();
            comments.append(&mut batch);
            if count < PAGE_SIZE {
                return Ok(comments);
            }
        }
        Err(GitHubError::TooManyComments {
            number,
            pages: MAX_COMMENT_PAGES,
        })
    }

    async fn delete_issue_comment(&self, comment_id: u64) -> Result<(), GitHubError> {
        let path = format!(
            "/repos/{}/{}/issues/comments/{comment_id}",
            self.owner, self.repo
        );
        self.send(Method::Delete, &path, None).await?;
        Ok(())
    }
}

#[cfg(test)]
mod rate_limit_tests;
#[cfg(test)]
mod retry_property_tests;
#[cfg(test)]
mod tests;
