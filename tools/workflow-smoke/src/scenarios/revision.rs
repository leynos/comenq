//! The checkout revision that runner evidence must be bound to.
//!
//! The process call lives behind this port so tests can substitute a fixed
//! revision without running `git`, and the composition root chooses the real
//! source once.

use std::path::Path;

/// A source of the local checkout's HEAD revision.
pub(crate) trait RevisionSource {
    /// Read the checkout's HEAD commit, when it can be read.
    fn local_revision(&self, root: &Path) -> Option<String>;

    /// Report whether the tracked workflow files match HEAD.
    fn workflows_are_clean(&self, root: &Path) -> bool;
}

/// The git-backed revision source used by the live harness.
pub(crate) struct GitRevision;

impl RevisionSource for GitRevision {
    fn local_revision(&self, root: &Path) -> Option<String> {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["rev-parse", "HEAD"])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let revision = String::from_utf8(output.stdout).ok()?;
        let revision = revision.trim();
        (!revision.is_empty()).then(|| revision.to_owned())
    }

    fn workflows_are_clean(&self, root: &Path) -> bool {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["status", "--porcelain", "--", ".github/workflows"])
            .output();
        output.is_ok_and(|output| output.status.success() && output.stdout.is_empty())
    }
}

#[cfg(test)]
mod tests;
