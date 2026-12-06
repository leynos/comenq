//! Unit tests for workflow runner declarations and observed-job matching.

#![expect(
    clippy::expect_used,
    reason = "test fixtures use expect to state their assumptions"
)]

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use crate::github::Job;

use super::{DeclaredJob, DeclaredWorkflow, RunnerError, WorkflowSource, verify};

/// The file-system source the declaration tests read fixtures through.
struct FsSource;

impl WorkflowSource for FsSource {
    fn read(&self, path: &Path) -> std::io::Result<String> {
        std::fs::read_to_string(path)
    }
}

const SOURCE: FsSource = FsSource;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the crate lives two levels below the repository root")
        .to_path_buf()
}

fn write_workflow(root: &Path, name: &str, body: &str) -> PathBuf {
    let path = root.join(".github").join("workflows").join(name);
    std::fs::create_dir_all(path.parent().expect("the workflow has a parent"))
        .expect("the workflow directory is created");
    std::fs::write(&path, body).expect("the workflow is written");
    path
}

fn declare(job: &str, labels: &[&str]) -> DeclaredWorkflow {
    DeclaredWorkflow {
        jobs: vec![DeclaredJob {
            name: job.to_owned(),
            labels: labels.iter().map(|label| (*label).to_owned()).collect(),
            conditional: false,
        }],
    }
}

fn observed(job: &str, labels: &[&str], runner: Option<&str>) -> Job {
    Job {
        name: job.to_owned(),
        status: Some("completed".to_owned()),
        conclusion: Some("success".to_owned()),
        runner_name: runner.map(str::to_owned),
        runner_group_name: Some("Default".to_owned()),
        labels: labels.iter().map(|label| (*label).to_owned()).collect(),
        steps: Vec::new(),
    }
}

#[test]
fn loads_a_literal_label() {
    let root = tempfile::tempdir().expect("tempdir");
    let path = write_workflow(
        root.path(),
        "one.yml",
        "jobs:\n  build:\n    runs-on: ubuntu-latest\n",
    );
    let declared =
        DeclaredWorkflow::load(&SOURCE, root.path(), &path).expect("the workflow parses");
    assert_eq!(declared.jobs.len(), 1);
    assert_eq!(declared.jobs.first().expect("one job").name, "build");
    assert_eq!(
        declared.jobs.first().expect("one job").labels,
        BTreeSet::from(["ubuntu-latest".to_owned()])
    );
}

#[test]
fn loads_a_label_sequence() {
    let root = tempfile::tempdir().expect("tempdir");
    let path = write_workflow(
        root.path(),
        "two.yml",
        "jobs:\n  build:\n    runs-on: [self-hosted, linux, x64]\n",
    );
    let declared =
        DeclaredWorkflow::load(&SOURCE, root.path(), &path).expect("the workflow parses");
    assert_eq!(
        declared.jobs.first().expect("one job").labels,
        BTreeSet::from([
            "self-hosted".to_owned(),
            "linux".to_owned(),
            "x64".to_owned()
        ])
    );
}

#[test]
fn rejects_an_expression_runs_on() {
    let root = tempfile::tempdir().expect("tempdir");
    let path = write_workflow(
        root.path(),
        "expr.yml",
        "jobs:\n  build:\n    runs-on: ${{ matrix.os }}\n",
    );
    let error =
        DeclaredWorkflow::load(&SOURCE, root.path(), &path).expect_err("an expression is refused");
    assert!(matches!(error, RunnerError::UnsupportedRunsOn { .. }));
}

#[test]
fn rejects_a_missing_runs_on() {
    let root = tempfile::tempdir().expect("tempdir");
    let path = write_workflow(
        root.path(),
        "missing.yml",
        "jobs:\n  build:\n    steps: []\n",
    );
    let error =
        DeclaredWorkflow::load(&SOURCE, root.path(), &path).expect_err("runs-on is mandatory");
    assert!(matches!(error, RunnerError::MissingRunsOn { .. }));
}

#[test]
fn collects_local_reusable_callees() {
    let root = tempfile::tempdir().expect("tempdir");
    write_workflow(
        root.path(),
        "callee.yml",
        "jobs:\n  metadata:\n    runs-on: ubuntu-latest\n  publish:\n    name: Publish\n    runs-on: ubuntu-latest\n",
    );
    let caller = write_workflow(
        root.path(),
        "caller.yml",
        "jobs:\n  release:\n    uses: ./.github/workflows/callee.yml\n  policy:\n    runs-on: ubuntu-latest\n",
    );
    let declared =
        DeclaredWorkflow::load(&SOURCE, root.path(), &caller).expect("the workflow parses");
    let names: Vec<&str> = declared.jobs.iter().map(|job| job.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["release / metadata", "release / Publish", "policy"]
    );
}

#[test]
fn verify_accepts_declared_labels_and_a_runner() {
    let declared = declare("build", &["ubuntu-latest"]);
    let verification = verify(
        &declared,
        &[observed("build", &["ubuntu-latest"], Some("runner-1"))],
        None,
    )
    .expect("the runner matches");
    assert_eq!(verification.records.len(), 1);
    assert_eq!(
        verification
            .records
            .first()
            .expect("one record")
            .runner_name,
        "runner-1"
    );
}

#[test]
fn verify_separates_skipped_jobs() {
    let declared = declare("publish", &["ubuntu-latest"]);
    let mut skipped = observed("publish", &["ubuntu-latest"], None);
    skipped.conclusion = Some("skipped".to_owned());
    let verification = verify(&declared, &[skipped], None).expect("a skipped job needs no runner");
    assert!(verification.records.is_empty());
    assert_eq!(verification.skipped, vec!["publish".to_owned()]);
}

#[test]
fn verify_rejects_undeclared_labels() {
    let declared = declare("build", &["ubuntu-latest"]);
    let error = verify(
        &declared,
        &[observed(
            "build",
            &["namespace-profile-default"],
            Some("runner-1"),
        )],
        None,
    )
    .expect_err("the labels are not declared");
    match error {
        RunnerError::UndeclaredLabels { job, labels, .. } => {
            assert_eq!(job, "build");
            assert_eq!(labels, vec!["namespace-profile-default".to_owned()]);
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn verify_rejects_labels_borrowed_from_another_job() {
    let declared = DeclaredWorkflow {
        jobs: vec![
            DeclaredJob {
                name: "metadata".to_owned(),
                labels: BTreeSet::from(["ubuntu-latest".to_owned()]),
                conditional: false,
            },
            DeclaredJob {
                name: "build".to_owned(),
                labels: BTreeSet::from(["namespace-profile-default".to_owned()]),
                conditional: false,
            },
        ],
    };
    let observed = observed("build", &["ubuntu-latest"], Some("runner-1"));
    let error = verify(&declared, &[observed], None)
        .expect_err("the labels belong to another job's declaration");
    assert!(matches!(error, RunnerError::UndeclaredLabels { .. }));
}

#[test]
fn verify_matches_a_templated_matrix_job() {
    let declared = DeclaredWorkflow {
        jobs: vec![DeclaredJob {
            name: "release / Build ${{ matrix.bin }} for ${{ matrix.target }}".to_owned(),
            labels: BTreeSet::from(["namespace-profile-default".to_owned()]),
            conditional: false,
        }],
    };
    let observed = observed(
        "release / Build comenq for x86_64-unknown-linux-gnu",
        &["namespace-profile-default"],
        Some("runner-1"),
    );
    verify(&declared, &[observed], None).expect("the matrix job matches its template");
}

#[test]
fn verify_rejects_a_missing_runner_name() {
    let declared = declare("build", &["ubuntu-latest"]);
    let error = verify(
        &declared,
        &[observed("build", &["ubuntu-latest"], None)],
        None,
    )
    .expect_err("a runner name is mandatory");
    assert!(matches!(error, RunnerError::MissingRunnerName { .. }));
}

#[test]
fn verify_enforces_the_expected_label_prefix() {
    let declared = declare("build", &["namespace-profile-default"]);
    verify(
        &declared,
        &[observed(
            "build",
            &["namespace-profile-default"],
            Some("namespace-runner-1"),
        )],
        Some("namespace-profile-"),
    )
    .expect("the prefixed label is accepted");

    let error = verify(
        &declared,
        &[observed(
            "build",
            &["namespace-profile-default"],
            Some("namespace-runner-1"),
        )],
        Some("ubicloud-"),
    )
    .expect_err("the label lacks the configured prefix");
    assert!(matches!(error, RunnerError::LabelPrefix { .. }));
}

#[test]
fn the_real_release_dry_run_workflow_is_understood() {
    let root = repo_root();
    let path = root
        .join(".github")
        .join("workflows")
        .join("release-dry-run.yml");
    let declared =
        DeclaredWorkflow::load(&SOURCE, &root, &path).expect("the repository workflow parses");
    let names: Vec<&str> = declared.jobs.iter().map(|job| job.name.as_str()).collect();
    assert!(names.contains(&"release / metadata"), "{names:?}");
    assert!(
        names.contains(&"release / Publish GitHub release"),
        "{names:?}"
    );
    assert!(names.contains(&"assert-dry-run-policy"), "{names:?}");
    assert!(
        names
            .iter()
            .any(|name| name.starts_with("release / Build ")),
        "{names:?}"
    );
    for job in &declared.jobs {
        assert_eq!(job.labels, BTreeSet::from(["ubuntu-latest".to_owned()]));
    }
}

#[test]
fn verify_accepts_one_prefixed_label_among_several() {
    let labels = ["namespace-profile-default", "linux"];
    let declared = declare("build", &labels);
    verify(
        &declared,
        &[observed("build", &labels, Some("namespace-runner-1"))],
        Some("namespace-profile-"),
    )
    .expect("at least one requested label carries the prefix");
}

#[test]
fn verify_rejects_a_missing_declared_job() {
    let declared = declare("build", &["ubuntu-latest"]);
    let error = verify(&declared, &[], None).expect_err("the declared job never appeared");
    match error {
        RunnerError::MissingDeclaredJob { job } => assert_eq!(job, "build"),
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn a_conditional_declared_job_may_be_absent() {
    let declared = DeclaredWorkflow {
        jobs: vec![DeclaredJob {
            name: "publish".to_owned(),
            labels: BTreeSet::from(["ubuntu-latest".to_owned()]),
            conditional: true,
        }],
    };
    verify(&declared, &[], None).expect("a conditional job may not appear");
}

#[test]
fn a_conditional_reusable_caller_makes_its_callees_conditional() {
    let root = tempfile::tempdir().expect("tempdir");
    write_workflow(
        root.path(),
        "callee.yml",
        "jobs:\n  metadata:\n    runs-on: ubuntu-latest\n",
    );
    let caller = write_workflow(
        root.path(),
        "caller.yml",
        "jobs:\n  release:\n    if: false\n    uses: ./.github/workflows/callee.yml\n",
    );

    let declared =
        DeclaredWorkflow::load(&SOURCE, root.path(), &caller).expect("the workflow parses");

    assert_eq!(declared.jobs.len(), 1);
    assert!(
        declared.jobs[0].conditional,
        "a callee under a conditional caller may be skipped"
    );
}
