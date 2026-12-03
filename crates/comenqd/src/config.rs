//! Configuration loading for the Comenqd daemon.
//!
//! The configuration is stored in `/etc/comenqd/config.toml`. Values may be
//! overridden by environment variables using the `COMENQD_` prefix. Under the
//! `test-support` feature, `CONFIG_KEYS` exposes the accepted top-level keys
//! to the documentation-example tests.

use clap::Parser;
use mockable::{DefaultEnv, Env};
use ortho_config::OrthoResult;
use ortho_config::figment::Figment;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(any(test, feature = "test-support"))]
mod conversion;
mod env_layer;
mod single_token;
mod token_resolution;
mod tokens;
pub use tokens::NamedToken;

#[cfg(any(test, feature = "test-support"))]
use env_layer::EnvVarsFromEnv;
use env_layer::{EnvVars, SystemEnvVars, env_overrides, socket_path_defaults};

/// Top-level configuration keys accepted by [`Config`].
#[cfg(feature = "test-support")]
pub const CONFIG_KEYS: [&str; 9] = env_layer::ENV_OVERRIDE_FIELDS;

#[cfg(test)]
use single_token::MAX_GITHUB_TOKEN_FILE_BYTES;

/// Default queue directory when none is provided.
const DEFAULT_QUEUE_PATH: &str = "/var/lib/comenq/queue";
/// Default cooldown in seconds between comment posts.
///
/// The period was increased from 15 to 16 minutes to provide a larger
/// buffer against GitHub's secondary rate limits.
const DEFAULT_COOLDOWN: u64 = 960;
/// Default random flutter added to the cooldown, in seconds (disabled).
const DEFAULT_COOLDOWN_FLUTTER: u64 = 0;
/// Default minimum delay between task restarts in milliseconds.
const DEFAULT_RESTART_MIN_DELAY_MS: u64 = 100;
/// Default timeout in seconds for GitHub API calls.
const DEFAULT_GITHUB_API_TIMEOUT_SECS: u64 = 30;

/// Runtime configuration for the daemon.
#[derive(Debug, Deserialize, Serialize, PartialEq, Eq, Clone)]
pub struct Config {
    /// GitHub Personal Access Token.
    ///
    /// May be supplied directly or via [`Config::github_token_file`]; one of
    /// the two must be provided.
    #[serde(default)]
    pub github_token: String,
    /// Optional path to a file containing the GitHub Personal Access Token.
    ///
    /// When set, the file is read at startup and its trimmed contents
    /// override [`Config::github_token`] unless an explicit `--github-token`
    /// argument is supplied. Selecting a file never falls back to the inline
    /// token: an unreadable or empty file is a configuration error. A leading
    /// `${VAR}` placeholder is expanded from the environment, so systemd
    /// credentials work with
    /// `LoadCredential=token:...` and
    /// `github_token_file = "${CREDENTIALS_DIRECTORY}/token"`.
    #[serde(default)]
    pub github_token_file: Option<PathBuf>,
    /// Ordered paths to files containing the GitHub token rotation pool.
    ///
    /// When non-empty, each file must contain one non-empty token and the
    /// worker rotates through them in this order. This setting takes
    /// precedence over the single-token settings.
    #[serde(default)]
    pub github_token_files: Vec<PathBuf>,
    /// Path to the Unix Domain Socket.
    ///
    /// The loader supplies an environment-aware default as its lowest
    /// precedence layer: `$XDG_RUNTIME_DIR/comenq/comenq.sock` when a user
    /// runtime directory is available, falling back to the system-wide path.
    /// An injected environment therefore resolves the default without reading
    /// the process environment. See
    /// [`comenq_transport::default_socket_path_with_env`].
    ///
    /// Direct Serde deserialization uses the deterministic system-wide
    /// [`comenq_transport::DEFAULT_SOCKET_PATH`]; it deliberately does not
    /// consult the process environment.
    #[serde(default = "system_socket_path")]
    pub socket_path: PathBuf,
    /// Directory for the persistent queue.
    #[serde(default = "default_queue_path")]
    pub queue_path: PathBuf,
    /// Cooldown between comment posts in seconds.
    #[serde(default = "default_cooldown")]
    pub cooldown_period_seconds: u64,
    /// Maximum random flutter added to each cooldown, in seconds.
    ///
    /// The daemon samples flutter once when it enqueues an entry and stores
    /// the value with that entry. It only lengthens the cooldown-derived ETA;
    /// zero (the default) disables flutter.
    #[serde(default = "default_cooldown_flutter")]
    pub cooldown_flutter_seconds: u64,
    /// Minimum delay in milliseconds applied between task restarts.
    #[serde(default = "default_restart_min_delay_ms")]
    pub restart_min_delay_ms: u64,
    /// Timeout applied to GitHub API requests in seconds.
    #[serde(default = "default_github_api_timeout_secs")]
    pub github_api_timeout_secs: u64,
}

/// Command-line overrides for configuration values.
#[derive(Debug, Default, Parser, Serialize)]
struct CliArgs {
    /// Path to the configuration file.
    #[arg(short, long, value_name = "FILE", default_value = Config::DEFAULT_PATH)]
    config: PathBuf,
    /// GitHub Personal Access Token.
    #[arg(long)]
    github_token: Option<String>,
    /// Path to a file containing the GitHub Personal Access Token.
    #[arg(long, value_name = "FILE")]
    github_token_file: Option<PathBuf>,
    /// Override the Unix Domain Socket path.
    #[arg(long)]
    socket_path: Option<PathBuf>,
    /// Override the queue directory.
    #[arg(long)]
    queue_path: Option<PathBuf>,
    /// Override the cooldown between comment posts (seconds).
    #[arg(long)]
    cooldown_period_seconds: Option<u64>,
    /// Override GitHub API timeout (seconds).
    #[arg(long)]
    github_api_timeout_secs: Option<u64>,
}

/// Deterministic socket path for direct Serde deserialization.
///
/// The loader replaces this with an environment-aware value; using the
/// process environment here would reintroduce the ambient read that the
/// injected-provider design removes.
fn system_socket_path() -> PathBuf {
    PathBuf::from(comenq_transport::DEFAULT_SOCKET_PATH)
}

/// Serde fallback for [`Config::queue_path`].
fn default_queue_path() -> PathBuf {
    PathBuf::from(DEFAULT_QUEUE_PATH)
}

/// Serde fallback for [`Config::cooldown_period_seconds`].
fn default_cooldown() -> u64 {
    DEFAULT_COOLDOWN
}

/// Serde fallback for [`Config::cooldown_flutter_seconds`].
fn default_cooldown_flutter() -> u64 {
    DEFAULT_COOLDOWN_FLUTTER
}

/// Serde fallback for [`Config::restart_min_delay_ms`].
fn default_restart_min_delay_ms() -> u64 {
    DEFAULT_RESTART_MIN_DELAY_MS
}

/// Serde fallback for [`Config::github_api_timeout_secs`].
fn default_github_api_timeout_secs() -> u64 {
    DEFAULT_GITHUB_API_TIMEOUT_SECS
}

impl Config {
    /// Default location of the daemon configuration file.
    pub const DEFAULT_PATH: &'static str = "/etc/comenqd/config.toml";

    /// Load the configuration using command-line overrides and environment
    /// variables.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// use comenqd::config::Config;
    /// let cfg = Config::load().expect("load config");
    /// println!("{}", cfg.socket_path.display());
    /// ```
    pub fn load() -> OrthoResult<Self> {
        let args = CliArgs::parse();
        Self::from_file_with_sources(&args.config, &args, &DefaultEnv, &SystemEnvVars)
            .map(|(config, _)| config)
    }

    /// Load runtime configuration and resolve its GitHub token pool once.
    ///
    /// The daemon entry point passes the returned tokens to the supervisor so
    /// startup validation and client construction use the same file contents.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// use comenqd::config::Config;
    /// let (config, tokens) = Config::load_with_tokens().expect("load daemon config");
    /// assert!(!tokens.is_empty());
    /// println!("{}", config.socket_path.display());
    /// ```
    pub fn load_with_tokens() -> OrthoResult<(Self, Vec<NamedToken>)> {
        let args = CliArgs::parse();
        Self::from_file_with_sources(&args.config, &args, &DefaultEnv, &SystemEnvVars)
    }

    /// Test-only helper that loads the configuration from the specified path,
    /// merging ambient `COMENQD_*` environment variables and CLI arguments over
    /// file values.
    ///
    /// Prefer [`Config::from_file_with_env`] in tests so environment values
    /// are injected rather than mutated process-wide.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// use comenqd::config::Config;
    /// use std::env;
    /// let config_path = env::temp_dir().join("comenqd_config.toml");
    /// let cfg = Config::from_file(&config_path)
    ///     .expect("load config");
    /// ```
    #[cfg(any(test, feature = "test-support"))]
    #[cfg_attr(docsrs, doc(cfg(feature = "test-support")))]
    #[cfg_attr(
        all(not(test), not(feature = "test-support")),
        expect(dead_code, reason = "test-only helper")
    )]
    pub fn from_file(path: &Path) -> OrthoResult<Self> {
        Self::from_file_with_sources(path, &CliArgs::default(), &DefaultEnv, &SystemEnvVars)
            .map(|(config, _)| config)
    }

    /// Test-only helper that loads the configuration from `path` using the
    /// environment values supplied by `env`.
    ///
    /// # Examples
    ///
    /// ```rust,no_run
    /// use comenqd::config::Config;
    /// use mockable::DefaultEnv;
    /// use std::env;
    /// let config_path = env::temp_dir().join("comenqd_config.toml");
    /// let cfg = Config::from_file_with_env(&config_path, &DefaultEnv)
    ///     .expect("load config");
    /// ```
    #[cfg(any(test, feature = "test-support"))]
    #[cfg_attr(docsrs, doc(cfg(feature = "test-support")))]
    pub fn from_file_with_env(path: &Path, env: &dyn Env) -> OrthoResult<Self> {
        Self::from_file_with_cli(path, &CliArgs::default(), env)
    }

    /// Load from `path` and `cli`, reading `COMENQD_*` overrides from `env`.
    ///
    /// An injected provider can only enumerate its own values, which is what
    /// tests need; it is never the production path.
    #[cfg(any(test, feature = "test-support"))]
    fn from_file_with_cli(path: &Path, cli: &CliArgs, env: &dyn Env) -> OrthoResult<Self> {
        let vars = EnvVarsFromEnv::new(env);
        Self::from_file_with_sources(path, cli, env, &vars).map(|(config, _)| config)
    }

    /// Load from `path` and `cli`, reading `COMENQD_*` overrides from `env`.
    ///
    /// See [`Config::from_file_with_cli`]; this variant also returns the
    /// resolved token pool.
    #[cfg(test)]
    fn from_file_with_cli_and_tokens(
        path: &Path,
        cli: &CliArgs,
        env: &dyn Env,
    ) -> OrthoResult<(Self, Vec<NamedToken>)> {
        let vars = EnvVarsFromEnv::new(env);
        Self::from_file_with_sources(path, cli, env, &vars)
    }

    /// Load from `path` and `cli` using both environment sources.
    ///
    /// [`Config::socket_path`]'s default and the token-file `${VAR}`
    /// expansion need only Unicode values and use `env`; the `COMENQD_*`
    /// override layer enumerates through `vars`, which in production reads OS
    /// strings so an unrelated non-Unicode variable cannot abort startup.
    fn from_file_with_sources(
        path: &Path,
        cli: &CliArgs,
        env: &dyn Env,
        vars: &dyn EnvVars,
    ) -> OrthoResult<(Self, Vec<NamedToken>)> {
        let file = ortho_config::load_config_file(path)?.ok_or_else(|| {
            tracing::warn!(
                operation = "config_load",
                source = "file",
                outcome = "error",
                error_category = "missing",
                "configuration file not found"
            );
            Arc::new(ortho_config::OrthoError::File {
                path: path.to_path_buf(),
                source: Box::new(io::Error::new(
                    io::ErrorKind::NotFound,
                    "Configuration file not found",
                )),
            })
        })?;

        // Later merges win, so the order is default socket, file, environment.
        let fig = Figment::from(socket_path_defaults(env))
            .merge(file)
            .merge(env_overrides(vars));
        let mut cfg: Self = match fig.extract() {
            Ok(cfg) => cfg,
            Err(error) => {
                tracing::warn!(
                    operation = "config_load",
                    source = "merged",
                    outcome = "error",
                    error_category = "invalid",
                    "merged configuration rejected"
                );
                return Err(Arc::new(ortho_config::OrthoError::from(error)));
            }
        };

        Self::apply_cli_overrides(&mut cfg, cli);
        let tokens = cfg.resolve_github_token(cli.github_token.is_some(), env)?;
        tracing::debug!(
            operation = "config_load",
            source = "merged",
            outcome = "ok",
            "daemon configuration loaded"
        );
        Ok((cfg, tokens))
    }

    /// Apply command-line values that explicitly override loaded configuration.
    fn apply_cli_overrides(cfg: &mut Self, cli: &CliArgs) {
        if let Some(token) = &cli.github_token {
            cfg.github_token = token.clone();
        }
        if let Some(file) = &cli.github_token_file {
            cfg.github_token_file = Some(file.clone());
            cfg.github_token_files.clear();
        }
        if let Some(socket) = &cli.socket_path {
            cfg.socket_path = socket.clone();
        }
        if let Some(queue) = &cli.queue_path {
            cfg.queue_path = queue.clone();
        }
        if let Some(secs) = cli.cooldown_period_seconds {
            cfg.cooldown_period_seconds = secs;
        }
        if let Some(secs) = cli.github_api_timeout_secs {
            cfg.github_api_timeout_secs = secs;
        }
    }
}

#[cfg(test)]
mod tests;
