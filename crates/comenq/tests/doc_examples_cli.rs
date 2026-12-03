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
use std::path::Path;
use std::process::Output;
use test_support::doc_examples::{DocExample, parse};
use test_support::fixture_fs::read_file;

const USERS_GUIDE: &str = include_str!("../../../docs/users-guide.md");

/// Top-level keys accepted by the daemon configuration schema.
const KNOWN_CONFIG_KEYS: [&str; 9] = [
    "github_token",
    "github_token_file",
    "github_token_files",
    "socket_path",
    "queue_path",
    "cooldown_period_seconds",
    "cooldown_flutter_seconds",
    "restart_min_delay_ms",
    "github_api_timeout_secs",
];

/// Examples that execute safely against the fixture daemon.
const EXECUTABLE: [&str; 5] = [
    "queue-comment",
    "queue-management",
    "await",
    "await-capture",
    "hist",
];

/// Examples that document installation, service, or host-network operations.
const OPERATIONAL: [&str; 21] = [
    "install-packages-debian",
    "install-packages-rpm",
    "install-source",
    "verify-install",
    "config-file",
    "token-rotation",
    "token-file-flag",
    "user-service-install",
    "user-service-start",
    "user-service-linger",
    "foreground-stop",
    "foreground-run",
    "system-token-install",
    "system-token-config",
    "system-restart",
    "system-service-install",
    "systemd-drop-in-edit",
    "systemd-drop-in",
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
            parse_toml_example(example)?;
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

/// Parse one documented TOML snippet with contextual errors.
fn parse_toml_example(example: &DocExample) -> Result<(), Box<dyn Error>> {
    if example.body.trim().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("example '{}' has an empty TOML body", example.identifier),
        )
        .into());
    }
    let table = toml::from_str::<toml::Table>(&example.body).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("example '{}' is invalid TOML: {error}", example.identifier),
        )
    })?;
    for key in table.keys() {
        if !KNOWN_CONFIG_KEYS.contains(&key.as_str()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "example '{}' has unknown configuration key '{key}'",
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
        parse_toml_example(example)?;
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
    assert_eq!(settings.len(), 4);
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
    let log = String::from_utf8(read_file(&fixture.stub_log())?)?;
    assert_eq!(stub_invocations(&log), expected_invocations(example));
    Ok(())
}

/// Parse the stubbed command invocations from a fixture log.
fn stub_invocations(log: &str) -> Vec<(String, String)> {
    log.lines()
        .filter_map(|line| {
            let (path, args) = line.split_once(' ')?;
            let name = Path::new(path).file_name()?.to_str()?.to_owned();
            Some((name, args.to_owned()))
        })
        .collect()
}

/// Build one expected stub invocation.
fn invocation(command: &str, args: impl Into<String>) -> (String, String) {
    (command.to_owned(), args.into())
}

/// Return the exact stub invocations a documented example must make.
#[expect(
    clippy::too_many_lines,
    reason = "one exhaustive table of documented stub invocations"
)]
fn expected_invocations(example: &DocExample) -> Vec<(String, String)> {
    let home = std::env::var("HOME").unwrap_or_default();
    let user = std::env::var("USER").unwrap_or_default();
    match example.identifier.as_str() {
        "install-packages-debian" => vec![invocation(
            "sudo",
            "apt install ./comenq_VERSION_ARCH.deb ./comenqd_VERSION_ARCH.deb",
        )],
        "install-packages-rpm" => vec![invocation(
            "sudo",
            "dnf install ./comenq-VERSION.ARCH.rpm ./comenqd-VERSION.ARCH.rpm",
        )],
        "install-source" => vec![
            invocation("git", "clone https://github.com/leynos/comenq.git"),
            invocation("make", "release APP=comenq"),
            invocation("make", "release APP=comenqd"),
            invocation(
                "install",
                format!("-Dm755 target/release/comenq {home}/.local/bin/comenq"),
            ),
            invocation(
                "install",
                format!("-Dm755 target/release/comenqd {home}/.local/bin/comenqd"),
            ),
        ],
        "verify-install" => vec![
            invocation("comenq", "--help"),
            invocation("comenqd", "--help"),
        ],
        "token-file-flag" => vec![invocation(
            "comenqd",
            "--config /etc/comenqd/config.toml \
             --github-token-file /run/credentials/comenqd/token",
        )],
        "user-service-install" => vec![
            invocation(
                "install",
                format!(
                    "-Dm644 packaging/linux/comenqd-user.service \
                     {home}/.config/systemd/user/comenqd.service"
                ),
            ),
            invocation(
                "install",
                format!(
                    "-Dm600 packaging/config/comenqd-user.toml \
                     {home}/.config/comenqd/config.toml"
                ),
            ),
            invocation(
                "install",
                format!("-m600 /path/to/token {home}/.config/comenqd/token"),
            ),
        ],
        "user-service-start" => vec![
            invocation("systemctl", "--user daemon-reload"),
            invocation("systemctl", "--user enable --now comenqd.service"),
            invocation("systemctl", "--user status comenqd.service"),
        ],
        "user-service-linger" => vec![invocation("loginctl", format!("enable-linger {user}"))],
        "foreground-stop" => vec![invocation("systemctl", "--user stop comenqd.service")],
        "foreground-run" => vec![invocation(
            "comenqd",
            format!(
                "--config {home}/.config/comenqd/config.toml \
                 --github-token-file {home}/.config/comenqd/token"
            ),
        )],
        "system-service-install" => vec![
            invocation("sudo", "bash packaging/linux/preinstall.sh"),
            invocation(
                "sudo",
                "install -Dm644 packaging/linux/comenqd.service \
                 /etc/systemd/system/comenqd.service",
            ),
            invocation(
                "sudo",
                "install -Dm644 packaging/config/comenqd.toml \
                 /etc/comenqd/config.toml",
            ),
            invocation("sudo", "systemctl daemon-reload"),
            invocation("sudo", "systemctl enable comenqd.service"),
        ],
        "system-token-install" => vec![
            invocation("sudo", "install -d -m 750 -o root -g comenq /etc/comenqd"),
            invocation(
                "sudo",
                "install -m 640 -o root -g comenq /path/to/token /etc/comenqd/token",
            ),
        ],
        "system-restart" => vec![
            invocation("sudo", "systemctl restart comenqd.service"),
            invocation("sudo", "systemctl status comenqd.service"),
            invocation("sudo", "journalctl -u comenqd.service --since today"),
        ],
        "systemd-drop-in-edit" => vec![invocation("sudo", "systemctl edit comenqd.service")],
        "systemd-group" => vec![invocation("sudo", "usermod -aG comenq USER")],
        "client-socket" => vec![
            invocation("comenq", "list"),
            invocation("comenq", "--socket /run/comenq/comenq.sock list"),
        ],
        "metrics-curl" => vec![invocation("curl", "http://127.0.0.1:9000/metrics")],
        _ => panic!(
            "no expected invocations for example '{}'",
            example.identifier
        ),
    }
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
        assert!(
            !example.body.trim().is_empty(),
            "example '{}' has an empty body",
            example.identifier
        );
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
