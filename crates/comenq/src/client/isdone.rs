//! One-shot `isdone` query: has a queued comment request finished?
//!
//! The command sends the ordinary `await` request, reads only the first frame
//! and disconnects. The daemon notices the departed client on its next bounded
//! write, so the queue is never changed. The outcome distinguishes "done",
//! "still queued" and (through [`ClientError`]) "could not tell", which the
//! binary maps to exit codes 0, 1 and 2.

use super::await_stream::{open_await_stream, read_first_event};
use super::{ClientError, write_line};
use crate::output::{render_remaining, terminal_safe};
use comenq_lib::protocol::{
    AWAIT_ERROR_POSTED_WITHOUT_URL, AWAIT_ERROR_UNKNOWN_IDENTIFIER, AwaitEvent,
};
use std::io::Write;
use std::path::PathBuf;

/// Result of a command that completed without a transport or daemon error.
///
/// Every command except `isdone` reports [`CommandOutcome::Finished`];
/// `isdone` reports [`CommandOutcome::StillQueued`] while the request waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandOutcome {
    /// The command did what was asked; for `isdone`, the request is no longer queued.
    Finished,
    /// `isdone` only: the request is still queued.
    StillQueued,
}

impl CommandOutcome {
    /// Process exit status: 0 when finished, 1 when still queued.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use comenq::CommandOutcome;
    /// assert_eq!(CommandOutcome::Finished.exit_code(), 0);
    /// assert_eq!(CommandOutcome::StillQueued.exit_code(), 1);
    /// ```
    #[must_use]
    pub const fn exit_code(self) -> u8 {
        match self {
            Self::Finished => 0,
            Self::StillQueued => 1,
        }
    }
}

/// How an `isdone` query found the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum IsdoneStatus {
    /// Posted; the URL is absent for legacy history without a recorded URL.
    Posted { comment_url: Option<String> },
    /// Neither queued nor posted: removed, or never existed.
    NotQueued,
    /// Still queued, with its estimated seconds to the next attempt.
    Queued { eta_seconds: u64 },
}

impl IsdoneStatus {
    /// Interpret the first await frame.
    ///
    /// Only the two daemon messages that describe a request that has left the
    /// queue are terminal outcomes; every other daemon error means the state
    /// could not be determined and is returned as [`ClientError::Daemon`].
    pub(super) fn from_event(event: AwaitEvent) -> Result<Self, ClientError> {
        match event {
            AwaitEvent::Waiting { eta_seconds } => Ok(Self::Queued { eta_seconds }),
            AwaitEvent::Posted { comment_url } => Ok(Self::Posted {
                comment_url: Some(comment_url),
            }),
            AwaitEvent::Error { message } if message == AWAIT_ERROR_POSTED_WITHOUT_URL => {
                Ok(Self::Posted { comment_url: None })
            }
            AwaitEvent::Error { message } if message == AWAIT_ERROR_UNKNOWN_IDENTIFIER => {
                Ok(Self::NotQueued)
            }
            AwaitEvent::Error { message } => Err(ClientError::Daemon(message)),
        }
    }

    /// The single stdout line describing this status.
    pub(super) fn render(&self) -> String {
        match self {
            Self::Posted {
                comment_url: Some(url),
            } => format!("posted {}", terminal_safe(url)),
            Self::Posted { comment_url: None } => "posted".to_owned(),
            Self::NotQueued => "not queued: removed or unknown identifier".to_owned(),
            Self::Queued { eta_seconds } => {
                format!("queued ({})", render_remaining(*eta_seconds))
            }
        }
    }

    /// The command outcome this status maps to.
    pub(super) const fn outcome(&self) -> CommandOutcome {
        match self {
            Self::Queued { .. } => CommandOutcome::StillQueued,
            Self::Posted { .. } | Self::NotQueued => CommandOutcome::Finished,
        }
    }
}

/// Ask the daemon once whether `id` is still queued and print the answer.
///
/// Reads one frame within the client reply deadline, then disconnects without
/// changing the queue.
///
/// # Examples
///
/// ```rust,no_run
/// # async fn example() -> Result<(), comenq::ClientError> {
/// let mut stdout = std::io::stdout();
/// let outcome = comenq::client::isdone_with_writer(
///     &["/tmp/comenq.sock".into()], "1a2b3c4d", &mut stdout,
/// ).await?;
/// assert!(outcome.exit_code() <= 1);
/// # Ok(())
/// # }
/// ```
#[doc(hidden)]
pub async fn isdone_with_writer(
    candidates: &[PathBuf],
    id: &str,
    stdout: &mut impl Write,
) -> Result<CommandOutcome, ClientError> {
    let mut reader = open_await_stream(candidates, id).await?;
    let status = IsdoneStatus::from_event(read_first_event(&mut reader).await?)?;
    drop(reader);
    let _ = write_line(stdout, &status.render())?;
    Ok(status.outcome())
}
