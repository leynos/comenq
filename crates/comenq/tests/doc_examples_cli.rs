//! Behavioural checks for the client examples in the users' guide.
//!
//! The loader in `test-support` supplies the marked examples. Client commands
//! run against an isolated Unix-socket daemon. Operational examples run in a
//! temporary directory with stubbed privileged commands, or are validated as
//! configuration snippets.

mod doc_examples_support;

use comenq_lib::protocol::Request;
use doc_examples_support::{COMMENT_URL, ENTRY_ID, Fixture, run_example, run_operational_example};
use std::collections::HashMap;
use std::error::Error;
use std::io;
use std::process::Output;
use test_support::doc_examples::{DocExample, parse};
use test_support::fixture_fs::read_file;

const USERS_GUIDE: &str = include_str!("../../../docs/users-guide.md");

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

/// Validate a non-Bash operational example through its parser.
fn validate_configuration_example(example: &DocExample) -> Result<(), Box<dyn Error>> {
    match example.language.as_str() {
        "toml" => {
            toml::from_str::<toml::Table>(&example.body).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("example '{}' is invalid TOML: {error}", example.identifier),
                )
            })?;
        }
        "ini" => {
            parse_ini(&example.body)?;
        }
        language => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "example '{}' has unsupported language '{language}'",
                    example.identifier
                ),
            )
            .into());
        }
    }
    Ok(())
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

/// Execute one marked client example and assert its requests and output.
async fn exercise_client_example(example: &DocExample) -> Result<(), Box<dyn Error>> {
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
    Ok(())
}

/// Exercise one operational Bash example with stubbed privileged commands.
async fn exercise_operational_bash(example: &DocExample) -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new().await?;
    let output = run_operational_example(example, &fixture).await?;
    assert!(
        output.status.success(),
        "operational example '{}' failed: {}",
        example.identifier,
        String::from_utf8_lossy(&output.stderr)
    );
    assert_stub_arguments(example, &fixture)?;
    Ok(())
}

/// Assert the arguments a stubbed example passes to its command.
fn assert_stub_arguments(example: &DocExample, fixture: &Fixture) -> Result<(), Box<dyn Error>> {
    if example.identifier == "client-socket" {
        let log = String::from_utf8(read_file(&fixture.stub_log())?)?;
        assert!(log.contains("comenq list"));
        assert!(log.contains("--socket /run/comenq/comenq.sock list"));
    }
    Ok(())
}

/// Exercise one operational example with stubs or content validation.
async fn exercise_operational_example(example: &DocExample) -> Result<(), Box<dyn Error>> {
    if example.language == "bash" {
        exercise_operational_bash(example).await
    } else {
        validate_configuration_example(example)
    }
}

#[tokio::test]
async fn documented_client_examples_execute_against_the_fixture() -> Result<(), Box<dyn Error>> {
    let examples = parse(USERS_GUIDE)?;
    let mut executed = 0;
    let mut classified_operational = 0;
    for example in &examples {
        if EXECUTABLE.contains(&example.identifier.as_str()) {
            exercise_client_example(example).await?;
            executed += 1;
        } else if OPERATIONAL.contains(&example.identifier.as_str()) {
            exercise_operational_example(example).await?;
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
