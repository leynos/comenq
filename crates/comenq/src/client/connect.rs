//! Socket candidate selection for the daemon client.
//!
//! Every client command connects through it, so that they all try the same
//! sockets in the same order.

use super::ClientError;
use std::path::PathBuf;
use tokio::net::UnixStream;
use tracing::{debug, warn};

/// Connect to the first candidate socket that accepts a connection.
///
/// A daemon that exits without unlinking its socket leaves a stale file
/// behind; connecting to it fails (typically `ECONNREFUSED`), and the next
/// candidate is tried, so a stale user socket never shadows a healthy
/// system daemon. The last connection error is returned when every
/// candidate fails.
#[tracing::instrument(skip(candidates), fields(candidate_count = candidates.len()))]
pub(super) async fn connect_first(candidates: &[PathBuf]) -> Result<UnixStream, ClientError> {
    let mut last_error: Option<std::io::Error> = None;
    for (index, candidate) in candidates.iter().enumerate() {
        let attempt = index + 1;
        debug!(attempt, socket = %candidate.display(), "probing socket candidate");
        match UnixStream::connect(candidate).await {
            Ok(stream) => {
                debug!(attempt, socket = %candidate.display(), "socket candidate selected");
                return Ok(stream);
            }
            Err(error) => {
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                ) {
                    debug!(attempt, socket = %candidate.display(), error_kind = ?error.kind(), error = %error, "socket candidate unavailable");
                } else {
                    warn!(attempt, socket = %candidate.display(), error_kind = ?error.kind(), error = %error, "socket candidate failed");
                }
                last_error = Some(error);
            }
        }
    }
    Err(ClientError::Connect(last_error.unwrap_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "no socket candidates to try")
    })))
}
