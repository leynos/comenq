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

use serde_yaml::Value;
use thiserror::Error;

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

/// A declared job and the labels it requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeclaredJob {
    /// The job name, prefixed with its caller for a reusable-workflow job.
    pub(crate) name: String,
    /// The runner labels the job requests.
    pub(crate) labels: BTreeSet<String>,
}

/// The jobs a workflow declares, including local reusable callees.
#[derive(Debug, Clone, Default)]
pub(crate) struct DeclaredWorkflow {
    /// The declared jobs.
    pub(crate) jobs: Vec<DeclaredJob>,
}

impl DeclaredWorkflow {
    /// Load `workflow` and every local reusable workflow it calls.
    ///
    /// # Errors
    ///
    /// Returns a [`RunnerError`] when a file cannot be read or parsed, a job
    /// has no literal `runs-on`, or a local callee is missing.
    pub(crate) fn load(
        source: &dyn WorkflowSource,
        root: &Path,
        workflow: &Path,
    ) -> Result<Self, RunnerError> {
        let loader = Loader { source, root };
        let mut declared = Self::default();
        loader.collect(&mut declared, workflow, "")?;
        Ok(declared)
    }
}

/// Reads one checkout's workflow tree, following local reusable callees.
struct Loader<'a> {
    /// The workflow document source.
    source: &'a dyn WorkflowSource,
    /// The checkout root that local callee paths resolve against.
    root: &'a Path,
}

impl Loader<'_> {
    fn collect(
        &self,
        declared: &mut DeclaredWorkflow,
        path: &Path,
        prefix: &str,
    ) -> Result<(), RunnerError> {
        let text = self.source.read(path).map_err(|source| RunnerError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let document: Value = serde_yaml::from_str(&text).map_err(|source| RunnerError::Parse {
            path: path.to_path_buf(),
            source,
        })?;
        let jobs = document
            .get("jobs")
            .and_then(Value::as_mapping)
            .ok_or_else(|| RunnerError::NoJobs {
                path: path.to_path_buf(),
            })?;
        for (key, job) in jobs {
            let Some(job_id) = key.as_str() else {
                return Err(RunnerError::NonStringJob {
                    path: path.to_path_buf(),
                });
            };
            let name = job.get("name").and_then(Value::as_str).unwrap_or(job_id);
            let full_name = qualify(prefix, name);
            if let Some(uses) = job.get("uses").and_then(Value::as_str) {
                if let Some(relative) = uses.strip_prefix("./") {
                    let callee = self.root.join(relative);
                    self.collect(declared, &callee, &full_name)?;
                }
                continue;
            }
            let labels =
                parse_runs_on(job.get("runs-on")).map_err(|error| error.into_runner(&full_name))?;
            declared.jobs.push(DeclaredJob {
                name: full_name,
                labels,
            });
        }
        Ok(())
    }
}

fn qualify(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix} / {name}")
    }
}

enum LabelError {
    Missing,
    Unsupported(String),
    Empty,
}

impl LabelError {
    fn into_runner(self, job: &str) -> RunnerError {
        match self {
            Self::Missing => RunnerError::MissingRunsOn {
                job: job.to_owned(),
            },
            Self::Unsupported(value) => RunnerError::UnsupportedRunsOn {
                job: job.to_owned(),
                value,
            },
            Self::Empty => RunnerError::EmptyRunsOn {
                job: job.to_owned(),
            },
        }
    }
}

fn parse_runs_on(value: Option<&Value>) -> Result<BTreeSet<String>, LabelError> {
    let value = value.ok_or(LabelError::Missing)?;
    let labels: BTreeSet<String> = match value {
        Value::String(label) => one_label(label)?,
        Value::Sequence(items) => {
            let mut labels = BTreeSet::new();
            for item in items {
                let label = item
                    .as_str()
                    .ok_or_else(|| LabelError::Unsupported(format!("{item:?}")))?;
                labels.extend(one_label(label)?);
            }
            labels
        }
        other => return Err(LabelError::Unsupported(format!("{other:?}"))),
    };
    if labels.is_empty() {
        return Err(LabelError::Empty);
    }
    Ok(labels)
}

fn one_label(label: &str) -> Result<BTreeSet<String>, LabelError> {
    if label.contains("${{") {
        return Err(LabelError::Unsupported(label.to_owned()));
    }
    Ok(BTreeSet::from([label.to_owned()]))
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
        let offending = offending_labels(&labels, prefix);
        if !offending.is_empty() {
            return Err(RunnerError::LabelPrefix {
                job: job.name.clone(),
                prefix: prefix.unwrap_or_default().to_owned(),
                offending,
            });
        }
        verification.records.push(RunnerRecord {
            name: job.name.clone(),
            runner_name,
            runner_group: job.runner_group_name.clone().unwrap_or_default(),
            labels: job.labels.clone(),
        });
    }
    Ok(verification)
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

fn offending_labels(labels: &BTreeSet<String>, prefix: Option<&str>) -> Vec<String> {
    let Some(prefix) = prefix else {
        return Vec::new();
    };
    labels
        .iter()
        .filter(|label| !label.starts_with(prefix))
        .cloned()
        .collect()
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
    /// A label does not carry the required prefix.
    #[error("job {job} ran on labels {offending:?}, which do not start with {prefix:?}")]
    LabelPrefix {
        /// The job name.
        job: String,
        /// The required prefix.
        prefix: String,
        /// The offending labels.
        offending: Vec<String>,
    },
}

#[cfg(test)]
mod tests;
