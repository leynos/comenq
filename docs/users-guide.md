# Users' guide

This guide documents the Comenq 0.4.0 release line for people who install and
operate it. It covers installation, daemon configuration, and day-to-day use of
the `comenqd` daemon and the `comenq` client. Comenq queues GitHub pull request
comments locally and posts them in order, enforcing a cooling-off period
between posts.

Comenq is pre-1.0 software and is not published on crates.io. Command names,
configuration keys, and the wire protocol may change between releases. Install
the client and daemon from the same release: a mismatched pair cannot always
decode each other's requests.

## Install Comenq

Comenq runs on Linux on x86-64 (`amd64`) or Arm64 (`arm64`). The daemon and
client can run manually, but the packaged services need systemd. Posting
comments needs a GitHub token with write access to pull requests in every
target repository.

Comenq does not yet publish a release, so no release package is available.
Build from source below until a release is published. When a release is
published, it provides Debian (`.deb`) and RPM (`.rpm`) packages for `comenq`
and `comenqd`. Download both packages for the host architecture from the same
GitHub release, then install them with the distribution tool; replace the
placeholders with the downloaded filenames.

The packages install the binaries, their manual pages, and the licence. They do
not install the systemd units, configuration, or service account; the service
sections below install those from a checkout.

On Debian or Ubuntu:

<!-- tested-example: install-packages-debian -->
```bash
sudo apt install ./comenq_VERSION_ARCH.deb ./comenqd_VERSION_ARCH.deb
```

On Fedora, Rocky Linux, or another RPM-based distribution:

<!-- tested-example: install-packages-rpm -->
```bash
sudo dnf install ./comenq-VERSION.ARCH.rpm ./comenqd-VERSION.ARCH.rpm
```

Building from source needs a Rust toolchain. The repository's
`rust-toolchain.toml` pins a dated nightly, which `rustup` selects
automatically inside the checkout. Build each optimized binary with the
Makefile; it builds one binary per invocation:

<!-- tested-example: install-source -->
```bash
git clone https://github.com/leynos/comenq.git
cd comenq
make release APP=comenq
make release APP=comenqd
install -Dm755 target/release/comenq ~/.local/bin/comenq
install -Dm755 target/release/comenqd ~/.local/bin/comenqd
```

Ensure `~/.local/bin` is on `PATH`, then verify that both commands resolve:

<!-- tested-example: verify-install -->
```bash
command -v comenq comenqd
comenq --help
comenqd --help
```

`make build` produces a debug binary under `target/debug/`; set `APP=comenqd`
to build the daemon.

## Understand the daemon and the queue

`comenqd` is a long-running daemon. It owns the persistent queue and the
posting-history log, posts one comment at a time, and enforces the cooling-off
period between posts. `comenq` is a thin client: it sends one request over a
Unix domain socket, prints the result, and exits.

The queue survives daemon restarts. Every pending comment is stored as a JSON
file beneath `queue_path`, and the posting history is appended to
`<queue_path>/history.jsonl`. A comment stays queued until GitHub confirms the
post, so delivery is at least once. A failed attempt remains queued and is
retried after a full cooldown. `del` leaves a small record, without the comment
text, in `<queue_path>/await-deletions/`; `isdone` reads it.

Each comment receives a deterministic eight-character hexadecimal identifier
when it is enqueued. Use that identifier with the queue-management commands and
with `await`.

By default, the daemon waits 960 seconds (16 minutes) between posts. A fresh
comment also waits one full cooldown plus its flutter from enqueue, even when
the queue is idle. The `--now` option removes that fresh-comment delay, but it
does not let a comment overtake the queue or an existing cooldown.

## Configure the daemon

The daemon merges four configuration sources. Each earlier source overrides the
later ones, so the precedence is:

1. command-line flag,
2. `COMENQD_*` environment variable,
3. configuration file,
4. built-in default.

The default configuration file is `/etc/comenqd/config.toml`. Pass
`--config FILE` to load a different file. Command-line flags exist for
`--config`, `--github-token`, `--github-token-file`, `--socket-path`,
`--queue-path`, `--cooldown-period-seconds`, and `--github-api-timeout-secs`;
every other setting is file- or environment-only.

| Setting                    | Command-line option         | Environment variable               | Default                              | Purpose                                   |
| -------------------------- | --------------------------- | ---------------------------------- | ------------------------------------ | ----------------------------------------- |
| `github_token`             | `--github-token`            | `COMENQD_GITHUB_TOKEN`             | empty; another token source required | Inline GitHub Personal Access Token (PAT) |
| `github_token_file`        | `--github-token-file`       | `COMENQD_GITHUB_TOKEN_FILE`        | unset                                | Path to one PAT file                      |
| `github_token_files`       | none                        | `COMENQD_GITHUB_TOKEN_FILES`       | empty list                           | Ordered PAT files for rotation            |
| `socket_path`              | `--socket-path`             | `COMENQD_SOCKET_PATH`              | user runtime path, else system path  | Unix domain socket for clients            |
| `queue_path`               | `--queue-path`              | `COMENQD_QUEUE_PATH`               | `/var/lib/comenq/queue`              | Directory holding the persistent queue    |
| `cooldown_period_seconds`  | `--cooldown-period-seconds` | `COMENQD_COOLDOWN_PERIOD_SECONDS`  | `960`                                | Minimum spacing between posts             |
| `cooldown_flutter_seconds` | none                        | `COMENQD_COOLDOWN_FLUTTER_SECONDS` | `0`                                  | Maximum random delay sampled at enqueue   |
| `restart_min_delay_ms`     | none                        | `COMENQD_RESTART_MIN_DELAY_MS`     | `100`                                | Minimum delay between supervised restarts |
| `github_api_timeout_secs`  | `--github-api-timeout-secs` | `COMENQD_GITHUB_API_TIMEOUT_SECS`  | `30`                                 | GitHub API request timeout                |

_Table 1: Daemon configuration sources and defaults._

Environment values use TOML syntax. Numbers need no quotes, and
`COMENQD_GITHUB_TOKEN_FILES` must be a TOML array such as
`["/path/one", "/path/two"]`; a comma-separated value is rejected as invalid
configuration. Empty values are passed through so validation can reject them
with a clear message instead of treating them as unset.

Variable-name matching ignores ASCII case, as in earlier releases. When an
installation exports several casings of one variable, the documented upper-case
spelling supplies the value, so the result does not depend on hash or
enumeration order.

A configuration file can set any subset of the settings; omitted values use the
defaults:

<!-- tested-example: config-file -->
```toml
github_token_file = "/etc/comenqd/token"
socket_path = "/run/comenq/comenq.sock"
queue_path = "/var/lib/comenq/queue"
cooldown_period_seconds = 960
cooldown_flutter_seconds = 0
github_api_timeout_secs = 30
```

The configuration file must exist, even when every setting uses a default. For
a manual run, create an empty file or copy `packaging/config/comenqd.toml`.

Logging is controlled by the `RUST_LOG` environment variable using `tracing`
filter syntax, for example
`RUST_LOG=debug comenqd --config /etc/comenqd/config.toml`. The daemon writes
logs to standard output; the packaged units pass them to the systemd journal.

## Supply GitHub tokens

The daemon refuses to start unless it resolves at least one non-empty token.
Token sources are applied in this order:

1. `--github-token` wins over every other source and clears any configured file
   or rotation pool.
2. `--github-token-file FILE` selects one file and clears any configured
   rotation pool.
3. A non-empty `github_token_files` list is used as a rotation pool.
4. `github_token_file` overrides the inline `github_token`.
5. `github_token` is used as a pool of one.

A selected file must be readable, and its trimmed contents must be non-empty.
Every token file is limited to 64 KiB. A leading `${VAR}` placeholder in a file
path expands from the daemon environment, which lets a systemd unit reference
`${CREDENTIALS_DIRECTORY}/token`.

To rotate posts across several identities, store one PAT in each restricted
file and list the files in the order the daemon must use them:

<!-- tested-example: token-rotation -->
```toml
github_token_files = [
  "/home/user/pandalump-token",
  "/home/user/buzzybee-token",
]
```

Posts use the successor of the token in the latest posting-history record,
wrapping to the first configured token at the end. The latest record determines
the next token, including after a restart. An empty or unreadable history, or a
hash that no longer matches the configured pool, starts with the first token. A
single token continues to work as a pool of one.

Prefer token files over the inline `github_token` setting: an inline token can
appear in shell history and in the process list. Restrict each token file to
the account or service user that runs the daemon, with mode `0600` owned by
that account. Do not grant read access to a group that also grants client
socket access.

To select a token file explicitly, use the `--github-token-file FILE` form:

<!-- tested-example: token-file-flag -->
```bash
comenqd --config /etc/comenqd/config.toml \
  --github-token-file /run/credentials/comenqd/token
```

The file path overrides configured single-token paths and a token pool;
`--github-token` still wins if both command-line options are supplied.

## Run the daemon as a user service

The per-user service needs no root privileges. The unit and example
configuration are repository files, not package payloads, so run these commands
from a checkout of the matching release. Install the binaries as described in
Install Comenq, then install the unit, example configuration, and token file:

<!-- tested-example: user-service-install -->
```bash
install -Dm644 packaging/linux/comenqd-user.service \
  ~/.config/systemd/user/comenqd.service
install -Dm600 packaging/config/comenqd-user.toml \
  ~/.config/comenqd/config.toml
install -m600 /path/to/token ~/.config/comenqd/token
```

The user unit runs `%h/.local/bin/comenqd`. The source build above installs the
daemon there. If `comenqd` came from a package at `/usr/bin/comenqd`, change
the unit's `ExecStart` line to
`ExecStart=/usr/bin/comenqd --config %h/.config/comenqd/config.toml`, or
install a source-built binary at `~/.local/bin/comenqd`.

After installing the unit and choosing the daemon path, reload systemd and
start the service:

<!-- tested-example: user-service-start -->
```bash
systemctl --user daemon-reload
systemctl --user enable --now comenqd.service
systemctl --user status comenqd.service
```

The packaged configuration reads the token from the systemd credential provided
by the unit's `LoadCredential=token:%h/.config/comenqd/token` directive. Change
the source path in `LoadCredential` if the token is stored elsewhere. systemd
exposes the credential as `${CREDENTIALS_DIRECTORY}/token`, which the example
configuration selects through `github_token_file`. The token never enters the
unit file or the process environment.

`RuntimeDirectory=comenq` creates `$XDG_RUNTIME_DIR/comenq` with mode `0700`,
and the daemon's default socket is `$XDG_RUNTIME_DIR/comenq/comenq.sock`. The
unit sets `COMENQD_QUEUE_PATH=%S/comenq/queue`, where `%S` is the systemd user
state directory: `$XDG_STATE_HOME` when set, otherwise `~/.local/state`. The
unit's `StateDirectory=comenq` provisions that directory.

A user service normally stops when the last session for the user ends. To keep
it running while the user is logged out, enable lingering once:

<!-- tested-example: user-service-linger -->
```bash
loginctl enable-linger "$USER"
```

The user service started earlier owns the same queue. Stop it before starting a
foreground daemon so two workers cannot open one queue:

<!-- tested-example: foreground-stop -->
```bash
systemctl --user stop comenqd.service
```

Then start the daemon with the same configuration. The example configuration
selects `${CREDENTIALS_DIRECTORY}/token`, a placeholder that only a systemd
unit supplies, so pass the token file explicitly. The unit also supplies
`COMENQD_QUEUE_PATH`, which its manager resolves from `%S`; a foreground shell
does not inherit it. Read the unit's resolved value and pass it explicitly. The
value may hold several space-separated assignments, so select the queue path
from the assignment list:

<!-- tested-example: foreground-run -->
```bash
decode_environment() {
  local input=$1 char output=
  while [ -n "$input" ]; do
    char=${input:0:1}
    input=${input:1}
    if [ "$char" = '\' ]; then
      char=${input:0:1}
      input=${input:1}
      case $char in
        a) char=$'\a' ;;
        b) char=$'\b' ;;
        f) char=$'\f' ;;
        n) char=$'\n' ;;
        r) char=$'\r' ;;
        t) char=$'\t' ;;
        v) char=$'\v' ;;
        [0-7])
          # systemd prints other control characters as three-digit octal.
          printf -v char "\\$char${input:0:2}"
          input=${input:2}
          ;;
      esac
    fi
    output+=$char
  done
  printf '%s' "$output"
}

# systemd prints Environment as space-separated assignments. Print each
# assignment on its own line, keeping quoted entries together.
split_environment() {
  local input=$1 assignment= in_quotes=0 char escaped
  while [ -n "$input" ]; do
    char=${input:0:1}
    input=${input:1}
    case $char in
      \\)
        escaped=${input:0:1}
        input=${input:1}
        assignment+=$char$escaped
        ;;
      '"')
        in_quotes=$((1 - in_quotes))
        ;;
      ' ')
        if [ "$in_quotes" -eq 1 ]; then
          assignment+=$char
        else
          printf '%s\n' "$assignment"
          assignment=
        fi
        ;;
      *)
        assignment+=$char
        ;;
    esac
  done
  printf '%s\n' "$assignment"
}

environment=$(systemctl --user show comenqd.service \
  --property=Environment --value)
queue_path=
while IFS= read -r assignment; do
  case $assignment in
    COMENQD_QUEUE_PATH=*)
      # The sentinel keeps a trailing newline that command substitution
      # would otherwise strip.
      queue_path=$(decode_environment \
        "${assignment#COMENQD_QUEUE_PATH=}"; printf x)
      queue_path=${queue_path%x}
      ;;
  esac
done <<< "$(split_environment "$environment")"
if [ -n "$queue_path" ]; then
  COMENQD_QUEUE_PATH="$queue_path" \
    comenqd --config ~/.config/comenqd/config.toml \
    --github-token-file ~/.config/comenqd/token
else
  echo "comenqd.service does not set COMENQD_QUEUE_PATH" >&2
  # `! true` yields the non-zero status that a calling script needs, and
  # `set -e` ignores a command whose status is inverted with `!`.
  ! true
fi
```

When launched manually, `comenqd` creates missing parent components for its
socket path and sets each component it creates to mode `0700`. Existing parent
directories retain their current modes, so this does not alter a
systemd-provisioned `RuntimeDirectory`.

## Run the daemon as a system service

The `comenqd` package installs `/usr/bin/comenqd`, its manual page, and the
licence. It does not create the service account, install the unit, or install
the configuration. From a checkout of the matching release, run the
repository's pre-install script, install the unit and default configuration,
and enable the service:

<!-- tested-example: system-service-install -->
```bash
sudo bash packaging/linux/preinstall.sh
sudo install -Dm644 packaging/linux/comenqd.service \
  /etc/systemd/system/comenqd.service
sudo install -Dm644 packaging/config/comenqd.toml \
  /etc/comenqd/config.toml
sudo systemctl daemon-reload
sudo systemctl enable comenqd.service
```

The unit runs `/usr/bin/comenqd`. Install a source-built binary there instead.
If `ExecStart` points elsewhere, the `comenq` service account must be able to
traverse every parent directory and execute the binary; a home directory with
mode `0700` blocks that access.

The unit runs with `ProtectSystem=strict`, which makes most of the host file
system read-only. The unit in this repository does not provision its runtime or
state directories. Add a drop-in before the first start:

<!-- tested-example: systemd-drop-in-edit -->
```bash
sudo systemctl edit comenqd.service
```

<!-- tested-example: systemd-drop-in -->
```ini
[Service]
RuntimeDirectory=comenq
RuntimeDirectoryMode=0750
StateDirectory=comenq
StateDirectoryMode=0700
```

`RuntimeDirectory` creates `/run/comenq` for the default socket and removes it
when the service stops. `StateDirectory` creates `/var/lib/comenq` for the
queue and retains it across restarts. The service user owns both directories.

The daemon creates its socket with mode `0660`, owned by the `comenq` group. The
`0750` runtime-directory mode lets members of that group traverse
`/run/comenq` and connect to the socket. Add each intended client user to the
group, then start a new session so the membership takes effect:

<!-- tested-example: systemd-group -->
```bash
sudo usermod -aG comenq USER
```

Users outside the group cannot use the system socket; they can run their own
daemon as a user service instead.

Configure a token readable only by the `comenq` service user, and set its path
in `/etc/comenqd/config.toml`. The file is owned by that user with mode `0600`,
so users who only have socket access through the `comenq` group cannot read it:

<!-- tested-example: system-token-install -->
```bash
sudo install -d -m 750 -o root -g comenq /etc/comenqd
sudo install -m 600 -o comenq -g comenq /path/to/token /etc/comenqd/token
```

<!-- tested-example: system-token-config -->
```toml
github_token_file = "/etc/comenqd/token"
```

Then start the service so it loads the configuration, and read the log:

<!-- tested-example: system-restart -->
```bash
sudo systemctl restart comenqd.service
sudo systemctl status comenqd.service
sudo journalctl -u comenqd.service --since today
```

## Connect the client

The client needs no configuration when the daemon uses a standard socket. It
resolves the socket in this order:

1. `--socket PATH`
2. a non-empty `COMENQ_SOCKET` environment variable
3. `$XDG_RUNTIME_DIR/comenq/comenq.sock` when `XDG_RUNTIME_DIR` is a non-empty
   absolute path
4. `/run/comenq/comenq.sock`

With discovery, the client tries the per-user socket first and falls back to
the system socket when the user socket cannot be used, so a stale socket file
does not hide a healthy system service. A non-Unicode `XDG_RUNTIME_DIR` is
treated as absent, so the system socket is used.

The client looks up `COMENQ_SOCKET` and `XDG_RUNTIME_DIR` by their exact names,
so a lower-case `comenq_socket` is ignored. `COMENQ_SOCKET` may name a path
that is not valid UTF-8. It is read when the command runs and is not bound by
the argument parser, so `--help` lists it only in the `--socket` description
and never as an environment fallback. Use `--socket PATH` or
`COMENQ_SOCKET=PATH` to select exactly one socket:

<!-- tested-example: client-socket -->
```bash
COMENQ_SOCKET=/run/comenq/comenq.sock comenq list
comenq --socket /run/comenq/comenq.sock list
```

If no candidate accepts a connection, the client reports
`failed to connect to daemon: ...` and exits with status 1. Check that
`comenqd` is running and that the client and daemon agree on the socket path.

## Queue a comment

Use `put` to enqueue a comment. The repository must be in `owner/repo` format
with exactly one slash, the PR number must be an integer, and the comment body
should be quoted:

<!-- tested-example: queue-comment -->
```bash
comenq put owner/repository 123 "Please review this change"
comenq put --now owner/repository 123 "Post as soon as possible"
```

`put` prints the comment's deterministic eight-character identifier and an
approximate ETA. By default, the comment waits one full cooldown plus its
flutter from enqueue, even when the queue is idle. `--now` lifts that delay for
the new comment; it does not bypass an earlier queued entry's schedule or the
cooldown that follows a previous post.

The serialized request is limited to 1 MiB, so an oversized comment body is
rejected before it is sent. The queue accepts at most 1,024 pending entries and
32 MiB of accounted data; a `put` that would exceed either limit is rejected.
`put` does not print the comment URL. Use `await` when the URL is needed.

## Inspect and reorder the queue

`list` shows pending comments in posting order:

<!-- tested-example: queue-management -->
```bash
comenq list
comenq bump 1a2b3c4d
comenq bust 1a2b3c4d
comenq del 1a2b3c4d
```

`list` prints each entry's identifier, ETA, target, and a one-line summary.
Summaries are at most 60 characters long; control characters, including line
breaks, become spaces, and longer summaries end with an ellipsis.

`bump` moves an entry to the head of the queue, `bust` moves it to the tail, and
`del` removes it. Use the identifier printed by `put` or `list`. An unknown
identifier is an error and leaves the queue unchanged.

If a GitHub post fails, its entry remains queued and the worker retries it
after a full configured cooldown. A successful retry removes the entry.

The queue accepts at most 1,024 entries and 32 MiB of accounted data.
Accounting includes each regular entry file's bytes plus its remaining mutation
reservation. New puts reserve up to 80 bytes each; claim, ordering, and
incarnation updates consume that headroom. A new `put` is rejected if its data
would exceed the per-entry limit of 2 MiB minus the 80-byte reservation, or if
it would exceed the aggregate budget. The daemon refuses to start if existing
regular entry files exceed the count or if their raw bytes plus remaining
reservations exceed the aggregate limit. It leaves the files untouched; remove
or repair the excess data before restarting. Reads accept files up to 2 MiB;
oversized or corrupt files are logged and skipped, but their bytes still count
towards the budget. `list` returns an error, not a partial result, if its
complete response would exceed the 2 MiB client/daemon response limit.

## Wait for a posted comment URL

`await` keeps a foreground client connected until a queued comment is posted.
The identifier must be exactly eight hexadecimal characters, as printed by
`put` or `list`; letters are accepted in either case and normalized to
lowercase:

<!-- tested-example: await -->
```bash
comenq await 1a2b3c4d
```

After the daemon confirms the post, `await` writes the full GitHub comment URL,
including the comment fragment, as its only standard-output line. Progress
countdowns are newline-terminated lines on standard error, so scripts can
capture the URL directly:

<!-- tested-example: await-capture -->
```bash
URL=$(comenq await 1a2b3c4d)
printf '%s\n' "$URL"
```

If the caller has closed standard output, `await` ignores the broken pipe and
still exits successfully after daemon confirmation, though the caller does not
receive the URL.

The command reports the first ETA immediately, using the same duration format as
`put` and `list` followed by `remaining`. A zero ETA is `due now`; while it is
still waiting for the daemon, that report repeats no more than once per minute.
For non-zero ETAs, the countdown cadence is capped at the remaining time and is
never less than one second:

| Remaining ETA                 | Countdown interval |
| ----------------------------- | ------------------ |
| Up to 60 seconds              | 10 seconds         |
| 61 seconds to 10 minutes      | 30 seconds         |
| 10 minutes 1 second to 1 hour | 2 minutes          |
| 1 hour 1 second to 6 hours    | 10 minutes         |
| More than 6 hours             | 30 minutes         |

_Table 2: Await countdown intervals._

An unknown identifier fails before any countdown. A failed GitHub posting
attempt leaves its entry queued; the daemon retries it after a full cooldown,
and `await` continues waiting through the retry. Deleting the entry, losing the
connection, or shutting down the daemon ends the wait with an error. A
successful historical post with no recorded comment URL also returns an
explicit error. Interrupting or disconnecting `await` does not change the
queue; a later `await` on the same ID can still return the URL.

`await` exits with status 0 after the daemon confirms the post, status 1 on a
daemon, queue, or connection error, and status 2 when the command line is
invalid.

## Check whether a request has completed

`isdone` answers once, without waiting, whether a queued comment request has
completed, so a script or an automation predicate can poll it. A request has
completed when its comment was posted or it was removed with `del`. The command
reports which, and the caller decides whether that counts as success. Like
`await`, it takes the eight-character hexadecimal ID shown by `put` or `list`.

<!-- tested-example: isdone -->
```bash
comenq isdone 1a2b3c4d
```

`isdone` sends one request, which the daemon answers and closes. It never
changes the queue, takes none of the places available to `await`, and is safe
to run as often as needed. It uses the five-second client reply deadline.

| Exit status | stdout                                   | Meaning                                |
| ----------- | ---------------------------------------- | -------------------------------------- |
| `0`         | `posted <comment URL>`                   | The comment was posted.                |
| `0`         | `posted`                                 | Posted; legacy history has no URL.     |
| `0`         | `removed`                                | Removed from the queue without a post. |
| `0`         | `removed, but it may have been posted`   | Removed, outcome unknown; see below.   |
| `1`         | `queued (<ETA> remaining)`               | Still queued; the ETA is approximate.  |
| `1`         | `removal pending: a post is in progress` | Removed while being posted; see below. |
| `2`         | none; the message is on stderr           | The answer could not be determined.    |

_Table 3: `isdone` exit statuses._

A request stays queued through failed posting attempts. `del` cannot recall a
post that has already started, so a request removed while the daemon is posting
it reads as `removal pending` until that attempt ends, although `list` no
longer shows it.

An attempt leaves doubt behind when no answer settles it (a timeout, a lost
connection or a 5xx status), when GitHub accepts the comment but the daemon
cannot record that, or when the daemon stops during it. The doubt stays with
the request: a later refusal, which speaks only for its own attempt, does not
clear it. Only a recorded post ends it.

A removed request then reads as one of these:

- `posted <comment URL>`: an attempt open at the time of removal was accepted.
- `removed`: no attempt was made, or GitHub refused every one with a client
  error (a 4xx status), such as a missing permission.
- `removed, but it may have been posted`: at least one attempt left doubt,
  whether the request was removed during it or while waiting for a retry. Check
  the pull request when that matters.

A request still queued from an earlier release may have been attempted without
any note of it, so removing it also reads as
`removed, but it may have been posted`.

### Unknown identifiers

An identifier that was never queued exits with status 2 and this message:

> `unknown identifier: never queued, or completed too long ago for the daemon
> to tell`

The daemon keeps a record of each removed request: its identifier and the time,
never the comment text. It keeps at least the 4096 most recent, in the order
they were removed whatever the clock said, pruning at startup and after each
further 256 removals, so a long-removed request may read as unknown, if its
record has been pruned; some older records are kept. Records that still hide an
earlier post under the same identifier, or one still being made, are kept
besides, as are all records written by earlier releases, which have no place in
that order. A record the daemon cannot read gives status 2, not `removed`.

`isdone` searches the whole posting history, newest first, and stops at the
post it wants, so a posted request is found however old it is. Only an unknown
identifier reads the whole log, and a poller stops there with status 2. `hist`
lists posting attempts only, so a request removed before its first attempt
never appears there, and a missing row does not show whether an identifier was
ever queued.

### Status 2 and polling

Status 2 means "could not tell". Besides an unknown identifier, it covers a
connection failure or timeout, a daemon at an earlier release that does not
support `isdone` (the message asks for the daemon to be updated), any other
daemon error, and an invalid command line such as a malformed identifier. A
poller should repeat only while the status is 1 and pass any other status on:

<!-- tested-example: isdone-poll -->
```bash
while comenq isdone 1a2b3c4d; status=$?; [ "$status" -eq 1 ]; do sleep 30; done
(exit "$status")
```

## Inspect posting history

The daemon records every posting attempt, successful or failed, in its
posting-history log. `hist` prints the log oldest first:

<!-- tested-example: hist -->
```bash
comenq hist
comenq hist -n 20
comenq hist --limit 20
```

Each row includes the entry identifier, attempt age, outcome, the first eight
characters of the posting token's SHA-256 hash, the repository target, and a
one-line body summary. Failures also show an error description. Older records
without a token hash display `--------`. Failed attempts remain queued and are
retried after a full cooldown.

The daemon stores attempts as JSON Lines in `<queue_path>/history.jsonl`. Each
record keeps the repository, pull request number, and full comment body after
the pending entry is removed; `hist` renders only a one-line summary of that
body. The record stores a SHA-256 hash of the posting token, never the token
value. A history write failure is logged and does not stop retries; unreadable
lines are skipped when the history is read. Pass `-n` or `--limit` to show only
the most recent attempts while keeping chronological order.

## Diagnose common problems

### The daemon does not start

- A missing configuration file is an error even when every setting uses a
  default. Create the file or pass `--config` with an existing path.
- The daemon resolves tokens at startup. Check that the intended token source
  is configured, that every selected file is readable and non-empty, and that
  no file exceeds 64 KiB.
- If several token sources are configured, confirm the precedence described in
  Supply GitHub tokens.

### The client cannot connect

- Check `systemctl --user status comenqd.service` or
  `systemctl status comenqd.service`.
- Check the socket path. With discovery, the client tries the per-user socket
  before the system socket; an explicit `--socket` or `COMENQ_SOCKET` bypasses
  discovery.
- Confirm the client and daemon come from the same release.

### `await` fails against an older daemon

A daemon built before the streaming await protocol cannot decode
`Request::Await`, so it answers with its one-shot rejection instead of a
countdown:

> `daemon rejected the await request: {message} (comenqd may predate await;
> run comenq and comenqd from the same release)`

If the daemon closes the connection before sending any reply, the client
reports:

> `daemon closed the connection without a reply (possible protocol mismatch
> with an older daemon; run comenq and comenqd from the same release)`

Both errors exit with status 1. They do not themselves change the queue, but
the second error does not prove that the comment is still queued. The daemon
may have posted and removed the comment before the client received the first
frame. Check posting history with `comenq hist` before retrying. If the daemon
closed the connection because it stopped or crashed, check that `comenqd` is
running before retrying.

### The metrics endpoint is unavailable

The daemon logs `Prometheus metrics exporter unavailable` and continues running
when it cannot bind `127.0.0.1:9000`. Stop the process using that port, or
accept that metrics are unavailable for this run. Queue operations are not
affected.

### A comment is retried repeatedly

`comenq hist` shows the failure reason. Common causes are an expired or
insufficiently scoped token, a repository the token cannot write to, and
network or GitHub API outages. Fix the cause; the entry remains queued and the
daemon retries it after a full cooldown.

The daemon resolves its token pool once at startup. After replacing a token in
its file, restart the daemon so the new value is loaded before it retries the
queued entry.

### Interpret exit status

For `isdone`, status 0 means the request completed, status 1 means it is still
queued, and status 2 means the answer could not be determined, including every
error; see the `isdone` table above.

| Exit status | Meaning                                                       |
| ----------- | ------------------------------------------------------------- |
| `0`         | The operation succeeded; for `await`, the post was confirmed. |
| `1`         | An operation, daemon, queue, or connection error occurred.    |
| `2`         | The command line was invalid.                                 |

_Table 4: Client exit statuses._

## Inspect local metrics

The daemon attempts to expose Prometheus metrics at
`http://127.0.0.1:9000/metrics`. This endpoint listens only on the local
loopback interface, so it is not reachable from other hosts. Scrape it from the
machine running `comenqd`:

<!-- tested-example: metrics-curl -->
```bash
curl http://127.0.0.1:9000/metrics
```

The stable metric names and labels are:

- `comenqd_task_restarts_total{task=listener|worker}` for supervised task
  restarts.
- `comenqd_requests_total` with bounded `operation` labels (`put`, `list`,
  `bump`, `bust`, `del`, `hist`, `await`, `status`) and `outcome` labels.
  Ordinary operations use `accepted`, `failed`, or `rejected`; `await` uses the
  fixed terminal outcomes listed below and bounded store-error categories.
  Requests without a parsed operation omit the `operation` label.
- `comenqd_protocol_transaction_duration_seconds` measures complete listener
  transactions. Its bounded `operation` labels are `put`, `list`, `bump`,
  `bust`, `del`, `hist`, `await`, `status`, and `unknown`. `outcome` is
  `accepted`, `failed`, `rejected`, or `unknown` for ordinary operations. Await
  terminal outcomes are `posted`, `unknown_identifier`, `removed`,
  `rejected_capacity`, `shutdown`, `client_gone`, `posted_without_url`, and
  `posted_url_too_large`, plus bounded store-error categories such as
  `invalid_identifier`. `error_kind` uses fixed classifications and is `none`
  on success.
- `comenqd_queue_store_operation_duration_seconds` measures queue-store
  operations. Its bounded `operation` labels are `put`, `list`, `bump`, `bust`,
  `del`, `hist`, `history`, `append_history`, `latest_history_token`,
  `next_due`, `claim`, `complete`, `resolve_await`, `status`, `release`,
  `recover`, `metrics`, and `unknown`; `outcome` is `success`, `failure`, or
  `unknown`. `error_kind` uses fixed classifications and is `none` on success.
- `comenqd_await_schedule_cache_total{outcome=hit|rebuild|invalidation}` counts
  reuse, rebuild, and invalidation of the cached `list` scheduling projection
  used to report `await` countdowns.
- These histograms never use request values, paths, identifiers, payloads,
  tokens, or raw errors as labels.
- `comenqd_queue_entries` for the current pending-entry count, without labels.
- `comenqd_queue_bytes` for persisted entry-record bytes plus reserved
  mutation headroom, without labels.
- `comenqd_removal_records` for the number of removal records, without labels,
  as of the last start or `del`.
- `comenqd_removal_prune_passes_total{outcome=removed|unchanged|failed}` for
  passes that prune removal records.
- `comenqd_cooldown_wait_duration_seconds` for cooldown wait durations.
- `comenqd_github_posts_total{outcome=success|api_error|timeout}` for GitHub
  comment-post outcomes.
- `comenqd_github_post_duration_seconds` for GitHub comment-post durations.

## Set the posting cooldown

`cooldown_period_seconds` sets the minimum delay between posts. It defaults to
960 seconds and is used in the ETA reported by `put` and `list`. The daemon's
`--cooldown-period-seconds` option takes precedence over the environment and
configuration file.

`cooldown_flutter_seconds` sets the maximum uniformly random delay sampled when
each comment is enqueued. The sampled flutter is stored with that entry and
only lengthens its cooldown-derived ETA; zero disables it. Configure flutter in
the TOML file or through `COMENQD_COOLDOWN_FLUTTER_SECONDS`; there is no
command-line flag for it.

The cooldown anchor is the later of the most recent successful post and the
most recent failed attempt, so a retry cannot start earlier than a full
cooldown after either event. A fresh comment's default `not_before` floor is
one cooldown plus its flutter from enqueue. `--now` removes that floor but
leaves the queue-order and previous-post constraints in place.

## Find more information

- The [README](../README.md) summarizes the project and its build targets.
- [Comenq design](comenq-design.md) explains the architecture, scheduling
  model, and security posture.
- [Developer's guide](developers-guide.md) covers the test and release
  workflows for contributors.
- The repository's migration guides for [0.1.0](migration-0.1.0.md),
  [0.2.0](migration-0.2.0.md), [0.3.0](migration-0.3.0.md), [0.4.0](migration-0.4.0.md),
  and [0.5.0](migration-0.5.0.md) describe behaviour changes across the 0.1.0
  to 0.5.0 release line.
- [Automated cross-platform packaging](automated-cross-platform-packaging.md)
  describes how the Debian and RPM packages are produced.
