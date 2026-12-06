//! Exact command expectations for the operational guide examples.
//!
//! Stub logs record the command name, working directory, `COMENQD_QUEUE_PATH`,
//! and argument vector; `stub_invocations` maps them to `StubInvocation`.
//! `expected_invocations` builds the exact expectation for each identifier,
//! using `FIXTURE_USER` and the stub log supplied by `doc_examples_support`.

use std::path::{Path, PathBuf};

use super::doc_examples_support::FIXTURE_USER;
use test_support::doc_examples::DocExample;

/// Field separator used by the stub invocation log.
const FIELD_SEPARATOR: char = '\u{1f}';

/// One command invocation recorded by a fixture stub.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct StubInvocation {
    /// Executable basename.
    name: String,
    /// Working directory when the command ran.
    cwd: PathBuf,
    /// Value of `COMENQD_QUEUE_PATH`, or empty when it was unset.
    queue_path: String,
    /// Arguments after the executable name.
    args: Vec<String>,
}

impl StubInvocation {
    /// Report whether this invocation ran `command`.
    pub(super) fn is_command(&self, command: &str) -> bool {
        self.name == command
    }
}

/// Restore a log field, undoing the newline escaping in `LOG_INVOCATION`.
fn decode_field(field: &str) -> String {
    field.replace('\u{1e}', "\n")
}

/// Parse the stubbed command invocations from a fixture log.
pub(super) fn stub_invocations(log: &str) -> Vec<StubInvocation> {
    log.lines()
        .filter_map(|line| {
            let mut fields = line.split(FIELD_SEPARATOR);
            let name = decode_field(fields.next()?);
            let cwd = PathBuf::from(decode_field(fields.next()?));
            let queue_path = decode_field(fields.next()?);
            let args = fields.map(decode_field).collect();
            Some(StubInvocation {
                name,
                cwd,
                queue_path,
                args,
            })
        })
        .collect()
}

/// Build expected invocations anchored at the fixture directories.
struct Expected {
    /// Fixture working directory.
    root: PathBuf,
    /// Checkout created by the `git clone` stub.
    checkout: PathBuf,
    /// Fixture home directory.
    home: PathBuf,
    /// Default user-service queue path.
    queue_path: String,
}

impl Expected {
    /// Anchor expectations at the fixture root and home.
    fn new(root: &Path, home: &Path, queue_path: Option<&Path>) -> Self {
        let queue_path = queue_path.map_or_else(
            || {
                home.join(".local/state/comenq/queue")
                    .to_string_lossy()
                    .into_owned()
            },
            |path| path.to_string_lossy().into_owned(),
        );
        Self {
            root: root.to_path_buf(),
            checkout: root.join("comenq"),
            home: home.to_path_buf(),
            queue_path,
        }
    }

    /// Build an invocation that runs in the fixture root.
    fn at_root(&self, name: &str, args: &[&str]) -> StubInvocation {
        self.build(name, &self.root, "", args)
    }

    /// Build an invocation that runs in the cloned checkout.
    fn in_checkout(&self, name: &str, args: &[&str]) -> StubInvocation {
        self.build(name, &self.checkout, "", args)
    }

    /// Build an invocation that uses the user-service queue.
    fn with_user_service_queue(&self, name: &str, args: &[&str]) -> StubInvocation {
        self.build(name, &self.root, &self.queue_path, args)
    }

    /// Return a path below the fixture home directory.
    fn home_path(&self, suffix: &str) -> String {
        self.home.join(suffix).to_string_lossy().into_owned()
    }

    /// Build one invocation.
    fn build(&self, name: &str, cwd: &Path, queue_path: &str, args: &[&str]) -> StubInvocation {
        StubInvocation {
            name: name.to_owned(),
            cwd: cwd.to_path_buf(),
            queue_path: queue_path.to_owned(),
            args: args.iter().map(|argument| (*argument).to_owned()).collect(),
        }
    }
}

/// Return the exact stub invocations a documented example must make.
pub(super) fn expected_invocations(
    example: &DocExample,
    root: &Path,
    home: &Path,
) -> Vec<StubInvocation> {
    expected_for(example, &Expected::new(root, home, None))
}

/// Return the exact invocations with an explicit user-service queue path.
pub(super) fn expected_invocations_with_queue(
    example: &DocExample,
    root: &Path,
    home: &Path,
    queue_path: &Path,
) -> Vec<StubInvocation> {
    expected_for(example, &Expected::new(root, home, Some(queue_path)))
}

/// Return the exact invocations from an expectation context.
fn expected_for(example: &DocExample, expected: &Expected) -> Vec<StubInvocation> {
    match example.identifier.as_str() {
        "install-packages-debian"
        | "install-packages-rpm"
        | "install-source"
        | "verify-install" => install_invocations(&example.identifier, expected),
        "user-service-install"
        | "user-service-start"
        | "user-service-linger"
        | "foreground-stop"
        | "foreground-run" => user_service_invocations(&example.identifier, expected),
        "system-service-install"
        | "system-token-install"
        | "system-restart"
        | "systemd-drop-in-edit"
        | "systemd-group" => system_service_invocations(&example.identifier, expected),
        "token-file-flag" | "client-socket" | "metrics-curl" => {
            client_invocations(&example.identifier, expected)
        }
        _ => panic!(
            "no expected invocations for example '{}'",
            example.identifier
        ),
    }
}

/// Return the installation example's invocations.
fn install_invocations(identifier: &str, expected: &Expected) -> Vec<StubInvocation> {
    match identifier {
        "install-packages-debian" => vec![expected.at_root(
            "sudo",
            &[
                "apt",
                "install",
                "./comenq_VERSION_ARCH.deb",
                "./comenqd_VERSION_ARCH.deb",
            ],
        )],
        "install-packages-rpm" => vec![expected.at_root(
            "sudo",
            &[
                "dnf",
                "install",
                "./comenq-VERSION.ARCH.rpm",
                "./comenqd-VERSION.ARCH.rpm",
            ],
        )],
        "install-source" => vec![
            expected.at_root("git", &["clone", "https://github.com/leynos/comenq.git"]),
            expected.in_checkout("make", &["release", "APP=comenq"]),
            expected.in_checkout("make", &["release", "APP=comenqd"]),
            expected.in_checkout(
                "install",
                &[
                    "-Dm755",
                    "target/release/comenq",
                    &expected.home_path(".local/bin/comenq"),
                ],
            ),
            expected.in_checkout(
                "install",
                &[
                    "-Dm755",
                    "target/release/comenqd",
                    &expected.home_path(".local/bin/comenqd"),
                ],
            ),
        ],
        "verify-install" => vec![
            expected.at_root("comenq", &["--help"]),
            expected.at_root("comenqd", &["--help"]),
        ],
        _ => panic!("no install invocations for '{identifier}'"),
    }
}

/// Return the user-service example's invocations.
fn user_service_invocations(identifier: &str, expected: &Expected) -> Vec<StubInvocation> {
    match identifier {
        "user-service-install" => vec![
            expected.at_root(
                "install",
                &[
                    "-Dm644",
                    "packaging/linux/comenqd-user.service",
                    &expected.home_path(".config/systemd/user/comenqd.service"),
                ],
            ),
            expected.at_root(
                "install",
                &[
                    "-Dm600",
                    "packaging/config/comenqd-user.toml",
                    &expected.home_path(".config/comenqd/config.toml"),
                ],
            ),
            expected.at_root(
                "install",
                &[
                    "-m600",
                    "/path/to/token",
                    &expected.home_path(".config/comenqd/token"),
                ],
            ),
        ],
        "user-service-start" => vec![
            expected.at_root("systemctl", &["--user", "daemon-reload"]),
            expected.at_root(
                "systemctl",
                &["--user", "enable", "--now", "comenqd.service"],
            ),
            expected.at_root("systemctl", &["--user", "status", "comenqd.service"]),
        ],
        "user-service-linger" => {
            vec![expected.at_root("loginctl", &["enable-linger", FIXTURE_USER])]
        }
        "foreground-stop" => {
            vec![expected.at_root("systemctl", &["--user", "stop", "comenqd.service"])]
        }
        "foreground-run" => vec![
            expected.at_root(
                "systemctl",
                &[
                    "--user",
                    "show",
                    "comenqd.service",
                    "--property=Environment",
                    "--value",
                ],
            ),
            expected.with_user_service_queue(
                "comenqd",
                &[
                    "--config",
                    &expected.home_path(".config/comenqd/config.toml"),
                    "--github-token-file",
                    &expected.home_path(".config/comenqd/token"),
                ],
            ),
        ],
        _ => panic!("no user-service invocations for '{identifier}'"),
    }
}

/// Return the system-service example's invocations.
fn system_service_invocations(identifier: &str, expected: &Expected) -> Vec<StubInvocation> {
    match identifier {
        "system-service-install" => vec![
            expected.at_root("sudo", &["bash", "packaging/linux/preinstall.sh"]),
            expected.at_root(
                "sudo",
                &[
                    "install",
                    "-Dm644",
                    "packaging/linux/comenqd.service",
                    "/etc/systemd/system/comenqd.service",
                ],
            ),
            expected.at_root(
                "sudo",
                &[
                    "install",
                    "-Dm644",
                    "packaging/config/comenqd.toml",
                    "/etc/comenqd/config.toml",
                ],
            ),
            expected.at_root("sudo", &["systemctl", "daemon-reload"]),
            expected.at_root("sudo", &["systemctl", "enable", "comenqd.service"]),
        ],
        "system-token-install" => vec![
            expected.at_root(
                "sudo",
                &[
                    "install",
                    "-d",
                    "-m",
                    "750",
                    "-o",
                    "root",
                    "-g",
                    "comenq",
                    "/etc/comenqd",
                ],
            ),
            expected.at_root(
                "sudo",
                &[
                    "install",
                    "-m",
                    "600",
                    "-o",
                    "comenq",
                    "-g",
                    "comenq",
                    "/path/to/token",
                    "/etc/comenqd/token",
                ],
            ),
        ],
        "system-restart" => vec![
            expected.at_root("sudo", &["systemctl", "restart", "comenqd.service"]),
            expected.at_root("sudo", &["systemctl", "status", "comenqd.service"]),
            expected.at_root(
                "sudo",
                &["journalctl", "-u", "comenqd.service", "--since", "today"],
            ),
        ],
        "systemd-drop-in-edit" => {
            vec![expected.at_root("sudo", &["systemctl", "edit", "comenqd.service"])]
        }
        "systemd-group" => vec![expected.at_root("sudo", &["usermod", "-aG", "comenq", "USER"])],
        _ => panic!("no system-service invocations for '{identifier}'"),
    }
}

/// Return the client and host example's invocations.
fn client_invocations(identifier: &str, expected: &Expected) -> Vec<StubInvocation> {
    match identifier {
        "token-file-flag" => vec![expected.at_root(
            "comenqd",
            &[
                "--config",
                "/etc/comenqd/config.toml",
                "--github-token-file",
                "/run/credentials/comenqd/token",
            ],
        )],
        "client-socket" => vec![
            expected.at_root("comenq", &["list"]),
            expected.at_root("comenq", &["--socket", "/run/comenq/comenq.sock", "list"]),
        ],
        "metrics-curl" => vec![expected.at_root("curl", &["http://127.0.0.1:9000/metrics"])],
        _ => panic!("no client invocations for '{identifier}'"),
    }
}
