//! A narrow GitHub Actions API, behind a trait so every scenario is testable.
//!
//! The adapter uses `octocrab`'s raw request methods rather than its typed
//! endpoints: the harness needs the dispatch response status (a `204` has no
//! run details), the `retry-after` header, and the exact job fields GitHub
//! reports for a runner. Requests are bounded to three attempts, and only a
//! response that really says "rate limit" is retried.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use thiserror::Error;

mod client;

pub(crate) use client::OctocrabGitHub;

/// The outcome of a workflow dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DispatchOutcome {
    /// GitHub returned the details of the run it created.
    Run {
        /// The run identifier.
        id: u64,
        /// The run's web URL.
        html_url: Option<String>,
    },
    /// GitHub accepted the dispatch without claiming to return details.
    Accepted,
}

/// A workflow run as GitHub reports it.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct WorkflowRun {
    /// The run identifier.
    pub(crate) id: u64,
    /// The run status.
    #[serde(default)]
    pub(crate) status: Option<String>,
    /// The run conclusion.
    pub(crate) conclusion: Option<String>,
    /// The title shown for the run.
    #[serde(default)]
    pub(crate) display_title: Option<String>,
    /// The commit the run executed.
    #[serde(default)]
    pub(crate) head_sha: Option<String>,
    /// The run's web URL.
    #[serde(default)]
    pub(crate) html_url: Option<String>,
}

/// A job as GitHub reports it.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct Job {
    /// The job name.
    pub(crate) name: String,
    /// The job status.
    #[serde(default)]
    pub(crate) status: Option<String>,
    /// The job conclusion.
    pub(crate) conclusion: Option<String>,
    /// The runner assigned to the job.
    pub(crate) runner_name: Option<String>,
    /// The runner group assigned to the job.
    pub(crate) runner_group_name: Option<String>,
    /// The labels the job requested.
    #[serde(default)]
    pub(crate) labels: Vec<String>,
    /// The job's steps.
    #[serde(default)]
    pub(crate) steps: Vec<Step>,
}

impl Job {
    /// Report whether GitHub skipped this job.
    pub(crate) fn is_skipped(&self) -> bool {
        self.conclusion.as_deref() == Some("skipped")
    }

    /// Report whether the job is still waiting for a runner.
    pub(crate) fn is_queued_without_runner(&self) -> bool {
        self.runner_name.as_deref().is_none_or(str::is_empty)
            && matches!(
                self.status.as_deref(),
                None | Some("queued" | "waiting" | "requested" | "pending")
            )
    }
}

/// One step of a job.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct Step {
    /// The step name.
    pub(crate) name: String,
    /// The step conclusion.
    pub(crate) conclusion: Option<String>,
    /// When the step started.
    pub(crate) started_at: Option<DateTime<Utc>>,
    /// When the step completed.
    pub(crate) completed_at: Option<DateTime<Utc>>,
}

/// A workflow artefact.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Artifact {
    /// The artefact identifier.
    pub(crate) id: u64,
    /// The artefact name.
    pub(crate) name: String,
}

/// A pull request as the harness needs it.
#[derive(Debug, Clone)]
pub(crate) struct PullRequest {
    /// The pull request number.
    pub(crate) number: u64,
    /// The pull request state.
    pub(crate) state: String,
    /// The label names.
    pub(crate) labels: Vec<String>,
}

/// One issue comment.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct IssueComment {
    /// The comment identifier.
    pub(crate) id: u64,
    /// The comment author.
    pub(crate) user: CommentUser,
    /// The comment body.
    pub(crate) body: String,
}

/// The author of an issue comment.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct CommentUser {
    /// The author's login.
    pub(crate) login: String,
}

/// A GitHub release as the harness needs it.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Release {
    /// The release identifier.
    pub(crate) id: u64,
    /// Whether the release is a draft.
    #[serde(default)]
    pub(crate) draft: bool,
    /// The release's assets.
    #[serde(default)]
    pub(crate) assets: Vec<ReleaseAsset>,
}

/// One asset attached to a release.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ReleaseAsset {
    /// The asset identifier.
    pub(crate) id: u64,
}

/// The filters for a workflow-run listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RunFilter {
    /// The workflow file name or identifier.
    pub(crate) workflow: String,
    /// The event that created the run.
    pub(crate) event: String,
    /// The branch the run targets.
    pub(crate) branch: String,
}

/// The GitHub operations the scenarios use.
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub(crate) trait GitHubApi: Send + Sync {
    /// Dispatch `workflow` at `git_ref` with `inputs`.
    async fn dispatch_workflow(
        &self,
        workflow: &str,
        git_ref: &str,
        inputs: serde_json::Value,
    ) -> Result<DispatchOutcome, GitHubError>;
    /// Read one run.
    async fn get_run(&self, run_id: u64) -> Result<WorkflowRun, GitHubError>;
    /// List runs matching `filter`, created at or after `created_at`.
    async fn list_runs(
        &self,
        filter: &RunFilter,
        created_at: DateTime<Utc>,
    ) -> Result<Vec<WorkflowRun>, GitHubError>;
    /// List the jobs of a run.
    async fn list_jobs(&self, run_id: u64) -> Result<Vec<Job>, GitHubError>;
    /// List the artefacts of a run.
    async fn list_artifacts(&self, run_id: u64) -> Result<Vec<Artifact>, GitHubError>;
    /// List every release visible to the token, with its assets.
    async fn list_releases(&self) -> Result<Vec<Release>, GitHubError>;
    /// Cancel a run.
    async fn cancel_run(&self, run_id: u64) -> Result<(), GitHubError>;
    /// Read a pull request.
    async fn get_pull_request(&self, number: u64) -> Result<PullRequest, GitHubError>;
    /// List issue comments created at or after `since`.
    async fn list_issue_comments(
        &self,
        number: u64,
        since: DateTime<Utc>,
    ) -> Result<Vec<IssueComment>, GitHubError>;
    /// Delete one issue comment.
    async fn delete_issue_comment(&self, comment_id: u64) -> Result<(), GitHubError>;
}

/// An error from a GitHub API call.
#[derive(Debug, Error)]
pub(crate) enum GitHubError {
    /// GitHub answered with a non-success status.
    #[error("GitHub API {method} {path} returned HTTP {status}: {body}")]
    Http {
        /// The HTTP method.
        method: &'static str,
        /// The request path.
        path: String,
        /// The response status.
        status: u16,
        /// The response body.
        body: String,
    },
    /// The transport itself failed.
    #[error("GitHub API transport error: {0}")]
    Transport(String),
    /// A response body could not be parsed.
    #[error("GitHub API response from {path} could not be parsed: {detail}")]
    Json {
        /// The request path.
        path: String,
        /// The parser's message.
        detail: String,
    },
    /// A rate limit did not clear within the bounded attempts.
    #[error("GitHub API rate limit was not cleared after {attempts} attempts")]
    RateLimited {
        /// The number of attempts made.
        attempts: u32,
    },
    /// GitHub asked for a retry longer than the harness will wait.
    #[error(
        "GitHub asked for a {wait_seconds}-second retry, above the harness's \
         60-second budget"
    )]
    RetryAfterTooLong {
        /// The server-requested wait.
        wait_seconds: u64,
    },
    /// A request exceeded the harness deadline.
    #[error("GitHub API request to {path} timed out")]
    Timeout {
        /// The request path.
        path: String,
    },
    /// A comment listing exceeded the page cap and cannot be trusted as
    /// complete.
    #[error("comment listing for #{number} exceeded {pages} pages")]
    TooManyComments {
        /// The pull request number.
        number: u64,
        /// The page cap.
        pages: u32,
    },
    /// A listing exceeded the page cap and cannot be trusted as complete.
    #[error("{path} exceeded {pages} pages, so the listing is incomplete")]
    TooManyPages {
        /// The request path.
        path: String,
        /// The page cap.
        pages: u32,
    },
    /// A paginated listing did not return the count GitHub advertised.
    #[error(
        "{path} returned {collected} items but GitHub reported {total}; \
         the listing is incomplete"
    )]
    IncompleteListing {
        /// The request path.
        path: String,
        /// The number of items collected.
        collected: u64,
        /// The total GitHub advertised.
        total: u64,
    },
}

#[cfg(test)]
mod tests;
