//! Revision-source seam tests.

use std::{fs, path::Path, process::Command};

use super::{GitRevision, RevisionSource};

struct Fixed(Option<String>);

impl RevisionSource for Fixed {
    fn local_revision(&self, _root: &Path) -> Option<String> {
        self.0.clone()
    }
}

#[test]
fn a_substitute_source_supplies_the_revision() {
    let source = Fixed(Some("abc123".to_owned()));

    assert_eq!(
        source.local_revision(Path::new(".")),
        Some("abc123".to_owned())
    );
}

#[expect(clippy::expect_used, reason = "test fixtures state their assumptions")]
#[test]
fn the_git_source_reads_a_real_checkout() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    run(root, &["init", "-q"]);
    fs::write(root.join("file"), "content").expect("the fixture file is written");
    run(root, &["add", "."]);
    run(
        root,
        &[
            "-c",
            "user.name=Smoke Test",
            "-c",
            "user.email=smoke@example.test",
            "commit",
            "-q",
            "-m",
            "fixture",
        ],
    );

    let revision = GitRevision
        .local_revision(root)
        .expect("the checkout has a HEAD commit");

    assert_eq!(revision.len(), 40, "unexpected revision: {revision}");
}

#[expect(clippy::expect_used, reason = "test fixtures state their assumptions")]
fn run(root: &Path, arguments: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(arguments)
        .status()
        .expect("git runs");
    assert!(status.success(), "git {arguments:?} failed");
}
