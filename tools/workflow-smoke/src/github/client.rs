//! The `octocrab`-backed adapter: endpoint mapping over a transport.

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use http::header::HeaderName;
use octocrab::Octocrab;
use octocrab::service::middleware::retry::RetryConfig;

use comenq::RepoSlug;

mod pages;
mod request;
mod transport;

use pages::PAGE_SIZE;
use request::{
    ArtifactList, DispatchDetails, JobList, Method, PullRequestResponse, RunList, encode,
    parse_json,
};
use transport::Transport;

use super::{
    Artifact, DispatchOutcome, GitHubApi, GitHubError, IssueComment, Job, PullRequest, Release,
    RunFilter, WorkflowRun,
};

/// The API version every request asks for.
const API_VERSION: &str = "2022-11-28";

/// The real adapter over `octocrab`.
pub(crate) struct OctocrabGitHub {
    transport: Transport,
    owner: String,
    repo: String,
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
            transport: Transport::new(client),
            owner: repo.owner().to_owned(),
            repo: repo.repo().to_owned(),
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
        adapter.transport.request_timeout = std::time::Duration::from_secs(1);
        adapter.transport.secondary_limit_wait = std::time::Duration::ZERO;
        adapter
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
        let response = self
            .transport
            .send(Method::Post, &path, Some(&body))
            .await?;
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
        self.transport.get_json(&path).await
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
        self.transport.paged::<RunList>(&base).await
    }

    async fn list_jobs(&self, run_id: u64) -> Result<Vec<Job>, GitHubError> {
        let base = format!(
            "/repos/{}/{}/actions/runs/{run_id}/jobs?per_page={PAGE_SIZE}",
            self.owner, self.repo
        );
        self.transport.paged::<JobList>(&base).await
    }

    async fn list_artifacts(&self, run_id: u64) -> Result<Vec<Artifact>, GitHubError> {
        let base = format!(
            "/repos/{}/{}/actions/runs/{run_id}/artifacts?per_page={PAGE_SIZE}",
            self.owner, self.repo
        );
        self.transport.paged::<ArtifactList>(&base).await
    }

    async fn list_releases(&self) -> Result<Vec<Release>, GitHubError> {
        let base = format!(
            "/repos/{}/{}/releases?per_page={PAGE_SIZE}",
            self.owner, self.repo
        );
        self.transport.paged_array(&base).await
    }

    async fn cancel_run(&self, run_id: u64) -> Result<(), GitHubError> {
        let path = format!(
            "/repos/{}/{}/actions/runs/{run_id}/cancel",
            self.owner, self.repo
        );
        self.transport.send(Method::Post, &path, None).await?;
        Ok(())
    }

    async fn get_pull_request(&self, number: u64) -> Result<PullRequest, GitHubError> {
        let path = format!("/repos/{}/{}/pulls/{number}", self.owner, self.repo);
        let response: PullRequestResponse = self.transport.get_json(&path).await?;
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
        let base = format!(
            "/repos/{}/{}/issues/{number}/comments?since={}&per_page={PAGE_SIZE}",
            self.owner,
            self.repo,
            encode(&since)
        );
        self.transport.paged_array(&base).await
    }

    async fn delete_issue_comment(&self, comment_id: u64) -> Result<(), GitHubError> {
        let path = format!(
            "/repos/{}/{}/issues/comments/{comment_id}",
            self.owner, self.repo
        );
        self.transport.send(Method::Delete, &path, None).await?;
        Ok(())
    }
}

#[cfg(test)]
mod clock_tests;
#[cfg(test)]
mod rate_limit_tests;
#[cfg(test)]
mod retry_property_tests;
#[cfg(test)]
mod tests;
