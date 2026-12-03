//! Contract tests for the Makefile's `APP` selector.
//!
//! The workspace root is also a package, so Cargo resolves `--bin` within the
//! root package unless a recipe names the member package. These tests dry-run
//! the real recipes and require the selected app to reach Cargo as both its
//! package and its binary.

use std::process::Command;

use rstest::rstest;

/// Return the commands `make -n` prints for a target and app selection.
fn dry_run(target: &str, app: &str) -> String {
    let output = Command::new("make")
        .args(["-n", "-B", target, &format!("APP={app}")])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap_or_else(|error| panic!("running make -n {target}: {error}"));
    assert!(
        output.status.success(),
        "`make -n {target} APP={app}` failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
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
fn the_app_selection_names_its_workspace_package(#[case] target: &str, #[case] app: &str) {
    let commands = dry_run(target, app);
    let package = format!("--package {app}");
    let binary = format!("--bin {app}");
    assert!(
        commands.contains(&package),
        "`make {target} APP={app}` does not pass `{package}`:\n{commands}"
    );
    assert!(
        commands.contains(&binary),
        "`make {target} APP={app}` does not pass `{binary}`:\n{commands}"
    );
}
