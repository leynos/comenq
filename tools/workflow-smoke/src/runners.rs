//! Declared and observed runner labels for the workflows a scenario dispatches.
//!
//! The harness reads the same checkout that was dispatched, including local
//! reusable-workflow callees, and compares each job's declared `runs-on`
//! labels with the labels and runner GitHub reports. A job that stays queued
//! without a runner is a runner-availability fault, not a reason to fall back
//! to another runner.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use thiserror::Error;

mod declaration;

pub(crate) use declaration::{DeclaredJob, DeclaredWorkflow};

use crate::github::Job;

/// A source of workflow documents.
///
/// The live harness reads the checkout that was dispatched; tests can supply
/// canned documents. Keeping the file-system call behind this port leaves the
/// declaration parser pure enough to test without a checkout.
pub(crate) trait WorkflowSource {
    /// Read the text of the workflow at `path`.
    ///
    /// # Errors
    ///
    /// Returns the I/O error when the document cannot be read.
    fn read(&self, path: &Path) -> std::io::Result<String>;
}

/// A runner as GitHub reported it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RunnerRecord {
    /// The job name.
    pub(crate) name: String,
    /// The runner's name.
    pub(crate) runner_name: String,
    /// The runner's group.
    pub(crate) runner_group: String,
    /// The labels GitHub reported.
    pub(crate) labels: Vec<String>,
}

/// The result of checking every non-skipped job.
#[derive(Debug, Clone, Default)]
pub(crate) struct RunnerVerification {
    /// The jobs whose runners were checked.
    pub(crate) records: Vec<RunnerRecord>,
    /// The skipped jobs, reported separately.
    pub(crate) skipped: Vec<String>,
}

/// Check observed jobs against the declared workflow.
///
/// # Errors
///
/// Returns a [`RunnerError`] when a job's labels are not declared, a runner
/// name is missing, or a label does not carry the expected prefix.
pub(crate) fn verify(
    declared: &DeclaredWorkflow,
    jobs: &[Job],
    prefix: Option<&str>,
) -> Result<RunnerVerification, RunnerError> {
    let declared_sets = declared_sets(declared);
    let mut verification = RunnerVerification::default();
    for job in jobs {
        if job.is_skipped() {
            verification.skipped.push(job.name.clone());
            continue;
        }
        let Some(declaration) = declaration_for(declared, &job.name) else {
            return Err(RunnerError::UndeclaredLabels {
                job: job.name.clone(),
                labels: job.labels.clone(),
                declared: render_sets(&declared_sets),
            });
        };
        let labels: BTreeSet<String> = job.labels.iter().cloned().collect();
        if labels != declaration.labels {
            return Err(RunnerError::UndeclaredLabels {
                job: job.name.clone(),
                labels: job.labels.clone(),
                declared: render_sets(std::slice::from_ref(&declaration.labels)),
            });
        }
        let runner_name = job
            .runner_name
            .clone()
            .filter(|name| !name.is_empty())
            .ok_or_else(|| RunnerError::MissingRunnerName {
                job: job.name.clone(),
            })?;
        if let Some(prefix) = prefix
            && !labels.iter().any(|label| label.starts_with(prefix))
        {
            return Err(RunnerError::LabelPrefix {
                job: job.name.clone(),
                prefix: prefix.to_owned(),
                requested: job.labels.clone(),
            });
        }
        verification.records.push(RunnerRecord {
            name: job.name.clone(),
            runner_name,
            runner_group: job.runner_group_name.clone().unwrap_or_default(),
            labels: job.labels.clone(),
        });
    }
    require_unconditional_jobs(declared, jobs)?;
    Ok(verification)
}

/// Require every declared non-conditional job to appear in the observed set.
fn require_unconditional_jobs(
    declared: &DeclaredWorkflow,
    jobs: &[Job],
) -> Result<(), RunnerError> {
    for declared_job in &declared.jobs {
        if declared_job.conditional {
            continue;
        }
        let appeared = jobs
            .iter()
            .any(|job| name_matches(&job.name, &declared_job.name));
        if !appeared {
            return Err(RunnerError::MissingDeclaredJob {
                job: declared_job.name.clone(),
            });
        }
    }
    Ok(())
}

fn name_matches(observed: &str, declared: &str) -> bool {
    observed == declared
        || template_prefix(declared).is_some_and(|prefix| observed.starts_with(prefix))
}

fn declared_sets(declared: &DeclaredWorkflow) -> Vec<BTreeSet<String>> {
    declared
        .jobs
        .iter()
        .map(|job| job.labels.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn declaration_for<'a>(declared: &'a DeclaredWorkflow, name: &str) -> Option<&'a DeclaredJob> {
    let mut exact = declared.jobs.iter().filter(|job| job.name == name);
    match (exact.next(), exact.next()) {
        (Some(job), None) => return Some(job),
        (Some(_), Some(_)) => return None,
        (None, _) => {}
    }
    let mut templated = declared
        .jobs
        .iter()
        .filter(|job| template_prefix(&job.name).is_some_and(|prefix| name.starts_with(prefix)));
    match (templated.next(), templated.next()) {
        (Some(job), None) => Some(job),
        _ => None,
    }
}

fn template_prefix(name: &str) -> Option<&str> {
    name.split_once("${{")
        .map(|(prefix, _)| prefix.trim_end())
        .filter(|prefix| !prefix.is_empty())
}

fn render_sets(sets: &[std::collections::BTreeSet<String>]) -> Vec<String> {
    sets.iter()
        .map(|labels| labels.iter().cloned().collect::<Vec<_>>().join(","))
        .collect()
}

/// A runner or workflow-declaration error.
#[derive(Debug, Error)]
pub(crate) enum RunnerError {
    /// A workflow file could not be read.
    #[error("could not read workflow {path}: {source}")]
    Read {
        /// The file.
        path: PathBuf,
        /// The I/O error.
        source: std::io::Error,
    },
    /// A workflow file could not be parsed.
    #[error("could not parse workflow {path}: {source}")]
    Parse {
        /// The file.
        path: PathBuf,
        /// The YAML error.
        source: serde_yaml::Error,
    },
    /// A workflow declares no jobs.
    #[error("workflow {path} declares no jobs")]
    NoJobs {
        /// The file.
        path: PathBuf,
    },
    /// A job key is not a string.
    #[error("workflow {path} has a non-string job key")]
    NonStringJob {
        /// The file.
        path: PathBuf,
    },
    /// A job has no `runs-on`.
    #[error("job {job} declares no runs-on")]
    MissingRunsOn {
        /// The job name.
        job: String,
    },
    /// A job's `runs-on` is not a literal label set.
    #[error("job {job} has a non-literal runs-on: {value}")]
    UnsupportedRunsOn {
        /// The job name.
        job: String,
        /// The offending value.
        value: String,
    },
    /// A job's `runs-on` resolves to no labels.
    #[error("job {job} declares an empty runs-on")]
    EmptyRunsOn {
        /// The job name.
        job: String,
    },
    /// An observed job requested labels no declared job requests.
    #[error(
        "job {job} ran on labels {labels:?}, which no declared job requests; declared sets: {declared:?}"
    )]
    UndeclaredLabels {
        /// The job name.
        job: String,
        /// The observed labels.
        labels: Vec<String>,
        /// The declared label sets.
        declared: Vec<String>,
    },
    /// A job completed without a runner name.
    #[error("job {job} has no runner name, so the runner cannot be verified")]
    MissingRunnerName {
        /// The job name.
        job: String,
    },
    /// No requested label carries the required prefix.
    #[error("job {job} requested labels {requested:?}, none of which starts with {prefix:?}")]
    LabelPrefix {
        /// The job name.
        job: String,
        /// The required prefix.
        prefix: String,
        /// The requested labels.
        requested: Vec<String>,
    },
    /// A declared non-conditional job did not appear in the run.
    #[error("the declared job {job:?} did not appear in the run")]
    MissingDeclaredJob {
        /// The job name.
        job: String,
    },
}

#[cfg(test)]
mod tests;
