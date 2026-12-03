//! Exact command expectations for the operational guide examples.

use std::path::Path;

use super::doc_examples_support::FIXTURE_USER;
use test_support::doc_examples::DocExample;

/// Field separator used by the stub invocation log.
const FIELD_SEPARATOR: char = '\u{1f}';

/// Parse the stubbed command invocations from a fixture log.
pub(super) fn stub_invocations(log: &str) -> Vec<(String, Vec<String>)> {
    log.lines()
        .filter_map(|line| {
            let mut fields = line.split(FIELD_SEPARATOR);
            let name = fields.next()?.to_owned();
            let args = fields.map(str::to_owned).collect();
            Some((name, args))
        })
        .collect()
}

/// Build one expected stub invocation.
fn invocation(command: &str, args: &[&str]) -> (String, Vec<String>) {
    (
        command.to_owned(),
        args.iter().map(|argument| (*argument).to_owned()).collect(),
    )
}

/// Return the exact stub invocations a documented example must make.
pub(super) fn expected_invocations(
    example: &DocExample,
    home: &Path,
) -> Vec<(String, Vec<String>)> {
    let home = home.to_string_lossy();
    match example.identifier.as_str() {
        "install-packages-debian"
        | "install-packages-rpm"
        | "install-source"
        | "verify-install" => install_invocations(&example.identifier, &home),
        "user-service-install"
        | "user-service-start"
        | "user-service-linger"
        | "foreground-stop"
        | "foreground-run" => user_service_invocations(&example.identifier, &home),
        "system-service-install"
        | "system-token-install"
        | "system-restart"
        | "systemd-drop-in-edit"
        | "systemd-group" => system_service_invocations(&example.identifier),
        "token-file-flag" | "client-socket" | "metrics-curl" => {
            client_invocations(&example.identifier)
        }
        _ => panic!(
            "no expected invocations for example '{}'",
            example.identifier
        ),
    }
}

/// Return the installation example's invocations.
fn install_invocations(identifier: &str, home: &str) -> Vec<(String, Vec<String>)> {
    match identifier {
        "install-packages-debian" => vec![invocation(
            "sudo",
            &[
                "apt",
                "install",
                "./comenq_VERSION_ARCH.deb",
                "./comenqd_VERSION_ARCH.deb",
            ],
        )],
        "install-packages-rpm" => vec![invocation(
            "sudo",
            &[
                "dnf",
                "install",
                "./comenq-VERSION.ARCH.rpm",
                "./comenqd-VERSION.ARCH.rpm",
            ],
        )],
        "install-source" => vec![
            invocation("git", &["clone", "https://github.com/leynos/comenq.git"]),
            invocation("make", &["release", "APP=comenq"]),
            invocation("make", &["release", "APP=comenqd"]),
            invocation(
                "install",
                &[
                    "-Dm755",
                    "target/release/comenq",
                    &format!("{home}/.local/bin/comenq"),
                ],
            ),
            invocation(
                "install",
                &[
                    "-Dm755",
                    "target/release/comenqd",
                    &format!("{home}/.local/bin/comenqd"),
                ],
            ),
        ],
        "verify-install" => vec![
            invocation("comenq", &["--help"]),
            invocation("comenqd", &["--help"]),
        ],
        _ => panic!("no install invocations for '{identifier}'"),
    }
}

/// Return the user-service example's invocations.
fn user_service_invocations(identifier: &str, home: &str) -> Vec<(String, Vec<String>)> {
    match identifier {
        "user-service-install" => vec![
            invocation(
                "install",
                &[
                    "-Dm644",
                    "packaging/linux/comenqd-user.service",
                    &format!("{home}/.config/systemd/user/comenqd.service"),
                ],
            ),
            invocation(
                "install",
                &[
                    "-Dm600",
                    "packaging/config/comenqd-user.toml",
                    &format!("{home}/.config/comenqd/config.toml"),
                ],
            ),
            invocation(
                "install",
                &[
                    "-m600",
                    "/path/to/token",
                    &format!("{home}/.config/comenqd/token"),
                ],
            ),
        ],
        "user-service-start" => vec![
            invocation("systemctl", &["--user", "daemon-reload"]),
            invocation(
                "systemctl",
                &["--user", "enable", "--now", "comenqd.service"],
            ),
            invocation("systemctl", &["--user", "status", "comenqd.service"]),
        ],
        "user-service-linger" => {
            vec![invocation("loginctl", &["enable-linger", FIXTURE_USER])]
        }
        "foreground-stop" => vec![invocation(
            "systemctl",
            &["--user", "stop", "comenqd.service"],
        )],
        "foreground-run" => vec![invocation(
            "comenqd",
            &[
                "--config",
                &format!("{home}/.config/comenqd/config.toml"),
                "--github-token-file",
                &format!("{home}/.config/comenqd/token"),
            ],
        )],
        _ => panic!("no user-service invocations for '{identifier}'"),
    }
}

/// Return the system-service example's invocations.
fn system_service_invocations(identifier: &str) -> Vec<(String, Vec<String>)> {
    match identifier {
        "system-service-install" => vec![
            invocation("sudo", &["bash", "packaging/linux/preinstall.sh"]),
            invocation(
                "sudo",
                &[
                    "install",
                    "-Dm644",
                    "packaging/linux/comenqd.service",
                    "/etc/systemd/system/comenqd.service",
                ],
            ),
            invocation(
                "sudo",
                &[
                    "install",
                    "-Dm644",
                    "packaging/config/comenqd.toml",
                    "/etc/comenqd/config.toml",
                ],
            ),
            invocation("sudo", &["systemctl", "daemon-reload"]),
            invocation("sudo", &["systemctl", "enable", "comenqd.service"]),
        ],
        "system-token-install" => vec![
            invocation(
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
            invocation(
                "sudo",
                &[
                    "install",
                    "-m",
                    "640",
                    "-o",
                    "root",
                    "-g",
                    "comenq",
                    "/path/to/token",
                    "/etc/comenqd/token",
                ],
            ),
        ],
        "system-restart" => vec![
            invocation("sudo", &["systemctl", "restart", "comenqd.service"]),
            invocation("sudo", &["systemctl", "status", "comenqd.service"]),
            invocation(
                "sudo",
                &["journalctl", "-u", "comenqd.service", "--since", "today"],
            ),
        ],
        "systemd-drop-in-edit" => {
            vec![invocation(
                "sudo",
                &["systemctl", "edit", "comenqd.service"],
            )]
        }
        "systemd-group" => vec![invocation("sudo", &["usermod", "-aG", "comenq", "USER"])],
        _ => panic!("no system-service invocations for '{identifier}'"),
    }
}

/// Return the client and host example's invocations.
fn client_invocations(identifier: &str) -> Vec<(String, Vec<String>)> {
    match identifier {
        "token-file-flag" => vec![invocation(
            "comenqd",
            &[
                "--config",
                "/etc/comenqd/config.toml",
                "--github-token-file",
                "/run/credentials/comenqd/token",
            ],
        )],
        "client-socket" => vec![
            invocation("comenq", &["list"]),
            invocation("comenq", &["--socket", "/run/comenq/comenq.sock", "list"]),
        ],
        "metrics-curl" => vec![invocation("curl", &["http://127.0.0.1:9000/metrics"])],
        _ => panic!("no client invocations for '{identifier}'"),
    }
}
