//! Contract tests for the Makefile's `APP` selector.
//!
//! The workspace root is also a package, so Cargo resolves `--bin` within the
//! root package unless a recipe names the member package. These tests dry-run
//! the real recipes and require the selected app to reach Cargo as both its
//! package and its binary.

use std::process::Command;

use rstest::rstest;

/// Return the commands `make -n` prints for a target and app selection.
fn dry_run(target: &str, app: &str) -> Result<String, String> {
    let output = Command::new("make")
        .args(["-n", "-B", target, &format!("APP={app}")])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .map_err(|error| format!("running make -n {target}: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "`make -n {target} APP={app}` failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Report whether the command text passes `flag` followed by `value`.
fn has_argument(commands: &str, flag: &str, value: &str) -> bool {
    commands
        .split_whitespace()
        .collect::<Vec<_>>()
        .windows(2)
        .any(|pair| pair.first() == Some(&flag) && pair.get(1) == Some(&value))
}

/// Scenario: each documented app selection, for build and release targets.
///
/// Invariant: the printed Cargo command names the app's workspace package as
/// well as its binary, so the recipe works from the workspace root.
#[rstest]
#[case::debug_client("build", "comenq")]
#[case::debug_daemon("build", "comenqd")]
#[case::release_client("release", "comenq")]
#[case::release_daemon("release", "comenqd")]
fn the_app_selection_names_its_workspace_package(
    #[case] target: &str,
    #[case] app: &str,
) -> Result<(), String> {
    let commands = dry_run(target, app)?;
    if !has_argument(&commands, "--package", app) {
        return Err(format!(
            "`make {target} APP={app}` does not select package `{app}`:\n{commands}"
        ));
    }
    if !has_argument(&commands, "--bin", app) {
        return Err(format!(
            "`make {target} APP={app}` does not select binary `{app}`:\n{commands}"
        ));
    }
    Ok(())
}
