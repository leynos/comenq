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
}

#[cfg(test)]
mod tests;
