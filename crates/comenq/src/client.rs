//! Client-side communication with the `comenqd` daemon.
//!
//! This module serializes protocol requests, sends them to the daemon over
//! its Unix Domain Socket, and renders the replies. It is separated from
//! `lib.rs` so that argument parsing remains focused and the network logic
//! is easily testable.

use comenq_lib::protocol::{
    HistoryEntry, MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES, Request, Response,
};
use mockable::{DefaultEnv, Env};
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::os_env::{DefaultOsEnv, EnvOsString, OsEnv};
use crate::output::{render_entry, render_history as render_history_line, render_put};
use crate::{Args, Command};

mod await_stream;
mod connect;
mod error;
mod isdone;
#[doc(hidden)]
pub use await_stream::await_with_writers;
use connect::connect_first;
pub use error::ClientError;
pub use isdone::CommandOutcome;
#[doc(hidden)]
pub use isdone::isdone_with_writer;

/// Maximum time to wait for a complete daemon reply.
const CLIENT_REPLY_TIMEOUT: Duration = Duration::from_secs(5);

/// Send `request` to the first reachable candidate and parse its bounded reply.
async fn transact(candidates: &[PathBuf], request: &Request) -> Result<Response, ClientError> {
    transact_with_timeout(candidates, request, CLIENT_REPLY_TIMEOUT).await
}

/// Send one request and require the daemon to finish its reply within `timeout`.
async fn transact_with_timeout(
    candidates: &[PathBuf],
    request: &Request,
    timeout: Duration,
) -> Result<Response, ClientError> {
    let payload = serde_json::to_vec(request)?;
    if payload.len() > MAX_REQUEST_BYTES {
        return Err(ClientError::RequestTooLarge {
            size: payload.len(),
            limit: MAX_REQUEST_BYTES,
        });
    }
    tokio::time::timeout(timeout, async {
        let mut stream = connect_first(candidates).await?;
        stream
            .write_all(&payload)
            .await
            .map_err(ClientError::Write)?;
        stream.shutdown().await.map_err(ClientError::Shutdown)?;
        let mut reply = Vec::with_capacity(8 * 1024);
        let mut limited = stream.take((MAX_RESPONSE_BYTES as u64) + 1);
        limited
            .read_to_end(&mut reply)
            .await
            .map_err(ClientError::Read)?;
        if reply.len() > MAX_RESPONSE_BYTES {
            return Err(ClientError::ReplyTooLarge);
        }
        Ok(serde_json::from_slice(&reply)?)
    })
    .await
    .map_err(|_| ClientError::ReplyTimeout)?
}

/// Execute the parsed command against the daemon and print the outcome.
///
/// # Examples
///
/// ```no_run
/// # use comenq::{Args, Command, run};
/// # use std::path::PathBuf;
/// # async fn try_run() -> Result<(), comenq::ClientError> {
/// let args = Args {
///     socket: Some(PathBuf::from("/tmp/comenq.sock")),
///     command: Command::List,
/// };
/// run(args).await?;
/// # Ok(())
/// # }
/// ```
///
/// For `isdone`, a request that is still queued also returns `Ok(())`; call
/// [`execute`] to tell that apart from a finished one.
pub async fn run(args: Args) -> Result<(), ClientError> {
    execute(args).await.map(drop)
}

/// Execute the parsed command and report whether it finished or is still queued.
///
/// The binary maps the outcome to its exit status: see
/// [`CommandOutcome::exit_code`] and [`Command::error_exit_code`].
///
/// # Examples
///
/// ```no_run
/// # use comenq::{Args, Command, execute};
/// # use std::path::PathBuf;
/// # async fn try_run() -> Result<(), comenq::ClientError> {
/// let args = Args {
///     socket: Some(PathBuf::from("/tmp/comenq.sock")),
///     command: Command::Isdone { id: "1a2b3c4d".into() },
/// };
/// let outcome = execute(args).await?;
/// std::process::exit(outcome.exit_code().into());
/// # }
/// ```
pub async fn execute(args: Args) -> Result<CommandOutcome, ClientError> {
    run_with_os_env(args, &DefaultEnv, &DefaultOsEnv).await
}

/// Execute a parsed command using the supplied environment provider.
///
/// Resolve socket candidates before the first asynchronous operation so the
/// environment provider is only needed during configuration.
///
/// # Examples
///
/// ```no_run
/// # use comenq::{Args, Command, run_with_env};
/// # use mockable::DefaultEnv;
/// # use std::path::PathBuf;
/// # async fn try_run() -> Result<(), comenq::ClientError> {
/// let args = Args {
///     socket: Some(PathBuf::from("/tmp/comenq.sock")),
///     command: Command::List,
/// };
/// run_with_env(args, &DefaultEnv).await?;
/// # Ok(())
/// # }
/// ```
pub async fn run_with_env(args: Args, env: &dyn Env) -> Result<(), ClientError> {
    run_with_os_env(args, env, &EnvOsString::new(env))
        .await
        .map(drop)
}

/// Execute a parsed command using both the injected Unicode and OS-string
/// environment providers.
async fn run_with_os_env(
    args: Args,
    env: &dyn Env,
    os_env: &dyn OsEnv,
) -> Result<CommandOutcome, ClientError> {
    let candidates = args.socket_candidates_with_os_env(env, os_env);
    if let Command::Isdone { id } = &args.command {
        return isdone_with_writer(&candidates, id, &mut std::io::stdout()).await;
    }
    if let Command::Await { id } = &args.command {
        await_with_writers(
            &candidates,
            id,
            &mut std::io::stdout(),
            &mut std::io::stderr(),
        )
        .await?;
        return Ok(CommandOutcome::Finished);
    }
    if let Command::Hist { limit } = &args.command {
        run_history_pages(&candidates, *limit, |history, now| {
            let stdout = std::io::stdout();
            render_history_reply(history, now, &mut stdout.lock())
        })
        .await?;
        return Ok(CommandOutcome::Finished);
    }
    let response = transact(&candidates, &args.command.to_request()).await?;
    let stdout = std::io::stdout();
    render_reply(&args.command, response, unix_now(), &mut stdout.lock())?;
    Ok(CommandOutcome::Finished)
}

/// Execute the parsed command and render its result through `writer`.
///
/// A closed output pipe stops rendering successfully so commands can be used
/// in pipelines whose downstream consumer exits early.
#[cfg(test)]
async fn run_with_writer<W: Write>(args: Args, writer: &mut W) -> Result<(), ClientError> {
    let candidates = args.socket_candidates();
    if let Command::Isdone { id } = &args.command {
        return isdone_with_writer(&candidates, id, writer).await.map(drop);
    }
    if let Command::Await { id } = &args.command {
        return await_with_writers(&candidates, id, writer, &mut std::io::sink()).await;
    }
    if let Command::Hist { limit } = &args.command {
        return run_history_pages(&candidates, *limit, |history, now| {
            render_history_reply(history, now, writer)
        })
        .await;
    }
    let request = args.command.to_request();
    let response = transact(&candidates, &request).await?;
    render_reply(&args.command, response, unix_now(), writer)
}

/// Follow `hist` cursors until the snapshot is exhausted.
///
/// Each page is rendered as it arrives, so a reader sees older records before
/// later pages finish. An empty snapshot still renders one page so the caller
/// can print its "no history" message. A cursor that repeats would loop
/// forever, so repetition is treated as an unexpected protocol response.
async fn run_history_pages(
    candidates: &[PathBuf],
    limit: Option<usize>,
    mut render_page: impl FnMut(&[HistoryEntry], u64) -> Result<bool, ClientError>,
) -> Result<(), ClientError> {
    let now = unix_now();
    let mut cursor = None;
    let mut found_records = false;
    loop {
        let request = Request::Hist {
            limit: cursor.is_none().then_some(limit).flatten(),
            cursor,
        };
        let response = transact(candidates, &request).await?;
        let (history, next_cursor) = match response {
            Response::Error { message } => return Err(ClientError::Daemon(message)),
            Response::Ok {
                entry: None,
                entries: None,
                history: Some(history),
                next_cursor,
                status: None,
            } => (history, next_cursor),
            _ => return Err(ClientError::UnexpectedResponse),
        };
        if !history.is_empty() {
            found_records = true;
            if !render_page(&history, now)? {
                return Ok(());
            }
        }
        if cursor.is_some() && next_cursor == cursor {
            return Err(ClientError::UnexpectedResponse);
        }
        cursor = next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    if !found_records {
        let _ = render_page(&[], now)?;
    }
    Ok(())
}

/// Check the daemon result and render it without holding a writer across I/O.
fn render_reply<W: Write>(
    command: &Command,
    response: Response,
    now: u64,
    writer: &mut W,
) -> Result<(), ClientError> {
    let (entry, entries, history) = match response {
        Response::Error { message } => return Err(ClientError::Daemon(message)),
        Response::Ok {
            entry,
            entries,
            history,
            ..
        } => (entry, entries, history),
    };
    render_response(command, entry, entries, history, now, writer)
}

/// Render a response whose shape has already been checked against `command`.
fn render_response<W: Write>(
    command: &Command,
    entry: Option<comenq_lib::protocol::PendingEntry>,
    entries: Option<Vec<comenq_lib::protocol::PendingEntry>>,
    history: Option<Vec<HistoryEntry>>,
    now: u64,
    writer: &mut W,
) -> Result<(), ClientError> {
    match (command, entry, entries, history) {
        (Command::Put { .. }, Some(entry), None, None) => {
            let _ = write_line(writer, &render_put(&entry))?;
        }
        (Command::List, None, Some(entries), None) => {
            render_list_reply(entries, writer)?;
        }
        (Command::Bump { id }, None, None, None) => {
            let _ = write_line(writer, &format!("Moved {id} to the head of the queue."))?;
        }
        (Command::Bust { id }, None, None, None) => {
            let _ = write_line(writer, &format!("Moved {id} to the tail of the queue."))?;
        }
        (Command::Del { id }, None, None, None) => {
            let _ = write_line(writer, &format!("Removed {id} from the queue."))?;
        }
        (Command::Hist { .. }, None, None, Some(history)) => {
            render_history_reply(&history, now, writer)?;
        }
        _ => return Err(ClientError::UnexpectedResponse),
    }
    Ok(())
}

/// Render the pending entries returned by `list`.
fn render_list_reply<W: Write>(
    entries: Vec<comenq_lib::protocol::PendingEntry>,
    writer: &mut W,
) -> Result<(), ClientError> {
    if entries.is_empty() {
        let _ = write_line(writer, "No comments queued.")?;
    } else {
        for entry in entries {
            if !write_line(writer, &render_entry(&entry))? {
                break;
            }
        }
    }
    Ok(())
}

/// Render the posting attempts returned by `hist`.
fn render_history_reply<W: Write>(
    history: &[HistoryEntry],
    now: u64,
    writer: &mut W,
) -> Result<bool, ClientError> {
    if history.is_empty() {
        return write_line(writer, "No posting history recorded.");
    }
    render_history_entries(history, now, writer)
}

/// Render each history record in order, stopping at a closed output pipe.
///
/// Returns `false` when the writer stopped accepting output, letting the
/// caller finish successfully rather than report a broken pipe as an error.
fn render_history_entries<W: Write>(
    history: &[HistoryEntry],
    now: u64,
    writer: &mut W,
) -> Result<bool, ClientError> {
    for record in history {
        if !write_line(writer, &render_history_line(record, now))? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Current Unix time in seconds, or zero if the clock predates the epoch.
///
/// Zero keeps rendering deterministic on a misconfigured clock instead of
/// panicking inside a display path.
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

/// Write one line, treating a closed output pipe as successful completion.
fn write_line(writer: &mut impl Write, line: &str) -> Result<bool, ClientError> {
    match writeln!(writer, "{line}") {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(false),
        Err(error) => Err(ClientError::Output(error)),
    }
}

#[cfg(test)]
mod tests;
