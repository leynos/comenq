//! Behavioural checks for the client examples in the users' guide.
//!
//! The loader in `test-support` supplies the marked examples. Client commands
//! are executed against an isolated Unix-socket daemon. Operational examples
//! that install packages, manage services, or need host networking are listed
//! explicitly and are not executed.

use comenq_lib::CommentRequest;
use comenq_lib::protocol::{AwaitEvent, PendingEntry, Request, Response};
use std::collections::HashMap;
use std::error::Error;
use std::io;
use std::mem;
use std::path::Path;
use std::process::{Output, Stdio};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use test_support::doc_examples::{DocExample, parse};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::process::Command;
use tokio::task::JoinHandle;

const USERS_GUIDE: &str = include_str!("../../../docs/users-guide.md");
const COMMENT_URL: &str = "https://github.com/owner/repository/pull/123#issuecomment-1";
const ENTRY_ID: &str = "1a2b3c4d";

/// Examples that execute safely against the fixture daemon.
const EXECUTABLE: [&str; 5] = [
    "queue-comment",
    "queue-management",
    "await",
    "await-capture",
    "hist",
];

/// Examples that document installation, service, or host-network operations.
const OPERATIONAL: [&str; 19] = [
    "install-packages",
    "install-source",
    "verify-install",
    "config-file",
    "token-rotation",
    "token-file-flag",
    "user-service-install",
    "user-service-linger",
    "foreground-stop",
    "foreground-run",
    "system-token-install",
    "system-token-config",
    "system-restart",
    "systemd-drop-in-edit",
    "systemd-drop-in",
    "systemd-drop-in-restart",
    "systemd-group",
    "client-socket",
    "metrics-curl",
];

/// A fake daemon socket plus the requests it received.
struct Fixture {
    /// Kept alive so the socket path outlives the test.
    _directory: TempDir,
    socket: std::path::PathBuf,
    requests: Arc<Mutex<Vec<Request>>>,
    server: JoinHandle<()>,
}

impl Fixture {
    /// Bind a socket and start a one-connection-at-a-time fake daemon.
    async fn new() -> Result<Self, Box<dyn Error>> {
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
    fn take_requests(&self) -> Vec<Request> {
        mem::take(&mut *self.requests.lock().expect("lock fixture requests"))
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
        if stream.read_to_end(&mut bytes).await.is_err() {
            continue;
        }
        let Ok(request) = serde_json::from_slice::<Request>(&bytes) else {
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

/// Execute one marked example with the fixture socket on `PATH` and in the
/// environment.
async fn run_example(example: &DocExample, fixture: &Fixture) -> Result<Output, Box<dyn Error>> {
    let binary = Path::new(env!("CARGO_BIN_EXE_comenq"));
    let binary_directory = binary.parent().expect("binary path has a parent");
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::iter::once(binary_directory.to_path_buf()).chain(std::env::split_paths(&inherited)),
    )?;
    Ok(Command::new("bash")
        .arg("-c")
        .arg(&example.body)
        .env("COMENQ_SOCKET", &fixture.socket)
        .env("PATH", path)
        .env("RUST_LOG", "off")
        .stdin(Stdio::null())
        .output()
        .await?)
}

/// Return the protocol operations a documented example must send.
fn expected_labels(identifier: &str) -> Vec<&'static str> {
    match identifier {
        "queue-comment" => vec!["put", "put"],
        "queue-management" => vec!["list", "bump", "bust", "del"],
        "await" | "await-capture" => vec!["await"],
        "hist" => vec!["hist", "hist", "hist"],
        _ => panic!("no expected requests for example '{identifier}'"),
    }
}

/// Label one protocol request.
fn request_label(request: &Request) -> &'static str {
    match request {
        Request::Put { .. } => "put",
        Request::List => "list",
        Request::Bump { .. } => "bump",
        Request::Bust { .. } => "bust",
        Request::Del { .. } => "del",
        Request::Await { .. } => "await",
        Request::Hist { .. } => "hist",
    }
}

/// Check the observable output for an executed example.
fn assert_output(example: &DocExample, output: &Output) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    match example.identifier.as_str() {
        "await" | "await-capture" => assert_eq!(stdout, format!("{COMMENT_URL}\n")),
        "queue-comment" => assert!(stdout.contains(ENTRY_ID)),
        "queue-management" => assert!(stdout.contains(ENTRY_ID)),
        "hist" => assert!(stdout.contains("No posting history recorded.")),
        _ => panic!("no output assertion for example '{}'", example.identifier),
    }
}

#[test]
fn documented_toml_examples_parse() -> Result<(), Box<dyn Error>> {
    let examples = parse(USERS_GUIDE)?;
    for example in examples.iter().filter(|example| example.language == "toml") {
        toml::from_str::<toml::Table>(&example.body).map_err(|error| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("example '{}' is invalid TOML: {error}", example.identifier),
            )
        })?;
    }
    Ok(())
}

#[test]
fn documented_service_drop_in_has_expected_settings() -> Result<(), Box<dyn Error>> {
    let examples = parse(USERS_GUIDE)?;
    let example = examples
        .iter()
        .find(|example| example.identifier == "systemd-drop-in")
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "the systemd-drop-in example is missing",
            )
        })?;
    let settings = parse_ini(&example.body)?;
    assert_eq!(settings.get("RuntimeDirectory").copied(), Some("comenq"));
    assert_eq!(settings.get("RuntimeDirectoryMode").copied(), Some("0750"));
    assert_eq!(settings.get("StateDirectory").copied(), Some("comenq"));
    assert_eq!(settings.get("StateDirectoryMode").copied(), Some("0700"));
    Ok(())
}

/// Parse the service drop-in's `[Service]` settings.
fn parse_ini(body: &str) -> Result<HashMap<&str, &str>, io::Error> {
    let mut settings = HashMap::new();
    let mut in_service = false;
    for line in body.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(section) = line
            .strip_prefix('[')
            .and_then(|value| value.strip_suffix(']'))
        {
            in_service = section == "Service";
            continue;
        }
        if !in_service {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "setting outside [Service]",
            ));
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "setting has no '='"))?;
        settings.insert(key.trim(), value.trim());
    }
    if !in_service {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "missing [Service] section",
        ));
    }
    Ok(settings)
}

#[tokio::test]
async fn documented_client_examples_execute_against_the_fixture() -> Result<(), Box<dyn Error>> {
    let examples = parse(USERS_GUIDE)?;
    let mut executed = 0;
    let mut classified_operational = 0;
    for example in &examples {
        if EXECUTABLE.contains(&example.identifier.as_str()) {
            let fixture = Fixture::new().await?;
            let output = run_example(example, &fixture).await?;
            assert!(
                output.status.success(),
                "example '{}' failed: {}",
                example.identifier,
                String::from_utf8_lossy(&output.stderr)
            );
            let labels: Vec<&str> = fixture.take_requests().iter().map(request_label).collect();
            assert_eq!(labels, expected_labels(&example.identifier));
            assert_output(example, &output);
            executed += 1;
        } else if OPERATIONAL.contains(&example.identifier.as_str()) {
            classified_operational += 1;
        } else {
            panic!(
                "example '{}' is neither executable nor classified as operational",
                example.identifier
            );
        }
    }
    assert_eq!(executed, EXECUTABLE.len());
    assert_eq!(classified_operational, OPERATIONAL.len());
    assert_eq!(executed + classified_operational, examples.len());
    Ok(())
}
