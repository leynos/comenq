//! `extends` chain loading through the daemon's configuration loader.
//!
//! [`Config::from_file_with_env`] delegates file parsing to
//! `ortho_config::load_config_file`, which resolves an `extends` chain from
//! the root ancestor down, so a child overrides only what it restates.
//! OrthoConfig v0.12.0 also bounds one chain at
//! [`ortho_config::MAX_EXTENDS_DEPTH`] files, counting the file that starts
//! the chain, and reports a longer chain as
//! [`ortho_config::OrthoError::ExtendsDepthExceeded`]. These tests pin the
//! merge order the daemon relies on and both sides of the new boundary.

use super::super::Config;
use ortho_config::OrthoError;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::{TempDir, tempdir};
use test_support::mock_env;

/// Write a chain of `depth` files and return the path of the deepest file.
///
/// `config-01.toml` is the root and carries the values every descendant
/// inherits. Each later file extends its predecessor by relative name, so the
/// loader's own path resolution is exercised rather than bypassed with an
/// absolute path.
fn write_chain(dir: &TempDir, depth: usize) -> PathBuf {
    assert!(depth >= 1, "a chain contains at least the loaded file");
    let file_name = |index: usize| format!("config-{index:02}.toml");
    for index in 1..=depth {
        let path = dir.path().join(file_name(index));
        let contents = if index == 1 {
            concat!(
                "github_token='root-token'\n",
                "queue_path='/tmp/root-queue'\n",
                "cooldown_period_seconds=11\n",
            )
            .to_owned()
        } else {
            format!("extends = \"{}\"\n", file_name(index - 1))
        };
        fs::write(&path, contents).expect("write configuration chain file");
    }
    dir.path().join(file_name(depth))
}

/// Load `path` with an empty injected environment.
fn load(path: &Path) -> ortho_config::OrthoResult<Config> {
    Config::from_file_with_env(path, &mock_env([] as [(&str, &str); 0]))
}

/// Parent layers merge below the child, and the child wins only on restated
/// fields.
#[test]
fn parent_values_merge_below_the_child() {
    let dir = tempdir().expect("create tempdir");
    let root = dir.path().join("config-01.toml");
    fs::write(
        &root,
        concat!(
            "github_token='root-token'\n",
            "queue_path='/tmp/root-queue'\n",
            "cooldown_period_seconds=11\n",
        ),
    )
    .expect("write root configuration");
    let middle = dir.path().join("config-02.toml");
    fs::write(
        &middle,
        "extends = \"config-01.toml\"\ncooldown_period_seconds=22\n",
    )
    .expect("write middle configuration");
    let leaf = dir.path().join("config-03.toml");
    fs::write(
        &leaf,
        "extends = \"config-02.toml\"\nsocket_path='/tmp/leaf.sock'\n",
    )
    .expect("write leaf configuration");

    let cfg = load(&leaf).expect("load an extends chain");

    assert_eq!(
        cfg.github_token, "root-token",
        "the root token is inherited"
    );
    assert_eq!(
        cfg.queue_path,
        PathBuf::from("/tmp/root-queue"),
        "the root queue path is inherited"
    );
    assert_eq!(
        cfg.cooldown_period_seconds, 22,
        "the nearest restatement wins"
    );
    assert_eq!(
        cfg.socket_path,
        PathBuf::from("/tmp/leaf.sock"),
        "the loaded file's own value wins"
    );
}

/// A chain of exactly `MAX_EXTENDS_DEPTH` files is accepted.
#[test]
fn a_chain_at_the_depth_limit_loads() {
    let dir = tempdir().expect("create tempdir");
    let leaf = write_chain(&dir, ortho_config::MAX_EXTENDS_DEPTH);

    let cfg = load(&leaf).expect("a chain at the depth limit must load");

    assert_eq!(cfg.github_token, "root-token");
    assert_eq!(cfg.queue_path, PathBuf::from("/tmp/root-queue"));
}

/// One file past the limit is rejected with the documented variant.
#[test]
fn a_chain_beyond_the_depth_limit_reports_the_bound() {
    let dir = tempdir().expect("create tempdir");
    let leaf = write_chain(&dir, ortho_config::MAX_EXTENDS_DEPTH + 1);

    let error = load(&leaf).expect_err("a chain beyond the depth limit must fail");

    let OrthoError::ExtendsDepthExceeded { limit, chain } = error.as_ref() else {
        panic!("expected ExtendsDepthExceeded, got {error}");
    };
    assert_eq!(*limit, ortho_config::MAX_EXTENDS_DEPTH);
    assert!(
        chain.contains("config-01.toml"),
        "the diagnostic should name the chain ending at the refused file; got {chain}"
    );
}
