//! One-shot `isdone` query: has a queued comment request completed?
//!
//! The command sends one `status` request, which the daemon answers and closes
//! without occupying an `await` place or changing the queue. The result
//! distinguishes "completed", "still queued" and (through [`ClientError`])
//! "could not tell", which the binary maps to exit statuses 0, 1 and 2.
//!
//! The command dispatch calls it for scripts that poll, which must not block as
//! `await` does.

use super::{ClientError, transact, write_line};
use crate::output::{render_remaining, terminal_safe};
use comenq_lib::protocol::{Request, RequestState, Response};
use std::io::Write;
use std::path::PathBuf;

/// How a daemon that predates `status` rejects it.
const UNSUPPORTED_STATUS: &str = "invalid request: unknown variant `status`";

/// Result of a command that completed without a transport or daemon error.
///
/// Every command except `isdone` reports [`CommandOutcome::Finished`];
/// `isdone` reports [`CommandOutcome::StillQueued`] while the request waits.
///
/// # Exit statuses
///
/// This is the whole mapping from a command's result to the process exit
/// status. [`CommandOutcome::exit_code`] gives the first two rows and
/// [`Command::error_exit_code`](crate::Command::error_exit_code) the last two.
///
/// | Result                   | `isdone` | Other commands |
/// | ------------------------ | -------- | -------------- |
/// | finished                 | 0        | 0              |
/// | still queued             | 1        | not reported   |
/// | error                    | 2        | 1              |
/// | runtime failed to start  | 2        | 1              |
///
/// A command line that does not parse never reaches a command: it exits 2
/// whatever was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandOutcome {
    /// The command did what was asked; for `isdone`, the request completed.
    Finished,
    /// `isdone` only: the request is still queued.
    StillQueued,
}

impl CommandOutcome {
    /// Exit status of a command that did not fail, as tabled on
    /// [`CommandOutcome`].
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

/// The single stdout line describing `state`, and the outcome it maps to.
///
/// An unknown identifier is neither: it is reported as an error.
pub(super) fn report(state: RequestState) -> Result<(String, CommandOutcome), ClientError> {
    Ok(match state {
        RequestState::Posted {
            comment_url: Some(url),
        } => (
            format!("posted {}", terminal_safe(&url)),
            CommandOutcome::Finished,
        ),
        RequestState::Posted { comment_url: None } => {
            ("posted".to_owned(), CommandOutcome::Finished)
        }
        RequestState::Removed => ("removed".to_owned(), CommandOutcome::Finished),
        RequestState::RemovedUnconfirmed => (
            "removed, but it may have been posted".to_owned(),
            CommandOutcome::Finished,
        ),
        RequestState::RemovalPending => (
            "removal pending: a post is in progress".to_owned(),
            CommandOutcome::StillQueued,
        ),
        RequestState::Queued { eta_seconds } => (
            format!("queued ({})", render_remaining(eta_seconds)),
            CommandOutcome::StillQueued,
        ),
        RequestState::Unknown => return Err(ClientError::UnknownRequest),
    })
}

/// Read the request's state out of the daemon's reply.
fn state_from(response: Response) -> Result<RequestState, ClientError> {
    match response {
        Response::Ok {
            status: Some(state),
            ..
        } => Ok(state),
        Response::Error { message } if message.starts_with(UNSUPPORTED_STATUS) => {
            Err(ClientError::DaemonOutdated)
        }
        Response::Error { message } => Err(ClientError::Daemon(message)),
        Response::Ok { .. } => Err(ClientError::UnexpectedResponse),
    }
}

/// Ask the daemon once where `id` stands.
async fn query_state(candidates: &[PathBuf], id: &str) -> Result<RequestState, ClientError> {
    let request = Request::Status { id: id.to_owned() };
    state_from(transact(candidates, &request).await?)
}

/// Print the line for `state` and report the outcome it maps to.
fn render_state(
    state: RequestState,
    writer: &mut impl Write,
) -> Result<CommandOutcome, ClientError> {
    let (line, outcome) = report(state)?;
    let _ = write_line(writer, &line)?;
    Ok(outcome)
}

/// Ask the daemon once where `id` stands and print the answer.
///
/// Nothing is printed when the answer cannot be determined.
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
    render_state(query_state(candidates, id).await?, stdout)
}
