//! Contract tests for the examples shipped in the users' guide.
//!
//! The test loads `docs/users-guide.md` through
//! `test_support::doc_examples::parse`, requires every fenced block to carry a
//! unique marker, and runs `bash -n` on each Bash example. The client and
//! operational examples are exercised by the `comenq` test crate.

use std::process::Command;
use test_support::doc_examples::parse;

const USERS_GUIDE: &str = include_str!("../docs/users-guide.md");

#[test]
fn every_users_guide_example_is_marked() -> Result<(), Box<dyn std::error::Error>> {
    let examples = parse(USERS_GUIDE)?;
    assert!(
        !examples.is_empty(),
        "the users' guide should contain examples"
    );
    Ok(())
}

#[test]
fn bash_examples_are_syntactically_valid() -> Result<(), Box<dyn std::error::Error>> {
    let examples = parse(USERS_GUIDE)?;
    for example in examples.iter().filter(|example| example.language == "bash") {
        let output = Command::new("bash")
            .args(["-n", "-c", &example.body])
            .output()?;
        assert!(
            output.status.success(),
            "example '{}' is not valid shell: {}",
            example.identifier,
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}
