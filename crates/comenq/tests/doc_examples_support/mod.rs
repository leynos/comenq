//! Isolated daemon and command fixtures for the guide-example tests.
//!
//! [`Fixture`] owns the Unix socket, queue replies, and temporary directory.
//! `run_example` executes a client example against it, and
//! `run_operational_example` adds command stubs and a clean child environment,
//! so installation and service snippets cannot modify the host.

use comenq_lib::CommentRequest;
use comenq_lib::protocol::{AwaitEvent, PendingEntry, Request, RequestState, Response};
use std::error::Error;
use std::ffi::OsString;
use std::mem;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use test_support::fixture_fs::{create_dir, write_executable};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::process::Command;
use tokio::task::JoinHandle;

/// URL returned by the fixture's `await` reply.
pub(super) const COMMENT_URL: &str = "https://github.com/owner/repository/pull/123#issuecomment-1";
/// Identifier carried by the fixture's seeded queue entry.
pub(super) const ENTRY_ID: &str = "1a2b3c4d";
/// Account name exported to example children that expand `$USER`.
pub(super) const FIXTURE_USER: &str = "fixture-user";

/// Shell fragment that logs the command basename, working directory, queue
/// path override, and each argument as unit-separator-delimited fields.
///
/// The basename keeps the log parseable when the fixture directory contains
/// spaces, separate fields preserve argument boundaries and context, and
/// newlines become record separators so one invocation stays on one line.
const LOG_INVOCATION: &str = concat!(
    "log_field() {\n",
    "  printf '%s' \"$1\" | tr '\\n' '\\036'\n",
    "}\n",
    "{\n",
    "  printf '%s\\037%s\\037%s' \"${0##*/}\" \"$(log_field \"$PWD\")\" \\\n",
    "    \"$(log_field \"${COMENQD_QUEUE_PATH-}\")\"\n",
    "  for argument in \"$@\"; do\n",
    "    printf '\\037%s' \"$(log_field \"$argument\")\"\n",
    "  done\n",
    "  printf '\\n'\n",
    "} >> \"$STUB_LOG\"\n",
);

/// Build a logging stub that runs `extra` before succeeding.
fn stub_script(extra: &str) -> String {
    format!("#!/bin/sh\n{LOG_INVOCATION}{extra}exit 0\n")
}

/// Stub fragment that reports the user manager's resolved environment.
///
/// systemd prints space-separated assignments, quotes an entry, escapes a
/// fixed set of characters with C escapes, and prints every other control
/// character as three octal digits. The stub reproduces that formatting so
/// the guide's parser is exercised against realistic output;
/// `STUB_QUEUE_BEFORE` and `STUB_QUEUE_AFTER` add further assignments.
const SHOW_QUEUE: &str = concat!(
    "format_entry() {\n",
    "  case \"$1\" in\n",
    "    '') ;;\n",
    "    *[!A-Za-z0-9_./:@,+%#{}~^=-]*)\n",
    "      value=$(printf '%s' \"$1\" | od -An -v -to1 | tr -s ' ' '\\n' |\n",
    "        while read -r octet; do\n",
    "          case $octet in\n",
    "            '') ;;\n",
    "            134) printf '%s' '\\\\' ;;\n",
    "            042) printf '%s' '\\\"' ;;\n",
    "            044) printf '%s' '\\$' ;;\n",
    "            140) printf '%s' '\\`' ;;\n",
    "            007) printf '%s' '\\a' ;;\n",
    "            010) printf '%s' '\\b' ;;\n",
    "            011) printf '%s' '\\t' ;;\n",
    "            012) printf '%s' '\\n' ;;\n",
    "            013) printf '%s' '\\v' ;;\n",
    "            014) printf '%s' '\\f' ;;\n",
    "            015) printf '%s' '\\r' ;;\n",
    "            00[1-6]|01[6-9]|02[0-9]|03[0-7]|177) printf '\\\\%s' \"$octet\" ;;\n",
    "            *) printf \"\\\\$octet\" ;;\n",
    "          esac\n",
    "        done)\n",
    "      entries=\"$entries \\\"$value\\\"\"\n",
    "      ;;\n",
    "    *) entries=\"$entries $1\" ;;\n",
    "  esac\n",
    "}\n",
    "case \" $* \" in\n",
    "  *\" show \"*)\n",
    "    entries=\n",
    "    format_entry \"${STUB_QUEUE_BEFORE-}\"\n",
    "    format_entry \"COMENQD_QUEUE_PATH=${STUB_QUEUE_PATH-}\"\n",
    "    format_entry \"${STUB_QUEUE_AFTER-}\"\n",
    "    printf '%s\\n' \"${entries# }\"\n",
    "    ;;\n",
    "esac\n",
);

/// A fake daemon socket plus the requests it received.
pub(super) struct Fixture {
    /// Kept alive so the socket path outlives the test.
    _directory: TempDir,
    socket: PathBuf,
    requests: Arc<Mutex<Vec<Request>>>,
    server: JoinHandle<()>,
}

impl Fixture {
    /// Bind a socket and start a one-connection-at-a-time fake daemon.
    pub(super) async fn new() -> Result<Self, Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let socket = directory.path().join("comenq.sock");
        let listener = UnixListener::bind(&socket)?;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let server = tokio::spawn(serve(listener, Arc::clone(&requests)));
        Ok(Self {
            _directory: directory,
            socket,
            requests,
            server,
        })
    }

    /// Take the recorded requests, leaving the shared buffer empty.
    pub(super) fn take_requests(&self) -> Vec<Request> {
        mem::take(&mut *self.requests.lock().expect("lock fixture requests"))
    }

    /// Path to the log written by command stubs.
    pub(super) fn stub_log(&self) -> PathBuf {
        self.working_directory().join("stub.log")
    }

    /// Directory used as the child process's working directory.
    fn working_directory(&self) -> &Path {
        self._directory.path()
    }

    /// Directory used as the child process's working directory.
    pub(super) fn root(&self) -> &Path {
        self.working_directory()
    }

    /// Home directory exported to example children.
    pub(super) fn home(&self) -> PathBuf {
        self.working_directory().join("home")
    }

    /// Write command stubs into a `bin` subdirectory and return it.
    fn stub_directory(&self) -> Result<PathBuf, Box<dyn Error>> {
        let directory = self.working_directory().join("bin");
        create_dir(&directory)?;
        let stub = stub_script("");
        let systemctl = stub_script(SHOW_QUEUE);
        for name in [
            "sudo",
            "install",
            "systemctl",
            "loginctl",
            "usermod",
            "apt",
            "dnf",
            "make",
            "curl",
            "comenq",
            "comenqd",
        ] {
            let contents = if name == "systemctl" {
                &systemctl
            } else {
                &stub
            };
            write_executable(&directory.join(name), contents)?;
        }
        write_executable(&directory.join("git"), stub_script("mkdir -p comenq\n"))?;
        Ok(directory)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// Reply to one request and record it before the client can observe success.
async fn serve(listener: UnixListener, requests: Arc<Mutex<Vec<Request>>>) {
    let mut present = true;
    loop {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        let mut bytes = Vec::new();
        let read = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut bytes));
        if !matches!(read.await, Ok(Ok(_))) {
            send_error(&mut stream, "fixture failed to read the request").await;
            continue;
        }
        let Ok(request) = serde_json::from_slice::<Request>(&bytes) else {
            send_error(&mut stream, "fixture failed to decode the request").await;
            continue;
        };
        let reply = reply_for(&request, &mut present);
        requests
            .lock()
            .expect("lock fixture requests")
            .push(request);
        send_reply(&mut stream, reply).await;
    }
}

/// The reply shape selected for a request.
enum Reply {
    /// A one-shot JSON reply.
    OneShot(Box<Response>),
    /// A streaming await reply.
    Await,
}

/// Build the reply for one daemon request.
fn reply_for(request: &Request, present: &mut bool) -> Reply {
    match request {
        Request::Await { .. } => Reply::Await,
        Request::Status { .. } => {
            Reply::OneShot(Box::new(Response::status(RequestState::Posted {
                comment_url: Some(COMMENT_URL.to_owned()),
            })))
        }
        Request::Put { request, .. } => {
            Reply::OneShot(Box::new(Response::entry(pending_entry(request))))
        }
        Request::List if *present => {
            Reply::OneShot(Box::new(Response::entries(vec![seeded_entry()])))
        }
        Request::List => Reply::OneShot(Box::new(Response::entries(Vec::new()))),
        Request::Bump { id } | Request::Bust { id } => modify_reply(present, id, false),
        Request::Del { id } => modify_reply(present, id, true),
        Request::Hist { .. } => Reply::OneShot(Box::new(Response::history(Vec::new(), None))),
    }
}

/// Reply to a known identifier, optionally removing it.
fn modify_reply(present: &mut bool, id: &str, remove: bool) -> Reply {
    if !*present || id != ENTRY_ID {
        return Reply::OneShot(Box::new(Response::error(format!(
            "no queued comment has id '{id}'"
        ))));
    }
    if remove {
        *present = false;
    }
    Reply::OneShot(Box::new(Response::ok()))
}

/// Build the entry echoed for a `put` request.
fn pending_entry(request: &CommentRequest) -> PendingEntry {
    PendingEntry {
        id: ENTRY_ID.to_owned(),
        eta_seconds: 0,
        owner: request.owner.clone(),
        repo: request.repo.clone(),
        pr_number: request.pr_number,
        body: request.body.clone(),
    }
}

/// Build the entry shown by the seeded queue fixture.
fn seeded_entry() -> PendingEntry {
    PendingEntry {
        id: ENTRY_ID.to_owned(),
        eta_seconds: 0,
        owner: "owner".to_owned(),
        repo: "repository".to_owned(),
        pr_number: 123,
        body: "body".to_owned(),
    }
}

/// Report a malformed request to the client and close the connection.
async fn send_error(stream: &mut UnixStream, message: &str) {
    if let Ok(bytes) = serde_json::to_vec(&Response::error(message)) {
        let _ = stream.write_all(&bytes).await;
    }
    let _ = stream.shutdown().await;
}

/// Write one reply and close the connection.
async fn send_reply(stream: &mut UnixStream, reply: Reply) {
    match reply {
        Reply::OneShot(response) => {
            if let Ok(bytes) = serde_json::to_vec(&response) {
                let _ = stream.write_all(&bytes).await;
            }
        }
        Reply::Await => {
            if let Ok(mut frame) = serde_json::to_vec(&AwaitEvent::Posted {
                comment_url: COMMENT_URL.to_owned(),
            }) {
                frame.push(b'\n');
                let _ = stream.write_all(&frame).await;
            }
        }
    }
    let _ = stream.shutdown().await;
}

/// Build a child `PATH`, optionally placing a stub directory first.
///
/// Operational examples put their stub directory first so the `comenq` stub
/// shadows the real client binary, as the `verify-install` and `client-socket`
/// expectations require. Client examples pass no stub directory, so the real
/// binary directory comes first.
fn execution_path(extra: Option<&Path>) -> Result<OsString, Box<dyn Error>> {
    let binary = Path::new(env!("CARGO_BIN_EXE_comenq"));
    let binary_directory = binary.parent().expect("binary path has a parent");
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let entries = extra
        .into_iter()
        .map(|path| path.to_path_buf())
        .chain(std::iter::once(binary_directory.to_path_buf()))
        .chain(std::env::split_paths(&inherited));
    Ok(std::env::join_paths(entries)?)
}

/// Execute one marked example with optional command stubs on `PATH`.
async fn run_bash_example(
    example: &test_support::doc_examples::DocExample,
    fixture: &Fixture,
    stubs: Option<&Path>,
    envs: &[(&str, &str)],
) -> Result<Output, Box<dyn Error>> {
    let path = execution_path(stubs)?;
    let script = format!("set -e\n{}", example.body);
    let mut command = Command::new("bash");
    command
        .arg("-c")
        .arg(script)
        .env("COMENQ_SOCKET", &fixture.socket)
        .env("HOME", fixture.home())
        .env("PATH", path)
        .env("RUST_LOG", "off")
        .env("STUB_LOG", fixture.stub_log())
        .env(
            "STUB_QUEUE_PATH",
            fixture.home().join(".local/state/comenq/queue"),
        )
        .env("USER", FIXTURE_USER)
        .env_remove("BASH_ENV")
        .env_remove("CDPATH")
        .env_remove("COMENQD_QUEUE_PATH")
        .env_remove("XDG_STATE_HOME")
        .envs(envs.iter().copied())
        .stdin(Stdio::null())
        .current_dir(fixture.working_directory());
    for (key, _) in std::env::vars_os() {
        // Bash imports exported functions before searching PATH, so a
        // developer's `sudo` function would bypass the stub.
        if key.to_string_lossy().starts_with("BASH_FUNC_") {
            command.env_remove(key);
        }
    }
    Ok(command.output().await?)
}

/// Execute one marked client example against the fixture socket.
pub(super) async fn run_example(
    example: &test_support::doc_examples::DocExample,
    fixture: &Fixture,
) -> Result<Output, Box<dyn Error>> {
    run_bash_example(example, fixture, None, &[]).await
}

/// Execute one operational example with stub commands on `PATH`.
pub(super) async fn run_operational_example(
    example: &test_support::doc_examples::DocExample,
    fixture: &Fixture,
) -> Result<Output, Box<dyn Error>> {
    run_operational_example_with_env(example, fixture, &[]).await
}

/// Execute one operational example with extra environment variables.
pub(super) async fn run_operational_example_with_env(
    example: &test_support::doc_examples::DocExample,
    fixture: &Fixture,
    envs: &[(&str, &str)],
) -> Result<Output, Box<dyn Error>> {
    let stub_directory = fixture.stub_directory()?;
    run_bash_example(example, fixture, Some(stub_directory.as_path()), envs).await
}
