//! Client argument parsing, protocol requests, and safe human-readable output.
//!
//! [`Args`] and [`Command`] describe the `put`, `list`, `bump`, `bust`, `del`,
//! `hist`, `await`, and `isdone` operations. [`run`] sends tagged requests to the daemon and
//! returns [`ClientError`] for transport, timeout, protocol, or daemon
//! failures. History requests may follow several paged replies.

use clap::{Parser, Subcommand, builder::ValueHint};
use mockable::{DefaultEnv, Env};
use os_env::{DefaultOsEnv, EnvOsString, OsEnv};
use std::{fmt, path::PathBuf, str::FromStr};
use thiserror::Error;

#[doc(hidden)]
pub mod client;
mod os_env;
mod output;

pub use client::{ClientError, CommandOutcome, execute, run, run_with_env};
pub use output::{format_age, format_eta, one_line_summary, render_remaining, report_interval};

/// A GitHub repository slug in `owner/repo` format.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RepoSlug {
    /// Repository owner.
    owner: String,
    /// Repository name.
    repo: String,
}

impl RepoSlug {
    /// Repository owner.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use comenq::RepoSlug;
    /// let slug: RepoSlug = "octocat/hello-world".parse().expect("slug parses");
    /// assert_eq!(slug.owner(), "octocat");
    /// ```
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// Repository name.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use comenq::RepoSlug;
    /// let slug: RepoSlug = "octocat/hello-world".parse().expect("slug parses");
    /// assert_eq!(slug.repo(), "hello-world");
    /// ```
    pub fn repo(&self) -> &str {
        &self.repo
    }
}

/// Error returned when parsing a [`RepoSlug`] fails.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RepoSlugParseError {
    /// Missing slash separator.
    #[error("invalid repository format, use 'owner/repo'")]
    MissingSlash,
    /// Owner segment is empty.
    #[error("invalid repository format, use 'owner/repo'")]
    EmptyOwner,
    /// Repository segment is empty.
    #[error("invalid repository format, use 'owner/repo'")]
    EmptyRepo,
    /// Extra slash found in repository segment.
    #[error("invalid repository format, use 'owner/repo'")]
    ExtraSlashes,
}

impl FromStr for RepoSlug {
    type Err = RepoSlugParseError;

    /// Parse `owner/repo`, trimming surrounding whitespace.
    ///
    /// Exactly one slash separates the segments; either segment may contain
    /// any other character.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        let (owner, repo) = s.split_once('/').ok_or(RepoSlugParseError::MissingSlash)?;
        if owner.is_empty() {
            return Err(RepoSlugParseError::EmptyOwner);
        }
        if repo.is_empty() {
            return Err(RepoSlugParseError::EmptyRepo);
        }
        if repo.contains('/') {
            return Err(RepoSlugParseError::ExtraSlashes);
        }
        Ok(Self {
            owner: owner.to_owned(),
            repo: repo.to_owned(),
        })
    }
}

impl fmt::Display for RepoSlug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.repo)
    }
}

/// Command line arguments for the `comenq` client.
#[derive(Debug, Clone, Parser)]
#[command(name = "comenq", about = "Queue and manage GitHub PR comments")]
pub struct Args {
    /// Path to the daemon's Unix Domain Socket, selected with `--socket` or
    /// `COMENQ_SOCKET`.
    ///
    /// When omitted and `XDG_RUNTIME_DIR` is set to a non-empty absolute path,
    /// the client tries the per-user runtime path
    /// (`$XDG_RUNTIME_DIR/comenq/comenq.sock`) and then the system path,
    /// connecting to the first socket that accepts. Otherwise, it falls back
    /// to the system socket. This finds a user-hosted daemon automatically
    /// without letting a stale socket file shadow a healthy daemon.
    // Resolve the variable when the command runs so parsing stays independent
    // of process-wide environment state.
    #[arg(long, global = true, value_hint = ValueHint::FilePath)]
    pub socket: Option<PathBuf>,

    /// Queue operation to perform.
    #[command(subcommand)]
    pub command: Command,
}

/// Queue operations offered by the client.
#[derive(Debug, Clone, Subcommand)]
pub enum Command {
    /// Enqueue a comment and print its identifier and approximate ETA.
    ///
    /// By default the comment waits one full cooldown (plus its flutter)
    /// from enqueue even when the queue is idle; pass `--now` to post as
    /// soon as the queue allows.
    Put {
        /// The repository in 'owner/repo' format (e.g., "rust-lang/rust").
        repo_slug: RepoSlug,

        /// The pull request number to comment on.
        pr_number: u64,

        /// The body of the comment. It is recommended to quote this argument.
        comment_body: String,

        /// Post as soon as the queue allows instead of waiting a full
        /// cooldown from enqueue.
        #[arg(long)]
        now: bool,
    },
    /// List pending comments with identifiers and ETAs.
    List,
    /// Move the identified comment to the head of the queue.
    Bump {
        /// Identifier printed by `put` and `list`.
        id: String,
    },
    /// Move the identified comment to the tail of the queue.
    Bust {
        /// Identifier printed by `put` and `list`.
        id: String,
    },
    /// Remove the identified comment from the queue.
    Del {
        /// Identifier printed by `put` and `list`.
        id: String,
    },
    /// Wait for posting and print the comment URL, with countdowns on stderr.
    Await {
        /// Eight hexadecimal characters printed by `put` and `list`.
        #[arg(value_parser = parse_await_id)]
        id: String,
    },
    /// Report once, without waiting, whether a request has completed.
    ///
    /// Exit status 0 means it completed (posted or removed), 1 that it is
    /// still queued and 2 that the answer cannot be determined, including an
    /// unknown identifier. Intended for polling and automation predicates.
    Isdone {
        /// Eight hexadecimal characters printed by `put` and `list`.
        #[arg(value_parser = parse_await_id)]
        id: String,
    },
    /// Show past posting attempts, oldest first.
    Hist {
        /// Show only the most recent LIMIT records.
        #[arg(long, short = 'n', value_name = "LIMIT")]
        limit: Option<usize>,
    },
}

/// Validate an await identifier and normalize hexadecimal letters to lowercase.
/// For example, `1A2B3C4D` becomes `1a2b3c4d` for daemon lookup.
fn parse_await_id(id: &str) -> Result<String, String> {
    if id.len() == 8 && id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(id.to_ascii_lowercase())
    } else {
        Err("identifier must contain exactly eight hexadecimal characters".to_owned())
    }
}

impl Command {
    /// Process exit status when the command fails.
    ///
    /// `isdone` reserves 1 for "still queued", so its errors exit with 2;
    /// every other command exits with 1.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use comenq::Command;
    /// assert_eq!(Command::List.error_exit_code(), 1);
    /// assert_eq!(Command::Isdone { id: "1a2b3c4d".into() }.error_exit_code(), 2);
    /// ```
    #[must_use]
    pub const fn error_exit_code(&self) -> u8 {
        match self {
            Self::Isdone { .. } => 2,
            _ => 1,
        }
    }

    /// The protocol request this command performs.
    #[must_use]
    pub fn to_request(&self) -> comenq_lib::protocol::Request {
        use comenq_lib::protocol::Request;
        match self {
            Self::Put {
                repo_slug,
                pr_number,
                comment_body,
                now,
            } => Request::Put {
                request: comenq_lib::CommentRequest {
                    owner: repo_slug.owner().to_owned(),
                    repo: repo_slug.repo().to_owned(),
                    pr_number: *pr_number,
                    body: comment_body.clone(),
                },
                immediate: *now,
            },
            Self::List => Request::List,
            Self::Await { id } => Request::Await { id: id.clone() },
            Self::Isdone { id } => Request::Status { id: id.clone() },
            Self::Bump { id } => Request::Bump { id: id.clone() },
            Self::Bust { id } => Request::Bust { id: id.clone() },
            Self::Del { id } => Request::Del { id: id.clone() },
            Self::Hist { limit } => Request::Hist {
                limit: *limit,
                cursor: None,
            },
        }
    }
}

impl Args {
    /// Socket paths to try in order, honouring an explicit override.
    ///
    /// An explicit `--socket` wins over `COMENQ_SOCKET`; an unset or empty
    /// variable uses the discovery candidates from
    /// [`comenq_transport::socket_candidates`]. Callers connect to each in
    /// turn so a stale socket file cannot shadow a live daemon.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use clap::Parser;
    /// use comenq::Args;
    ///
    /// let args = Args::try_parse_from([
    ///     "comenq",
    ///     "put",
    ///     "octocat/hello-world",
    ///     "1",
    ///     "Hi",
    ///     "--socket",
    ///     "/tmp/comenq.sock",
    /// ])
    /// .expect("arguments parse");
    /// assert_eq!(
    ///     args.socket_candidates(),
    ///     vec![std::path::PathBuf::from("/tmp/comenq.sock")]
    /// );
    /// ```
    #[must_use]
    pub fn socket_candidates(&self) -> Vec<PathBuf> {
        self.socket_candidates_with_os_env(&DefaultEnv, &DefaultOsEnv)
    }

    /// Socket paths to try using the provided environment.
    ///
    /// Precedence is an explicit `--socket`, a non-empty `COMENQ_SOCKET`, then
    /// the per-user and system discovery candidates.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use clap::Parser;
    /// use comenq::Args;
    /// use mockable::DefaultEnv;
    ///
    /// let args = Args::try_parse_from(["comenq", "list"]).expect("arguments parse");
    /// let candidates = args.socket_candidates_with_env(&DefaultEnv);
    /// assert!(!candidates.is_empty());
    /// ```
    #[must_use]
    pub fn socket_candidates_with_env(&self, env: &dyn Env) -> Vec<PathBuf> {
        self.socket_candidates_with_os_env(env, &EnvOsString::new(env))
    }

    /// Socket paths to try using the provided environment providers.
    ///
    /// `os_env` supplies `COMENQ_SOCKET` because a valid Unix socket path may
    /// contain bytes that are not valid UTF-8. Reading it through
    /// [`Env`](mockable::Env) alone would report such a value as unset and
    /// silently discover a different daemon.
    pub(crate) fn socket_candidates_with_os_env(
        &self,
        env: &dyn Env,
        os_env: &dyn OsEnv,
    ) -> Vec<PathBuf> {
        let (source, candidates) = if let Some(explicit) = &self.socket {
            ("argument", vec![explicit.clone()])
        } else {
            os_env
                .os_string("COMENQ_SOCKET")
                .filter(|socket| !socket.is_empty())
                .map_or_else(
                    || {
                        (
                            "discovery",
                            comenq_transport::socket_candidates_with_env(env),
                        )
                    },
                    |socket| ("environment", vec![PathBuf::from(socket)]),
                )
        };
        // Only the bounded decision is recorded. Socket paths come from the
        // environment or arguments, so logging them would leak raw values.
        tracing::debug!(
            operation = "socket_candidates",
            source,
            candidate_count = candidates.len(),
            "resolved client socket candidates"
        );
        candidates
    }
}

#[cfg(test)]
mod tests;
