# Developers' guide

## Architecture

The root `comenq-lib` crate owns only shared protocol types. The
`comenq-transport` crate owns socket-discovery policy because it reads
`XDG_RUNTIME_DIR`; the `comenq` client and `comenqd` daemon use its helpers in
their transport and configuration adapters. The daemon composes configuration,
the Unix socket listener, persistent `QueueStore`, GitHub worker, and task
supervisor. The detailed component and lifecycle design is maintained in
[Comenq design](comenq-design.md), especially
[Daemon architecture](comenq-design.md#section-3-design-of-the-comenqd-daemon)
and
[Source code for `comenqd`](comenq-design.md#55-source-code-for-comenqd-daemon).

The `comenq-domain` crate, whose only dependency is `thiserror`, owns the
transport-independent queue rules: typed commands and queries, queue entries,
their scheduling, entry-state transitions, and domain errors. It does not
depend on serde, the filesystem, Tokio, the JSON protocol, metrics, or daemon
configuration. The crate declares three required ports: `QueueRepository` for
persistence, `WallClock` for time, and `FlutterSampler` for the bounded random
delay. `QueueService` composes them. The daemon supplies the adapters:
`QueueStore` implements `QueueRepository`, `SystemClock` implements
`WallClock`, and `RandomFlutterSampler` implements `FlutterSampler`.

At startup, `SharedQueue` builds a `QueuePolicy` from `Config`, stores the
clock and sampler as shared trait objects, and keeps the persistent store
behind its mutex. Each operation composes a short-lived `QueueService` over the
borrowed store inside the serialized `with_state` closure, so read-modify-write
sequences still run under one lock. JSON conversion and protocol responses stay
in `listener::protocol`; the worker uses the domain entry rather than the
stored layout. Await subscription, history paging, and their file cursors
remain adapter concerns because they coordinate readers rather than express
queue policy.

The workspace also contains `tools/workflow-smoke`, a non-publishable binary
used only by maintainers to rehearse the repository's GitHub Actions paths. It
is not part of the client or daemon design; its ports and adapters are
described under [Harness structure](#harness-structure).

`comenq-domain` tests carry `proptest` properties beside the example-based
cases: projected waits are monotone and respect each entry's floor,
`entry_order` is a total order agreeing with `(order, enqueued_at, id)`,
derived identifiers are stable eight-digit lowercase hex, and generated command
sequences neither leave two claims nor clear a claim with a stale token.
`proptest` is a dev-dependency only, so `thiserror` remains the crate's sole
runtime dependency.

`comenq_transport::user_socket_path()` returns a per-user socket only when
`XDG_RUNTIME_DIR` is a non-empty absolute path.
`comenq_transport::default_socket_path()` selects that path for a daemon or the
system default otherwise. `comenq_transport::socket_candidates()` returns the
user path first, then `/run/comenq/comenq.sock`, without duplicates. The client
probes those candidates by connecting rather than checking for socket files. An
explicit `--socket` or `COMENQ_SOCKET` value becomes the sole candidate. Each
of these functions has a `_with_env` variant that reads an injected
`mockable::Env`, letting tests exercise runtime-directory behaviour without
mutating process-wide state.

The supervisor starts the listener and worker against the same
`Arc<SharedQueue>`. `SharedQueue` serializes short filesystem-backed
`QueueStore` operations with a `std::sync::Mutex`; each synchronous store
operation runs inside `spawn_blocking` so filesystem work does not occupy Tokio
runtime threads. A `tokio::sync::Notify` wakes the worker after queue
mutations. Await waiters use a separate generation subscription, exposed
through a queue change port rather than Tokio's watch type. The supervisor
restarts failed tasks with jittered exponential backoff and no maximum attempt
count; shutdown interrupts the wait, while normal task completion does not
trigger a restart. Each restart event records `task`, a one-based
`restart_attempt` that continues across stable runs, `selected_delay_ms`,
`stable_run_duration_ms`, and `backoff_reset`. A stable run resets the delay
sequence but does not reset the attempt count.

Queue listing logs unreadable or corrupt entry files and skips them. These
bounds logs use static error categories and omit filesystem paths and stored
identifiers.

### Client and daemon API

The `comenq::Args` parser exposes a global `--socket` option and the `put`,
`list`, `bump`, `bust`, `del`, `hist`, `await`, and `isdone`
[`Command`](../crates/comenq/src/lib.rs) subcommands. `hist` accepts `-n` or
`--limit` to select recent attempts. `Command::to_request()` maps each command
to the shared `comenq_lib::protocol::Request` enum. `comenq::ClientError`
distinguishes connection, serialization, I/O, daemon-reported, and
unexpected-response failures, and for `isdone` an outdated daemon or an unknown
identifier. `comenq::execute()` renders successful replies and returns a
`CommandOutcome`, which the binary maps to an exit status: `Finished` to 0 and
`StillQueued` to 1. `comenq::run()` does the same and discards the outcome.
`Command::error_exit_code()` gives 2 for `isdone` and 1 for every other
command, including when the Tokio runtime cannot start.

The Unix socket carries one tagged JSON `Request` per connection. Ordinary
requests receive one tagged JSON `Response`: `Response::Ok` contains an `entry`
for `put`, an `entries` list for `list`, a `history` page and optional cursor
for `hist`, a `status` (`RequestState`) for `Request::Status`, or no payload for
`bump`, `bust`, and `del`; `Response::Error` contains the daemon's
human-readable failure message. `await` is the streaming exception: it returns
newline-delimited JSON `Waiting` frames followed by exactly one terminal
`Posted` or `Error` frame. The listener caps each frame at 64 KiB, sends a
heartbeat at least every 15 seconds, and limits connected waiters to 64. The
client allows 45 seconds between frames. Dropping the connection releases its
waiter and does not alter the queued entry. `PendingEntry` carries the
deterministic eight-character ID, ETA in seconds, repository target, pull
request number, and full comment body. History requests follow cursors over a
fixed file snapshot so the CLI can render every record without exceeding the 2
MiB response limit. Clients must treat response fields as untrusted and reject
a successful reply whose payload shape does not match the request.

The listener's `listener::protocol::dispatch_request` adapter maps each valid
ordinary request to a typed `SharedQueue` operation: `put`, `list`, `bump`,
`bust`, `del`, `hist`, or `request_state`. `Request::Put` becomes a domain
`PutComment`, and `ScheduledEntry` values become protocol `PendingEntry` values
only at this boundary. The adapter converts the operation result to a protocol
`Response`; queue mutations notify the worker after success. Domain and
repository errors share one message and bounded-category mapping. History
requests wrap their store errors as `QueueError::Repository` and use the same
mapping. The domain service performs scheduling, and `QueueStore` performs
persistence.

The worker claims the due head through the domain service while holding the
store lock; the lock is released before the worker calls GitHub. A failed post
records its timestamp before releasing its claim, so the cooldown remains in
the persisted schedule after a daemon restart. Queue changes cannot shorten the
worker's in-process retry deadline. `bump` and `bust` may reorder a claimed
entry without changing its claim, while `del` removes it. Completion checks the
claim token so a successful post cannot delete a replacement entry.

Completion records the successful attempt, selected token hash, full comment
URL, and posting timestamp before removing the claimed entry. Its durable
recovery record contains the history payload and log offset as well as the
entry identifier, claim token and posting time; reconciliation idempotently
appends the history record, finishes the deletion and `last_post` update, then
clears that record. Startup performs this recovery before reclaiming claims
left by an interrupted worker. Failed attempts are recorded with the worker's
domain entry; scheduling uses the later of the successful-post and
failed-attempt timestamps as its cooldown anchor. Failure history writes are
logged but do not interrupt claim release or retry pacing. Other queue-store
failures become daemon error responses.

The await use case returns `queue::AwaitOutcome` and an opaque `AwaitToken` for
pending work. The token keeps the wait bound to one queue-entry lifetime; the
filesystem history offset and incarnation stay inside the store adapter. The
queue checks pending work under its mutex, scans history in `spawn_blocking`
outside that mutex, then rechecks the state generation before returning a
result. A retry on a changed generation avoids reporting a stale unknown result
when a concurrent completion lands during the scan. Successful completion
recovery clears a deletion marker only for its own or a queued successor's
incarnation; a durable marker prevents a later lookup from resurfacing an older
URL after a reused entry is deleted. Legacy successful history without a URL
produces an explicit terminal error.

`SharedQueue::request_state` answers `Request::Status` in one reply, without a
waiter permit. It gathers facts and `comenq_domain::request_status` decides:
pending work first, then a recorded post, then the deletion marker. The history
search runs newest first on a blocking thread and stops at the post; only an
identifier with no post on record reads the whole log. The listener maps the
domain's `RequestStatus` to the wire `RequestState`.

A marker written while the entry was claimed carries the claim token as
`attempt`. While that token is the worker's unsettled one (held in memory, set
by the claim and cleared by completion, release or worker recovery) the request
is `RemovalPending`; afterwards it is `RemovedUnconfirmed`. A successful post
clears the marker. A refusal (a GitHub 4xx status) clears `attempt`; a timeout,
lost connection or server error leaves it, as does a restart.

The entry's `unconfirmed` flag carries doubt from one attempt to the next.
`QueueService::release_unconfirmed` sets it, as does the reclaiming of a
claimed entry at startup or worker recovery, and `del` copies it into the
marker. A marker with no `attempt` therefore reads `Removed` only when the flag
is unset. An entry without the field was last written by an earlier daemon and
reads as unconfirmed; dispatch, ordering and retries do not consult the flag. A
failure to settle a marker after a refusal is logged, never returned, so the
claim is always released. A marker that cannot be parsed is an error, so the
client reports that it cannot tell.

A marker records `sequence`, its place in the order of removals, given under
the record lock: the store reads the highest number on disk when it opens and
counts on in memory. Retention goes by that number alone, so neither the clock
nor a file time can age a new removal; settling a refusal keeps the number.
Markers written by earlier releases have none. Their order cannot be known, and
there are only as many as those releases left, since they never pruned; they
are kept and take no place, as are unparsable ones. `removed_at`, from the
queue's clock, is kept as information. Earlier daemons ignore both fields.

When the queue opens, and after a `del` in a background task, the store prunes
when more than 4352 markers exist. `comenq_domain::expired_records` chooses
them: the numbered ones outside the newest `QueuePolicy::removal_records_kept`
(4096). A marker is not eligible while a success for its identifier is on
record or can still arrive, since dropping it would let that URL be reported
for a later request under the same identifier; the count can therefore exceed
the limit. "Can still arrive" is a mark in the store naming the post under way,
set at the claim and cleared only once the success is in history, or once the
attempt has failed or its worker is gone. Every pass, even one that could drop
nothing, makes the next wait for 256 more markers, which bounds how often the
markers and history are read.

A pass takes no queue lock. It notes the length of history before reading it,
and decides each marker again under the record lock: unchanged, its identifier
not being posted, and history no longer. A completion appends before it clears
the mark, under the same lock, so one of the two always shows. If history has
grown the pass stops and leaves the rest, without putting off the next one. A
failed pass, including one that cannot read a marker, is logged, counted and
never fails `del`. Opening the store does fail on a marker it cannot read,
though not on one it cannot parse. Every caller of a prune, whether or not it
ran a pass, then sets the record gauge from the directory under the record lock.

The status query and the pruning trigger stay on `SharedQueue` rather than in a
unit of their own: the query needs the queue lock, the state generation and the
worker's unsettled claim token, all private to it, and the pruning itself
already lives in the store, leaving only the decision of when to start it.

The worker receives an ordered pool of `TokenClient` values. Before each post,
it reads the latest history record's `token_hash` and selects the next matching
pool entry, wrapping at the end. Empty, unreadable, or unrecognized history
selects the first client. `run_worker` requires a non-empty `Vec<TokenClient>`.
`TokenClient` keeps the token's file name for logs, its SHA-256 hash for
history, and the authenticated `Octocrab` client together; the worker never
reads credential paths or environment variables. The public `token_hash()`
helper uses lowercase hexadecimal SHA-256 so rotation state survives token-file
renames without writing credentials to history.

The store accepts at most 1,024 pending entries. `list` returns at most 1,024
entries, and both client and daemon enforce a 2 MiB response limit. A full
queue rejects `put` before persisting a new entry.

When the daemon accepts a comment for enqueueing, it chooses a uniformly
distributed flutter and stores it with that entry. The stored flutter is added
to the complete base cooldown and never shortens it, keeping the queue's
cooldown-derived ETA stable. Keep this operational rule aligned across
configuration, worker tests, the [users' guide](users-guide.md), and the design
document.

### Configuration API

`comenqd::config::Config` is the public runtime configuration model. The daemon
binary uses `Config::load_with_tokens()` to read the daemon's `--config` file,
merge `COMENQD_*` environment variables, apply supported CLI overrides, and
return both the `Config` and its resolved ordered token pool. Production
startup passes that owned pool to `daemon::run_with_tokens()` for client
construction, keeping the files validated during loading identical to the
credentials used by the worker. `Config::load()` and `daemon::run()` remain
compatibility entry points for callers that compose those steps themselves;
`Config::load()` returns only the configuration, and `daemon::run()` resolves
its tokens when called. Under the `test-support` feature,
`comenqd::config::CONFIG_KEYS` exposes the nine top-level setting names that a
`COMENQD_*` variable may override. It re-exports
`env_layer::ENV_OVERRIDE_FIELDS`, so the documentation-example tests check
documented keys against the daemon's own list rather than a copy.

Environment access goes through `mockable::Env`. Production loading uses
`mockable::DefaultEnv`; tests inject `test_support::mock_env` instead of
mutating process-wide variables. Enumerating the whole environment is the one
operation the injected provider cannot serve: `mockable::Env::all` collects
through `std::env::vars`, which panics when any entry is not valid Unicode, so
one unrelated variable carrying raw bytes would abort startup. The loader
therefore reads the `COMENQD_*` layer through a narrower `EnvVars` port:
`SystemEnvVars` enumerates `std::env::vars_os` in production, and
`EnvVarsFromEnv` adapts an injected provider for tests. Names and values are
converted with `to_string_lossy`, as the Figment provider the loader replaces
did. The loader matches the documented `COMENQD_<FIELD>` names without regard
to case, preserving that provider's behaviour; when an installation defines
several casings, the upper-case spelling wins. The `${VAR}` token-path
expansion also uses the injected provider. The client reads `COMENQ_SOCKET`
through an OS-string accessor backed by `std::env::var_os` in production, so a
socket path that is not valid UTF-8 is honoured rather than discarded.

The loader always injects `socket_path` as its lowest-precedence Figment layer,
resolved through that provider. Direct Serde deserialization of `Config`
instead falls back to the deterministic system-wide
`comenq_transport::DEFAULT_SOCKET_PATH`; it never reads the process environment.

Public `_with_env` variants expose the same seam: `comenq::run_with_env`,
`comenq::Args::socket_candidates_with_env`, and
`Config::github_tokens_with_env`. Their production wrappers pass
`mockable::DefaultEnv`.

`Config::github_tokens()` is a fallible resolver, not an accessor for a cached
pool. Each call reads and validates the configured token files again. The
`NamedToken` values returned by the resolver own both the token string and its
non-secret name: the token file's name, or `default` for a single inline token.
Filesystem and environment reads remain within the configuration adapter.

`github_token_files` is an ordered list of file paths, and takes precedence over
`github_token_file` and `github_token`. Each file is expanded for a leading
`${VAR}`, read as UTF-8 with a 64 KiB limit, trimmed, and rejected if empty. An
explicit CLI `--github-token` overrides every source; otherwise
`--github-token-file` clears the configured pool and selects one file. The
single-token settings resolve to a one-element pool when no list is configured.

Tests and integrations built with the `test-support` feature can use
`Config::from_file(path)` for ambient environment values, or
`Config::from_file_with_env(path, env)` to inject them. Both entry points
return a configuration error when the file is missing or invalid, or when no
usable GitHub credential is available.

Structured tracing records socket probes, the selected credential source (but
never the token value), listener transactions and blocking queue-store
operations, task restarts, each effective cooldown wait, and GitHub post spans.
The post span contains only `task="worker"` and an `outcome` of `success`,
`api_error`, or `timeout`; spans exclude credentials, payloads, repository
names, paths, request identifiers, and raw errors. Operators and developers can
select the emitted detail through `RUST_LOG`. The credential reader rejects
files larger than 64 KiB before trimming their contents. History rendering
shows the first eight token-hash characters; legacy records without a hash use
the `--------` marker.

The daemon attempts to expose Prometheus metrics at `127.0.0.1:9000/metrics`.
The stable metric vocabulary is:

- `comenqd_task_restarts_total{task=listener|worker}` for supervised
  task restarts.
- `comenqd_requests_total` with bounded `operation` labels (`put`, `list`,
  `bump`, `bust`, `del`, `hist`, `await`) and `outcome` labels (`accepted`,
  `failed`, `rejected`); requests without a parsed operation omit the
  `operation` label.
- `comenqd_protocol_transaction_duration_seconds` measures complete listener
  transactions. Its bounded `operation` labels are `put`, `list`, `bump`,
  `bust`, `del`, `hist`, `await`, and `unknown`; ordinary `outcome` values are
  `accepted`, `failed`, `rejected`, or `unknown`. Await terminal outcomes are
  `posted`, `unknown_identifier`, `removed`, `rejected_capacity`, `shutdown`,
  `client_gone`, `posted_without_url`, and `posted_url_too_large`, plus bounded
  store-error categories such as `invalid_identifier`. `error_kind` uses fixed
  classifications and is `none` on success.
- `comenqd_queue_store_operation_duration_seconds` measures queue-store
  operations. Its bounded `operation` labels are `put`, `list`, `bump`, `bust`,
  `del`, `hist`, `history`, `append_history`, `latest_history_token`,
  `next_due`, `claim`, `complete`, `resolve_await`, `release`, `recover`,
  `metrics`, and `unknown`; `outcome` is `success`, `failure`, or `unknown`.
  `error_kind` uses fixed classifications and is `none` on success.
- `comenqd_await_schedule_cache_total{outcome=hit|rebuild|invalidation}` counts
  reuse, rebuild, and invalidation of the schedule projection used for await
  ETAs. The outcome label is limited to those three values.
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

## Testing support

Run repository gates through the Makefile. The principal code gates are
`make check-fmt`, `make lint`, `make typecheck`, and `make test`; documentation
changes additionally require `make fmt`, `make markdownlint`, and `make nixie`.

The `comenq` dev-dependency enables Tokio's `test-util` feature for
paused-clock tests of countdown cadence and client frame deadlines. Production
builds use the workspace Tokio dependency without that dev-only feature.
`crates/comenq` also dev-depends on `comenqd` with its `test-support` feature,
and uses the workspace `toml` dev-dependency. That lets the guide tests
deserialize documented TOML into the real `comenqd::config::Config` and reject
keys absent from `CONFIG_KEYS`, while production builds keep the test-only
surface out of the dependency graph.

The `make test` target includes public API checks through its workspace
`nextest` run. `tests/public_api.rs` uses explicit type annotations for the
client socket candidates, optional token file, token-file list, and cooldown
flutter. These assignments make the expected public types part of the compiler
checks while reusing the workspace build artefacts. The previous `trybuild`
suite rebuilt the daemon's production dependency graph in a separate target
directory and exceeded the cold-test timeout. The complete `nextest` run has a
10-minute global timeout, after which `make test` runs the Cucumber test target
separately.

### Documented examples

User-facing Markdown marks every fenced example with a stable
`<!-- tested-example: identifier -->` comment on the line before the fence.
`test_support::doc_examples::parse` loads those examples and rejects an
unmarked or unterminated fence, a missing language identifier, a duplicate
identifier, and an unmarked fence nested in a block quote or list item. Marked
examples are top-level fences. It returns each example's identifier, language,
and body. `crates/comenq/tests/doc_examples_cli.rs` also rejects a documented
daemon configuration key that is absent from `comenqd::config::CONFIG_KEYS`.

`tests/doc_examples.rs` enforces that contract for `docs/users-guide.md` and
syntax-checks every Bash block. `crates/comenq/tests/doc_examples_cli.rs` runs
the client examples against an isolated Unix-socket daemon, runs the
operational Bash examples with stubbed privileged commands in a temporary
directory, and parses the TOML and INI snippets. When adding an example, give
it a unique identifier and add it to the executable or operational
classification in that test, so an unclassified example fails the suite.
`test-support/src/doc_examples/properties.rs` property-tests marker round
trips, closing-run lengths, duplicate identifiers, and unmarked fences.
`test-support/src/doc_examples/list_context/properties.rs` property-tests the
list-marker column arithmetic, the ordered-marker digit cap, and the list
context transitions. Run those checks with
`cargo nextest run -p test-support --lib`. The TOML snippets are deserialized
into `comenqd::config::Config`, which checks value types but accepts unknown
fields. A separate `CONFIG_KEYS` check rejects a documented key absent from the
daemon's list before deserialization. That test-only dependency is why
`crates/comenq` depends on `comenqd` with its `test-support` feature.

Pull requests run the suite once. In `ci.yml`'s `build-test` job the coverage
step selects every workspace target and every feature (`all-targets` and
`all-features`), the scope `make test`'s `nextest` run has, so it is the only
step that runs the `nextest` suite. The Cucumber harness has its own `main`,
which `nextest` cannot execute, so `build-test` runs it in a step of its own
with `make test-cucumber`, the target `make test` calls after `nextest`.
`tests/workflow_contracts/suite_runs_once_test.py` holds the split: it reads
each pull-request step by the command it runs (through
`tests/workflow_contracts/suite_commands.py`, which splits a command the way
the shell does), refuses a second suite run, and requires the coverage step's
scope and the Cucumber step to stay. `make test-workflow-contracts` runs it.

A bare `make` runs the Makefile's default goal, so the reader takes that goal
from the Makefile (`default_goal` in `suite_commands.py`). It applies the
`.DEFAULT_GOAL` assignments in order, as GNU make does (manual, "Other Special
Variables"). `=` and `:=` replace the value, so the last one wins. `?=` changes
nothing because make defines `.DEFAULT_GOAL` itself, empty, before it reads a
makefile. `+=` appends a word, and an empty value clears it. A value of several
words, which make refuses, is not read, and the reader falls back to the first
rule that is not a special or pattern target. `make test-cucumber` counts as a
suite run to the reader; the contract exempts the one expected `build-test`
step by workflow, job and exact command. The tests that pin the reader to GNU
make (`test_the_reader_agrees_with_gnu_make`) run `make -f - -pn` on each
fixture and compare the goal make settles on; they skip, with the reason, on a
host where `make` is absent or is not GNU make.

`tests/workflow_contracts/suite_properties_test.py` states what must hold over
generated input: a suite command is found however it is joined and prefixed, a
harmless command never is, quoted text never adds a suite run, and the default
goal is what applying the assignments in order leaves. It also compares the
reader with real GNU make over every sequence of up to three assignments, which
is exhaustive rather than sampled. The properties use Hypothesis, which
`make test-workflow-contracts` adds to the run.

## Automated packaging

`make release` builds a local optimized binary and requires the Rust toolchain.
The tag-triggered [release workflow](../.github/workflows/release.yml) uses the
pinned shared release actions to provision each Rust target, stage generated
man pages, and produce `.deb` and `.rpm` artefacts. It also uploads the
transient `nfpm.yaml` manifest for each target so package contents are
inspectable. Run the Makefile gates before a release; the workflow then
validates its generated packages during the build-and-package jobs. See the
[automated packaging guide](automated-cross-platform-packaging.md) for the
release topology and system-package details.

The `test-support` workspace crate owns helpers shared by unit, integration,
and behavioural tests, including temporary daemon configuration, mock
environment providers, logging capture, socket polling, and mock GitHub
clients. The `comenqd` `test-support` feature exposes only the daemon
integration seams needed by external tests. Production code must not depend on
that feature being enabled.

Environment-dependent tests use `test_support::mock_env` and the `_with_env`
entry points instead of mutating process-wide variables, so they can run
concurrently. The injected provider owns no process-wide state, so a test needs
no guard object and no release ordering: a world keeps its values in a map and
passes them to the loader, and setting one key twice cannot reinstate an
earlier value when the fixture is dropped. `proptest` exercises scheduling
across arbitrary `u64` cooldown and flutter values: queue operations must
preserve their order, projected waits must never decrease, and no entry may
project before its own floor. Prefer the shared helpers over duplicating
fixtures in an individual crate. Further patterns are documented in
[the Cucumber guide](behavioural-testing-in-rust-with-cucumber.md) and
[Rust testing with rstest fixtures](rust-testing-with-rstest-fixtures.md).

## The build standard

Development, test, lint, and typecheck builds use the parallel `rustc` frontend
(`-Zthreads=8`) and, on Linux, the `mold` linker (`-Clink-arg=-fuse-ld=mold`).
These are defaults in `.cargo/config.toml`, which Cargo discovers on its own,
so a bare `cargo build` gets them. `mold` ships for Linux only, so the linker
flag lives in a Linux-only table and macOS and Windows keep their platform
linker. Cargo selects one `rustflags` source rather than merging them, so every
source repeats the same flags apart from the linker.

An assigned `RUSTFLAGS` replaces the configuration's flags, so the Makefile
recipes that set it compose the standard's flags onto any inherited value (CI's
`setup-rust` exports one). Two builds are deliberately excluded: coverage
assigns `RUSTFLAGS` without the fast flags, because a measurement should not
depend on them, and the release recipe and workflow keep the platform linker,
because they assign `RUSTFLAGS` (even an empty value displaces the
configuration). Cargo has no per-profile `rustflags`, so a direct
`cargo build --release` takes the configuration's flags unless `RUSTFLAGS` is
assigned too.

`make build` and `make release` take `APP` (default `comenq`) and pass it to
Cargo as both `--package $(APP)` and `--bin $(APP)`. The workspace root is
itself a package, so the package selector keeps either binary buildable from
the repository root; set `APP=comenqd` for the daemon.
`tests/make_app_contract.rs` dry-runs both targets and both app selections and
requires each printed command to name both.

On Linux, install `mold` before building: the configuration names it, so a
build without it fails at link time. CI installs it through `setup-rust`'s
`install-mold` input. `tests/build_standard_contract.rs` holds the standard. It
reads the configuration sources, the commands `make -n` prints for each
development target on a Linux host and a macOS host (each keeping the caller's
own `RUSTFLAGS`) and for each coverage and release target on a Linux host, and
the `setup-rust` steps of the CI workflows (each must pass `install-mold`), so
a flag lost through a recipe or workflow edit fails there.
`tests/workflow_contracts/ci_rustflags_test.py` holds the CI step that calls
`cargo` itself, `Test and Measure Coverage`. It parses `ci.yml` with PyYAML and
requires it to assign exactly `RUSTFLAGS: -D warnings` in its own `env` block:
a coverage build is a measurement that takes neither standard flag. An
assignment on a sibling step, the job or the workflow does not count. Run it
with `make test-workflow-contracts`.

### Development build footprint

The development profile sets `incremental = false` and `debug = 0` in
`Cargo.toml`, so a dev build keeps no incremental state or debug information.
To debug, set `CARGO_PROFILE_DEV_DEBUG=true`; to rebuild incrementally, set
`CARGO_INCREMENTAL=1` (unset any `sccache` wrapper first, which refuses
incremental builds). `.cargo/config.toml` also sets
`[unstable] embed-metadata = false`, the native Cargo key for nightlies from
2026-07-31, so Cargo coordinates metadata output itself. No raw rustc metadata
flags are used, and the pin is not moved to suit the key.
`tests/build_footprint_contract.rs` holds all three settings and reads them by
parsing the repository's own configuration. It starts no Cargo process.

### Whitaker isolation

`make lint` runs Whitaker with the literal `RUSTFLAGS="-D warnings"`, after
clearing an inherited `CARGO_ENCODED_RUSTFLAGS`, which Cargo ranks above
`RUSTFLAGS`. Whitaker runs under the toolchain its installer manages, so it
takes none of the development standard (no parallel frontend, no `mold` linker
flag and no inherited `RUSTFLAGS`). The build-standard contract reads that
isolated command as exempt from the restatement clauses.
`tests/whitaker_isolation_contract.rs` reads the real `make -n lint` output and
fails unless Whitaker clears the encoded flags and assigns the literal
`RUSTFLAGS="-D warnings"`.

### Cognitive complexity

Cognitive complexity is not gated by Clippy. Clippy's `cognitive_complexity`
scores code after macro expansion, so it counts branching a macro generated,
and neither `Cargo.toml` nor `clippy.toml` enables it. Whitaker's experimental
`macro_aware_cognitive_complexity` gates it at `max_complexity = 9`,
CodeScene's ceiling. `dylint.toml` opts in with the `experimental` key in its
`[whitaker]` table. `make lint` runs Whitaker under `-D warnings`, so a finding
fails the build. Fix a finding by extracting named helpers, never by raising
the threshold. A Whitaker suite installed before the lint existed does not
register it and silently leaves the gate inactive, so rerun
`whitaker-installer` to refresh the suite after updating a checkout.

### Cranelift

Exception: Cranelift is not the development-profile backend. Measured on
`nightly-2026-11-12` on 2026-11-13 (the repository now pins
`nightly-2026-11-13`), with the whole workspace suite run under Cranelift,
selected through Cargo's environment settings for the backend rather than
through `.cargo/config.toml`
(`cargo test --workspace --all-features --no-fail-fast`): 549 tests passed and
4 failed, in two groups. Three failures are one test,
`util::join_err_maps_panic_and_cancel::case_2_panicked`, in the `util`,
`daemon` and `retry_helper` test binaries of `comenqd` (at
`crates/comenqd/tests/util/mod.rs:309`; the standalone `util` binary has since
been folded into the other two): it maps a panicking task's `JoinError`, which
needs the panic to unwind, and Cranelift cannot unwind. The fourth,
`listener::observability::protocol_and_blocking_store_spans_record_bounded_fields`
(`crates/comenqd/src/listener/observability.rs:134`, the `blocking store span`
expectation), checks captured tracing spans and does not itself panic. Its
failure under Cranelift is measured but its cause is not established, so it is
not attributed to unwinding. Revisit when Cranelift gains panic unwinding, and
re-measure the whole suite then, looking at the observability test separately.
The Merman install is a separate matter: the shared `install-nixie` action
downloads prebuilt Merman and Nixie assets and compiles nothing.

## Spelling gate

Run `make spelling` to enforce en-GB-oxendict spelling in tracked Markdown
prose. The target regenerates `typos.toml` from the live shared dictionary and
the repository-specific `typos.local.toml` overlay, then checks the tracked
Markdown. `make markdownlint` depends on this gate, and `make all` runs it with
the repository's release build.

`TYPOS_CONFIG_BUILDER_VERSION` in the `Makefile` pins the
`typos-config-builder` release the gate runs (currently `v0.1.3`). Raise it
together with the regenerated `typos.toml`, never on its own.

Do not edit `typos.toml` by hand. Add only narrow identifier, API, proper-name,
or immutable-fixture exceptions to the local overlay; ordinary prose belongs in
Oxford spelling. Because the dictionary is live, `typos.toml` must never be
drift checked in continuous integration.

The shared `typos-config-builder` CLI refreshes the estate dictionary into an
untracked local cache only when the authoritative copy is newer. A valid cache
remains usable when the network is unavailable.

## CodeScene coverage and the CV-005 contract

`.codescene/code-health-rules.json` sets the Code Duplication weight to `0.0`
for `**/tests.rs` and `**/*_tests.rs`, because repeated fixture setup in unit
tests is intentional and is not the production duplication the rule targets.

Main owns coverage publication (estate rule CV-005). A pull request measures
coverage for its own ratchet check only, in the `build-test` job of `ci.yml`
(`with-ratchet: 'true'`, `publish-artefact: 'false'`); it never contacts
CodeScene. `.github/workflows/coverage-main.yml` runs on every push to `main`
in the `codescene` environment, generates coverage again and uploads it with
`mode: upload`, guarded on `github.ref == 'refs/heads/main'` alone. The token
reaches the uploader only through its `access-token` input, never an `env`.
When the repository has no `CS_ACCESS_TOKEN` (no CodeScene project yet) the
uploader records a `CodeScene upload skipped` notice and a step-summary line
and the run still succeeds.

`make test-workflow-contracts` checks that shape. It runs the shared
`cv005-contracts check --repository .` from the commit named by
`CV005_CONTRACTS_REF` in the `Makefile` (a bump of that pin is a reviewed
change, never a silent upgrade), then the local wiring tests in
`tests/workflow_contracts`. It needs `uv`, Python 3.13 for the checker, and
`pytest` and `pyyaml`, which `uv run --with` supplies. Both runs go through
`UV` and `UV_ENV`, so a `uv` outside `PATH` can be injected. `make all` and CI
run the target; `.github/cv005.toml` holds the repository name and nothing
else. A Dependabot pull request merged by the automerge workflow fires no push
event, so that merge publishes nothing until the next push to `main`
(shared-actions #518 tracks the fix).

## Live workflow smoke tests

The static contracts in `tests/workflow_contracts` read workflow YAML; they do
not dispatch it. `tools/workflow-smoke` is an opt-in harness that dispatches
the repository-owned paths and verifies what GitHub actually did: the run it
owns, the runners GitHub assigned, the job conclusions, and the comments,
releases, and artefacts left behind. Release coverage compares the releases and
assets visible to the token against a baseline captured before dispatch; GitHub
shows draft releases only to tokens with push access, so a hosted
`contents: read` token cannot see them. It supplements the static contracts; it
does not replace them.

The harness refuses to start unless both `COMENQ_SMOKE_LIVE=1` and an explicit
repository (`--repo owner/name` or `COMENQ_SMOKE_REPO`) are present. Run it
through the Make target:

```sh
COMENQ_SMOKE_LIVE=1 make smoke-workflows \
  SMOKE_ARGS="--repo leynos/comenq --pr-number 167"
```

`--scenario` selects `all` (the default), `delayed-comment`, or
`release-dry-run`. `--ref` selects the branch or tag to dispatch, and defaults
to `main`. The checkout running the harness must match that ref, because the
runner checks read its workflow YAML. Commit workflow changes before running:
runner evidence is refused when the tracked workflow files differ from `HEAD`
or the run's `head_sha` differs from the local `HEAD`. The GitHub workflow
`.github/workflows/workflow-smoke.yml` is manual-only and performs that
checkout for a CI-hosted run.

### Harness options and environment

Every option has an environment fallback. The repository must still be named
explicitly, either with `--repo` or with `COMENQ_SMOKE_REPO`, so an unrelated
variable cannot silently select one. `COMENQ_SMOKE_LIVE` and the token
variables have no flags. The binary defaults to `all`; the hosted
`workflow-smoke.yml` defaults to `release-dry-run`, so a default manual
dispatch needs no pull request. Selecting `all` or `delayed-comment` requires a
PR number, and the workflow refuses the run before dispatch if one is missing.

| Flag                      | Environment                          | Default             | Purpose                                                     |
| ------------------------- | ------------------------------------ | ------------------- | ----------------------------------------------------------- |
| `--repo OWNER/NAME`       | `COMENQ_SMOKE_REPO`                  | none, required      | Repository to dispatch against                              |
| `--scenario`              | `COMENQ_SMOKE_SCENARIO`              | `all`               | `all`, `delayed-comment`, or `release-dry-run`              |
| `--ref`                   | `COMENQ_SMOKE_REF`                   | `main`              | Branch or tag to dispatch from                              |
| `--pr-number`             | `COMENQ_SMOKE_PR_NUMBER`             | none                | Pull request for the delayed-comment scenario               |
| `--delay-minutes`         | `COMENQ_SMOKE_DELAY_MINUTES`         | `1`                 | Requested wait; see the delay limit below                   |
| `--comment-mode`          | `COMENQ_SMOKE_COMMENT_MODE`          | `false`             | Post and delete a real comment; takes an explicit boolean   |
| `--expected-label-prefix` | `COMENQ_SMOKE_EXPECTED_LABEL_PREFIX` | none                | Require at least one assigned label to carry this prefix    |
| `--queue-timeout-minutes` | `COMENQ_SMOKE_QUEUE_TIMEOUT_MINUTES` | `15`                | How long a job may stay queued without a runner             |
| `--run-timeout-minutes`   | `COMENQ_SMOKE_RUN_TIMEOUT_MINUTES`   | `60`                | Whole-run budget                                            |
| `--poll-interval-seconds` | `COMENQ_SMOKE_POLL_INTERVAL_SECONDS` | `10`                | Poll cadence                                                |
| `--workflow-dir`          | `COMENQ_SMOKE_WORKFLOW_DIR`          | `.github/workflows` | Checkout directory the runner checks read (must match HEAD) |
| none                      | `COMENQ_SMOKE_LIVE`                  | none                | Must be `1`; the harness refuses to run otherwise           |
| none                      | `GH_TOKEN`, then `GITHUB_TOKEN`      | none, required      | Token used for every GitHub API call                        |

### Workflow inputs

`delayed-pr-comment.yml` accepts `pr_number`, `delay_minutes`, and `message`
(required), plus two optional inputs. `dry_run` (boolean, default `false`)
skips the comment step and writes the planned comment to the step summary
instead. `correlation_id` (string, default empty) changes the run title to
`delayed-pr-comment [<id>]`; the harness uses that token to find the run it
dispatched. `release-dry-run.yml` accepts the same optional `correlation_id`,
which changes its run title to `Release Dry Run [<id>]`; without it the title
falls back to the pull-request title or ref name.

### Delayed comment and release dry runs

The delayed-comment scenario waits for the requested delay and, by default,
dispatches the workflow with `dry_run: true`. It requires the comment step to
be skipped, no comment to carry the run's token, and the measured wait to be
within 30 seconds of the requested delay. Comment absence is checked on every
completed or confirmed-terminal path, even when the run, its runners, its wait,
or its skipped step also failed, and the comment list is re-read after a short
settle interval. The workflow caps its own wait at 340 minutes and its job at
350 minutes, but the harness also refuses a delay that cannot finish inside
`--run-timeout-minutes` minus ten minutes of setup, so a 340-minute delay needs
a much larger run budget than the default. The hosted job's 180-minute timeout
bounds that budget further. Comment mode (`--comment-mode true`) is explicit:
it requires an open pull request labelled `workflow-smoke`, posts one
token-bearing comment as `github-actions[bot]`, deletes only that comment by
identifier, and fails if it survives. If a comment-mode dispatch cannot be
verified and discovery finds no owned run, the report says the outcome is
unknown and names the token; because the harness cannot prove it owns a run,
the operator must remove any late token-bearing comment manually.

The release dry-run scenario dispatches `release-dry-run.yml`. It requires a
successful run and metadata job, the four distinctly named matrix builds, a
skipped publishing job, a successful `assert-dry-run-policy` job, no new
release or release asset visible to the token, and no workflow artefacts. The
release and asset baseline is captured before dispatch and checked after
completion or a confirmed cancellation. An unexpected artefact is reported by
identifier and name and is left in place as evidence; the harness never deletes
artefacts. Because the hosted token has `contents: read`, it cannot see draft
releases; the report says whether any draft was visible and the documentation
does not claim full draft coverage.

A GitHub `workflow_dispatch` trigger is only offered from the default branch.
No live `workflow-smoke.yml` dispatch has run from this branch; the workflow
can only be dispatched after it reaches the default branch. The release dry run
also needs the pinned `determine-release-modes` action to accept
`workflow_dispatch`; the upstream source at
<https://github.com/leynos/shared-actions/blob/46fdc6895e463f3b4eb6f015cdb983ba4b4e705f/.github/actions/determine-release-modes/scripts/determine_release_modes.py>
does, and Dependabot owns future pin bumps. Hosted Release Dry Run run
[#469](https://github.com/leynos/comenq/actions/runs/47621003646) passed on a
`pull_request` event at the assessed head.

### Harness structure

`tools/workflow-smoke` is a binary crate with a small hexagonal boundary:

- `GitHubApi` (`src/github.rs`) is the port for every GitHub call.
  `OctocrabGitHub` (`src/github/client.rs`) maps endpoints; its
  `client/transport.rs` owns the HTTP client, request deadlines, and retry
  policy, and `client/pages.rs` owns pagination.
- `WorkflowSource` (`src/runners.rs`) supplies workflow YAML, with
  `FsWorkflowSource` as the production adapter. `RevisionSource`
  (`src/scenarios/revision.rs`) supplies the local `HEAD` and the tracked
  workflow cleanliness check, with `GitRevision` as the production adapter.
- `ScenarioDeps` (`src/scenarios/mod.rs`) carries the API, workflow source,
  correlation token, dispatch time, local revision, settle interval, shutdown
  source, and workflow-cleanliness flag. Scenarios receive these values; they
  never construct an adapter or read the environment themselves.
- Runner evidence is accepted only when the run's `head_sha` equals the local
  `HEAD` and `git status --porcelain -- .github/workflows` is empty. An
  uncommitted `runs-on` edit therefore fails the check instead of being
  verified against YAML GitHub never ran.
- Tests inject substitutes through the same traits: `MockGitHubApi` from
  mockall, `wiremock` for the real adapter, and fixed `RevisionSource`,
  `WorkflowSource`, shutdown, and clock values. Extend the `GitHubApi` port and
  its mocks rather than calling Octocrab from a scenario.

### Token permissions

The harness reads `GH_TOKEN`, falling back to `GITHUB_TOKEN`. The smoke
workflow binds `GH_TOKEN` to `secrets.GITHUB_TOKEN`, so a CI-hosted run always
uses the workflow token; a local operator may supply either variable.
`.github/workflows/workflow-smoke.yml` grants exactly these permissions at job
level:

| Mode         | Permission              | Purpose                                       |
| ------------ | ----------------------- | --------------------------------------------- |
| All modes    | Actions: read and write | Dispatch workflows and cancel owned runs      |
| All modes    | Contents: read          | Read the dispatched workflow YAML             |
| All modes    | Pull requests: read     | Read comments for absence and verification    |
| Comment mode | Pull requests: write    | Post and delete the one token-bearing comment |

The hosted workflow keeps one static permission set, so it grants
`pull-requests: write` in both modes; dry-run mode only reads. A local
fine-grained token needs Actions read and write, Contents read, and Pull
requests read (write only for comment mode). The release dry-run caller
declares no permission ceiling, so its effective permissions follow the
repository's default `GITHUB_TOKEN` permissions.

`GITHUB_STEP_SUMMARY` receives the same Markdown report that standard error
carries, so a CI-hosted run keeps its evidence after the log expires.

### Runner availability

The harness treats a job that stays queued without a `runner_name` as runner
unavailability. It never falls back to another label set. If a run exhausts its
queue timeout, the harness cancels only the run it owns, reports exit code `3`,
and leaves the original timeout and any cancellation error in its report.
`--queue-timeout-minutes` defaults to 15 and `--run-timeout-minutes` to 60.
`--expected-label-prefix` additionally requires at least one assigned label to
carry a prefix; it checks the requested labels GitHub reports and does not
prove which provider supplied the runner. The harness also refuses a queue and
run budget pair whose sequential worst case, plus a 20-minute margin, exceeds
the 180-minute job timeout. These budgets bound how long the harness waits on
the API; they are not hard wall-clock guarantees, because a single GitHub
request can outlive its own deadline.

The process exits with `0` on a pass, `1` on a workflow or assertion failure,
`2` on a configuration error or a refused opt-in, and `3` when a runner never
became available.

## YAML lint

`make lint` runs `make yamllint` and `make actionlint` as prerequisites.
`make yamllint` runs `yamllint --strict` over every tracked `.yml` and `.yaml`
file, reading `.yamllint.yml`, which extends the estate base
`.yamllint-estate.yml` (a verbatim copy of the concordat canon; do not edit
it). Run it from the repository root, because yamllint resolves `extends`
against the current directory. `make actionlint` checks the GitHub Actions
workflows, accepting the runner labels in `.github/actionlint.yaml`, and runs
ShellCheck over their `run:` scripts when it is on `PATH`.

Install the tools locally with `uv tool install yamllint==1.38.0`, plus the
`actionlint` and `shellcheck` release binaries or your package manager's
builds. CI installs the same pinned versions with the `install-yaml-lint`
action of `leynos/shared-actions` before it runs `make lint`. The `YAMLLINT` and
`ACTIONLINT` variables name the commands when they are not on `PATH`.

## Running uv through the helper

Every `uv` call in the Makefile goes through `scripts/uv_gate.py`, a copy of
the helper in
[shared-actions](https://github.com/leynos/shared-actions/tree/main/uv_gate),
with one exception, which does not use the helper: the spelling baseline
requires typos-config-builder at a release tag to be called directly. The
helper cleans the environment, uses the global uv cache, runs offline first,
and goes online at most once, only when uv proves a cache entry, a managed
Python or a Git source is missing. The copy is vendored byte for byte and is
never edited in place: the concordat `uv-gate-baseline` rule audits its digest,
so the repository's file-length and scripting-stack conventions do not apply to
it. A caller's `UV=/path/to/uv` is honoured by putting that uv's directory on
`PATH`, so the executable must be named `uv`. A Git-sourced tool that is not
cached yet needs uv 0.11.28 or newer; with an older uv, running the tool once
with `uvx` warms the cache.
