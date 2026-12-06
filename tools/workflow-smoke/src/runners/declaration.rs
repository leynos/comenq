//! Declared workflow documents and their literal runner labels.
//!
//! The parser follows local reusable-workflow callees and keeps the caller's
//! prefix on each callee job name, so an observed name can be matched to the
//! YAML that produced it.

use std::{collections::BTreeSet, path::Path};

use serde_yaml::Value;

use crate::runners::WorkflowSource;

use super::RunnerError;

/// A declared job and the labels it requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeclaredJob {
    /// The job name, prefixed with its caller for a reusable-workflow job.
    pub(crate) name: String,
    /// The runner labels the job requests.
    pub(crate) labels: BTreeSet<String>,
    /// Whether the job is conditional and may legitimately not appear.
    pub(crate) conditional: bool,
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
        loader.collect(
            &mut declared,
            workflow,
            Branch {
                prefix: "",
                conditional: false,
            },
        )?;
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

/// One branch of the reusable-workflow tree.
struct Branch<'a> {
    /// The caller's job-name prefix.
    prefix: &'a str,
    /// Whether a caller in this branch is conditional.
    conditional: bool,
}

impl Loader<'_> {
    fn collect(
        &self,
        declared: &mut DeclaredWorkflow,
        path: &Path,
        branch: Branch<'_>,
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
            let full_name = qualify(branch.prefix, name);
            let conditional = branch.conditional || job.get("if").is_some();
            if let Some(uses) = job.get("uses").and_then(Value::as_str) {
                if let Some(relative) = uses.strip_prefix("./") {
                    let callee = self.root.join(relative);
                    self.collect(
                        declared,
                        &callee,
                        Branch {
                            prefix: &full_name,
                            conditional,
                        },
                    )?;
                }
                continue;
            }
            let labels =
                parse_runs_on(job.get("runs-on")).map_err(|error| error.into_runner(&full_name))?;
            declared.jobs.push(DeclaredJob {
                name: full_name,
                labels,
                conditional,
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
