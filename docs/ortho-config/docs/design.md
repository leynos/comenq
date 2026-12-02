# Design Document: The `OrthoConfig` Crate

## 1. Motivation & Vision

**1.1. The Problem:** Rust application configuration is powerful but
fragmented. Developers typically hand-roll solutions by combining `clap` for
CLI, `serde` for deserialization, and `figment` or `config-rs` for layered
file/environment loading. This process involves significant boilerplate, manual
mapping of disparate naming conventions (e.g., `--kebab-case` vs.
`SNAKE_CASE`), and complex merge logic, all of which must be recreated for each
new project.

**1.2. The Vision:** `OrthoConfig` will provide a "batteries-included"
configuration solution inspired by the developer experience of tools like
`esbuild`. By using a single `derive` macro, developers will define their
configuration *once* in a plain Rust struct. The crate will then handle the
entire lifecycle of parsing, layering, merging, and deserializing from
command-line arguments, environment variables, and configuration files. The
same metadata spine will also support agent-native CLI assistance: projects
should be able to generate compact invocation context, lint command vocabulary,
and prove non-interactive, structured, bounded behaviour from the same source
that drives their human documentation. The detailed agent-native contract lives
in [agent-native-cli-design.md](agent-native-cli-design.md).

**1.3. Foreseen Benefits:**

- **For End-Users (of the application):** A consistent and predictable
  configuration experience. They can use the most convenient method (CLI, env,
  file) to configure the application, and the rules of precedence will be clear
  and unambiguous. For fields that grant capabilities or set security and
  resource boundaries, preference precedence remains separate from the
  application-defined policy authority proposed in
  [RFC 0003](rfcs/rfc-0003-trust-aware-policy-composition.md).
- **For Developers (using `OrthoConfig`):** A dramatic reduction in boilerplate
  and cognitive load. It abstracts away the tedious integration details,
  allowing developers to focus on their application's logic rather than
  configuration plumbing. This will lead to faster development, fewer bugs, and
  improved maintainability.

## 2. Core Principles & Goals

The implementation must adhere to the following principles:

- **Convention over Configuration:** The crate should have sensible defaults for
  everything: CLI flag names, environment variable names, file discovery paths,
  and merge strategies. The user should only need to add attributes for
  exceptional cases.
- **Ergonomic API:** The primary user-facing API will be a single procedural
  macro, `#[derive(OrthoConfig)]`. All functionality should flow from this.
- **Transparency:** While the crate abstracts complexity, it must not be a black
  box. Error messages must be rich, informative, and clearly attribute issues
  to their original source (e.g., "Error in `config.toml` at line 5: invalid
  type for `port`").
- **Orthogonal policy authority:** Layer order resolves ordinary preferences;
  it does not grant permission to widen protected fields. Applications define
  source authority, while OrthoConfig provides reusable monotonic composition,
  delegation, provenance, and diagnostics. See
  [RFC 0003](rfcs/rfc-0003-trust-aware-policy-composition.md).
- **Mechanical agent assistance:** Agent-native CLI behaviour must be generated
  or linted from metadata wherever possible. OrthoConfig should help developers
  enforce canonical verbs, canonical flags, structured output, bounded list
  responses, explicit mutation boundaries, and discoverable command trees
  without relying on manual review.
- **Reusable consumer contracts:** Downstream applications such as Weaver and
  Netsuke should depend on OrthoConfig for reusable command-contract machinery,
  including command metadata, documentation and agent-context IR, renderer
  metadata, vocabulary policy, `skill_manifests` validation, profile metadata,
  delivery and feedback parsers, and execution-ledger metadata. They continue
  to own authority classifications, policy choices, enforcement, command
  execution, side effects, and domain execution engines. OrthoConfig may own
  reusable policy-composition mechanics without owning those application
  decisions. The canonical command-contract boundary is documented in
  [agent-native-cli-design.md](agent-native-cli-design.md), and the
  authoritative hard and soft ship-time dependency tiers are recorded in
  [agent-native-cli-design.md](agent-native-cli-design.md) §2.2.
- **Stable migration boundary:** OrthoConfig owns compatibility for reusable
  metadata contracts and generated documentation outputs. Existing
  `cargo-orthohelp` `ir`, `man`, `ps`, and `all` formats stay compatible until
  a versioned migration is approved. Downstream applications own semantic
  execution and may ignore future agent-context or policy-report metadata when
  they only consume human-facing documentation.
- **Performance:** The configuration process happens once at startup, so raw
  performance is secondary to correctness and developer experience. However,
  the implementation should be reasonably efficient and avoid unnecessary
  allocations or processing.

## 3. High-Level Architecture

The workspace will be composed of four main parts:

1. **Procedural Macro (`ortho_config_macros`):** The `#[derive(OrthoConfig)]`
   macro. It will be responsible for parsing the user's struct definition and
   its attributes, then generating the necessary code.
2. **Core Crate (`ortho_config`):** The runtime component. It will contain the
   `OrthoConfig` trait, the core loading and merging logic, error types, and
   necessary helper functions.
3. **Localization Runtime (`ortho_l10n`):** The reusable catalogue and
   identifier layer. Applications that only need Fluent lookup and formatting
   depend on it directly, without configuration discovery, derives, Figment, or
   Clap. See [ADR-0015](adrs/adr-0015-localization-runtime-boundary.md).
4. **Dependencies:** It will be built upon the shoulders of established
   community crates: `clap`, `figment`, `serde`, `fluent-bundle`, and
   `syn`/`quote`.

The primary data flow for a user calling `AppConfig::load()` will be:

1. The call invokes the `load` method on the `OrthoConfig` trait, implemented by
   the derive macro.
2. The implementation first uses `clap` to parse command-line arguments into a
   temporary, partial `clap`-specific struct.
3. It then constructs a `figment` instance, adding providers in reverse order of
   precedence:
   - **Defaults Provider:** A struct containing default values defined in
    `#[ortho_config(default = …)]`.
   - **File Provider:** A `Toml` (or other format) provider that discovers and
     loads the configuration file.
   - **Profile Provider (opt-in):** When a struct opts in with
     `#[ortho_config(profiles)]` and a profile is selected, the selected
     `[profile.<name>]` tables overlay the file values. Each file in the
     resolved chain that defines the selected profile contributes one profile
     layer, in chain order. See
     [ADR-0012](adrs/adr-0012-profile-selection-and-layering.md).
   - **Environment Provider:** An `Env` provider configured with the correct
     prefix and key-mapping rules.

   - **CLI Provider:** The `clap`-parsed arguments are serialized into a
     `figment` provider and merged last. Fields left as `None` are removed
     before merging so that environment or file defaults remain untouched. This
     serialization step relies on `serde_json` and introduces a small overhead;
     if configuration loading becomes a hotspot, benchmark to evaluate a more
     direct approach. A helper, `sanitized_provider`, wraps sanitization and
     provider construction to avoid repeating the pattern. Empty objects are
     pruned during sanitization, ensuring that `#[clap(flatten)]` groups with
     no CLI overrides do not wipe out defaults from files or environment
     variables.

4. `figment`'s `extract()` method is called to deserialize the merged
   configuration into the user's `AppConfig` struct.
5. Array merging logic is applied post-deserialization if the "append" strategy
   is used.
6. The result, either `Ok(AppConfig)` or `Err(Arc<OrthoError>)`, is returned
   via the alias `OrthoResult<T>`. This keeps public `Result` types small while
   preserving rich error variants.

This sequence defines preference composition. A field that opts into the
trust-aware model proposed in
[RFC 0003](rfcs/rfc-0003-trust-aware-policy-composition.md) additionally
receives application-supplied authority metadata and a semantic policy family.
Its policy envelope is composed separately from ordinary scalar and collection
precedence before the final configuration is returned.

### Error ergonomics and interop

The crate provides focused extension traits to keep error conversions concise
and explicit:

- `OrthoResultExt::into_ortho()` maps external error types implementing
  `Into<OrthoError>` into `Arc<OrthoError>` within `OrthoResult<T>`.
- `OrthoMergeExt::into_ortho_merge()` maps `figment::Error` into
  `OrthoError::Merge` (wrapped in `Arc`) when extracting configurations.
- `IntoFigmentError::into_figment()` converts shared `OrthoError`s into
  `figment::Error` for test adapters or integration code that expects Figment’s
  error type, cloning the inner Figment error to retain structured details
  where available.
- `ResultIntoFigment::to_figment()` converts `OrthoResult<T>` back into
  `Result<T, figment::Error>` where this is more ergonomic.

These helpers are intentionally small and composable so call-sites remain easy
to read without hiding the semantics of error mapping.

#### Missing required values

Missing required configuration values are reported through a typed error rather
than the deserializer's first failure; the decision, requiredness matrix, and
coverage limits are recorded in
[ADR-0024](adrs/adr-0024-enumerate-missing-required-values.md). [ADR-0025](adrs/adr-0025-enumerate-missing-values-for-selected-subcommands.md)
extends that contract to selected subcommands.

- `ortho_config/src/required_values/` owns schema declarations, the recursion
  stack, the pure absence collector, and the route computation. Its public
  surface exists for generated code and for callers that implement
  `RequiredConfigSchema` manually.
- `ortho_config/src/error/` owns the payload types and their presentation. The
  display path never discovers requirements and never reads process arguments
  or the environment.
- Generated `finish` code calls the collector once, after collection overlays
  and before final deserialization. The raw generic `from_value_merge<T>` keeps
  its existing behaviour because `T` there is only `DeserializeOwned` and
  carries no schema.
- Route construction takes a loader scope. An ordinary load derives it from the
  type's route hints; a selected subcommand passes the `PREFIX_CMDS_<NAME>_`
  prefix and the `[cmds.<name>]` section its loader reads, so a diagnostic
  cannot name a value that loader never consults.
- A flattened child resolves to absence only when its type is `Option`,
  because that is the one shape for which Serde turns a failed child into
  `None`. A `#[serde(default)]` on a flattened struct does not rescue it: Serde
  applies a default to a field it never saw, and a flattened field is always
  deserialized from the unmatched keys. The composed subtree of an `Option`
  child is therefore demoted as a whole, including any nested object, while
  every other flatten keeps its requirements.
- A declared default is a supply layer only for the loader of the type that
  declares it. The schema records `Activation::DefaultBacked` for such a field,
  and `SchemaChildren::compose` requires it, because a parent never runs the
  child's loader and so never builds the defaults struct that carries the
  value. The child's own load keeps tolerating absence.
- A field-level custom deserializer outranks the declared type. Serde consults
  a field default, then a container default, and only then the field's
  deserializer; when one is installed it raises a missing-field error instead
  of calling the helper that turns absence into `None`. An `Option<T>` field
  read through `#[serde(deserialize_with = "...")]` or `#[serde(with = "...")]`
  is therefore required unless a default applies. The replacement also means
  the child's `Deserialize` implementation may never run, so a
  `#[ortho_config(nested)]` field with a custom deserializer is reported as an
  opaque leaf under its own key, and a flattened one contributes no composed
  requirement at all.
- Field keys follow Serde's own field rules rather than a general case
  conversion. `lowercase` and `snake_case` leave a struct field unchanged, and
  `PascalCase` only capitalizes the first letter of each underscore-separated
  word. A general converter would disagree on identifiers such as `api_URL` or
  `api__key`, naming a key Serde never reads.
- A `#[ortho_config(default = ...)]` value is materialized under the field's
  deserialization key, so it supplies the field wherever Serde reads that key:
  a rename, an alias, and a serialize-only rename all leave the default
  reachable.
- A node a single layer spells two accepted ways at once is neither reported
  nor descended into. A canonical key and an accepted alias name the same
  value, so Serde rejects the second spelling as a duplicate field, and an
  incomplete first spelling fails with its own missing-field error before the
  second is even reached. Different layers do not create this state for the
  root struct's own fields, where the highest layer that supplies a field
  supersedes the other accepted spellings already accumulated; a nested field
  keeps its child's key model, so separate layers can still supply its
  canonical key and an alias, and that input must use one unambiguous spelling.
  The absence is therefore the deserializer's to report, and no advertised
  route could repair it: supplying the leaf leaves both spellings in the layer.
- An environment route is offered only when the provider's transforms leave the
  spelling unchanged and the spelling can name a variable at all. A segment
  containing `=` or a NUL can never do so: every process environment treats `=`
  as the separator between name and value, and a NUL terminates the name. The
  check covers the whole path, not each segment alone, because the provider
  splits the joined name: an edge underscore merges with the `__` separator, so
  `database_.host` would be advertised as a variable the provider reads back as
  `database._host`.
- Configuration-file routes render every key as TOML accepts it, emitting a
  quoted and escaped basic string for any segment a bare key cannot express.

### 4.3. Declarative configuration merging

Figment kept the hello_world example readable, yet it forced the
`load_global_config` helper to juggle manual providers, bespoke overrides, and
bespoke error wiring.[^hello-world-feedback] The derive-generated
`compose_layers_from_iter` now owns discovery and base layer assembly. The
example adds only a single CLI layer that clears and re-applies salutation
overrides when callers pass `-s/--salutation`, avoiding hand-rolled Figment
providers while keeping replacement semantics for CLI vectors. The library now
owns the rest of the merge pipeline via the trait-driven design below:

- `DeclarativeMerge` is derived for every `#[derive(OrthoConfig)]` struct. The
  trait exposes two methods:
  - `fn merge_layer(&mut self, layer: MergeLayer<'_>) -> OrthoResult<()>` merges
    an individual layer into the accumulated configuration. Layers describe
    their provenance (`Defaults`, `File`, `Environment`, or `Cli`) so telemetry
    and tracing remain meaningful.
  - `fn finish(self) -> OrthoResult<Self::Output>` finalizes post-processing
    such as vector append strategies. For plain structs `Output = Self`.
- `MergeLayer<'a>` wraps borrowed data produced by the derive macro. CLI
  arguments and environment captures stay in `Cow<'a, serde_json::Value>` so
  the merge is zero-copy when the data already lives in memory (for example
  when passing fixtures in `rstest` as advocated in the rstest fixture
  guide).[^design-rstest] File layers hold the resolved path alongside the
  parsed value to support diagnostics inspired by the dependency injection
  testing guide.[^design-reliable]
- `MergeComposer` orchestrates the merge order. The derive macro generates a
  `fn compose_layers() -> impl Iterator<Item = MergeLayer<'static>>` that
  yields defaults, discovered files, the selected profile when profiles are
  enabled, environment variables, and finally CLI overrides. The iterator
  deliberately separates discovery from merging so behavioural tests can inject
  synthetic layers without touching the file system.[^behavioural-testing]

This design removes Figment from the public API. Applications call the new
`AppConfig::load()` (generated by the macro) which internally feeds layers into
`DeclarativeMerge`. The example crate’s `Overrides` and `FileLayer` shims
disappear; their functionality is subsumed by `MergeLayer`. Failures inside
`merge_layer` immediately map to `OrthoError::Merge`, so downstream binaries no
longer wrap Figment errors by hand.[^hello-world-feedback]

Deriving `DeclarativeMerge` keeps configuration structs declarative. Each field
expands to a match arm that decides how to overlay the incoming value. Scalars
overwrite, `Option<T>` respects the "set when Some" rule, and `Vec<T>` honours
the attribute-driven strategy from section 4.6. Nested structs delegate to
their own `DeclarativeMerge` implementation, ensuring subcommand namespaces are
merged consistently without the manual `apply_greet_overrides` helper
highlighted in the example feedback.

The merge state stores a `serde_json::Value` alongside append buffers for
vector fields, so attribute-driven strategies can extend collections without
dropping defaults. The buffers retain raw JSON arrays instead of re-serializing
typed vectors. That avoids an accidental `Serialize` bound on element types
while still rejecting non-array payloads during layer ingestion. `MergeLayer`
wraps the JSON blob alongside its provenance and an optional source path, so
diagnostics retain context. `merge_layer` overlays objects recursively by key,
replaces scalars wholesale, and defers to the append buffers when a field uses
the vector strategy. Other arrays continue to mirror Figment’s replace
semantics. The macro also emits a `merge_from_layers` helper on every
configuration struct, so tests and behavioural fixtures can compose layers with
`MergeComposer` without instantiating the CLI parser. This zero-allocates when
callers pass borrowed values (for example, from `rstest` fixtures) and keeps
merging deterministic in unit tests.

```rust
use hello_world::cli::GlobalArgs;
use ortho_config::MergeComposer;
use serde_json::json;

let mut composer = MergeComposer::new();
composer.push_defaults(json!({
    "salutations": ["Hello"],
    "recipient": "Ada"
}));
composer.push_environment(json!({
    "salutations": ["Greetings"],
}));

let globals = GlobalArgs::merge_from_layers(composer.layers())
    .expect("layers merge successfully");
assert_eq!(globals.recipient.as_deref(), Some("Ada"));
assert_eq!(
    globals.salutations,
    vec![String::from("Hello"), String::from("Greetings")]
);
```

The derive macro also emits a helper named `merge_from_layers` that accepts any
iterator of `MergeLayer<'static>` and returns `OrthoResult<Self>` for tests.
Developers can construct deterministic `MergeLayer` fixtures (for example,
static TOML blobs in doctests following the guidance in
[Rust doctest DRY guide](rust-doctest-dry-guide.md)) while keeping the
production loader unchanged.

Generated configuration structs now include `compose_layers()` and
`compose_layers_from_iter(...)` helpers that assemble the default, discovered
file, environment, and CLI layers into a `LayerComposition` without exposing
Figment. The public `load()` path delegates to this builder before invoking
`merge_from_layers`, keeping discovery concerns separate from merge semantics
and enabling callers to inject bespoke layers (for example, application
overrides) ahead of the final merge.

### 4.4. Hello world example testing strategy

The `examples/hello_world` crate now anchors both unit and behavioural testing
for the workspace. Deterministic components such as CLI parsing, validation,
and plan construction are covered with `rstest` parameterizations; fixtures
expose pre-populated `HelloWorldCli`, `GreetCommand`, and `TakeLeaveCommand`
values to exercise edge-cases like conflicting modes, blank input, and
punctuation overrides. End-to-end workflows are expressed with `rstest-bdd`
scenarios that invoke the compiled binary under the stock Rust test harness.
The behavioural harness exposes a `hello_world_harness` fixture that owns a
`tempfile::TempDir`, writes `.hello_world.toml` snapshots via
`cap_std::fs_utf8`, and layers environment overrides before spawning the
command. Each scenario receives a fresh working directory, ensuring precedence
checks (file → environment → CLI) stay deterministic and the developer's
environment remains pristine. Compile-time tag filters keep `@requires.yaml`
scenarios out of non-`yaml` builds without ad-hoc runtime filtering.

Unit tests that exercise CLI overrides use `ConfigFixture`, which creates a
fresh `TempDir` and scopes file writes through a directory capability. Its
`ConfigDiscovery` is rooted at that fixture and receives a closed `MapEnv`, so
discovery and merge inputs are explicit. The `sample_config` fixture reads the
shipped baseline and override files through a directory capability, stages
copies in a fresh `ConfigFixture`, then injects the selected paths into the
source-aware loaders. Public loaders keep their process-backed defaults.

Message tests use the private `build_take_leave_plan_with_greet_loader` seam to
provide deterministic greeting defaults; the public `build_take_leave_plan`
continues to load defaults through the process-backed loader. A child-process
test covers the supported process-backed subcommand loader: it clears the
child's environment, supplies fixture values for `HOME`, `XDG_CONFIG_DIRS`, and
the test setting, then asserts that the environment value overrides the file
value while another file-only value remains available. The child also receives
`LLVM_PROFILE_FILE` when set; relative profile paths are resolved against the
parent test's working directory before launch.

The example now ships repository-managed samples in `config/baseline.toml` and
`config/overrides.toml`. The baseline file captures the values exercised by the
demo scripts and behavioural scenarios, while `overrides.toml` extends it to
highlight inheritance by tweaking the recipient and salutation. Both the POSIX
shell and Windows scripts copy these files into a temporary working directory
before invoking `cargo run` so that configuration layering can be demonstrated
without mutating the caller's checkout.

`MergeComposer` feeds these files, environment variables, and CLI arguments into
`DeclarativeMerge`. Discovery still honours `HELLO_WORLD_CONFIG_PATH` first,
then standard user configuration directories (`$XDG_CONFIG_HOME`, each entry in
`$XDG_CONFIG_DIRS`, and `%APPDATA%` on Windows), the user's home directory
(`$HOME/.config/hello_world/config.toml` and `$HOME/.hello_world.toml`), and
finally the working directory. Behavioural tests exercise each path and assert
that environment overrides win over files while CLI wins overall. Additional
unit tests confirm that salutation vectors append deterministically and that
subcommand defaults flow straight from `[cmds.greet]` and `[cmds.take-leave]`
sections without bespoke glue code.

### 4.5. Configuration discovery helper

`ConfigDiscovery` now wraps the path search order previously handwritten in the
example. A builder customizes the environment variable, dotfile name, project
roots, and the canonical config filename without duplicating the discovery
routine. The helper maintains the precedence from the example: explicit
overrides via `<PREFIX>_CONFIG_PATH`, then XDG locations (including `/etc/xdg`
when `XDG_CONFIG_DIRS` is unset), Windows application data directories, the
user's home directory, and finally project roots. Candidates are gathered
without duplication, using case-insensitive comparison on Windows to avoid
repeated I/O. Consumers can call `utf8_candidates()` to receive
`camino::Utf8PathBuf` values when they prefer strong UTF-8 typing.

When a struct applies the new `#[ortho_config(discovery(...))]` attribute the
derive macro feeds the builder and adopts its output. Callers can therefore
rename the generated CLI flag, expose a short alias, or change the default
filenames used during discovery without introducing custom glue code. The
attribute mirrors the builder surface and lists:

- `app_name`
- `env_var`
- `config_file_name`
- `dotfile_name`
- `project_file_name`
- `config_cli_long`
- `config_cli_short`
- `config_cli_visible`
- `env_vars`
- `explicit_mode`
- `automatic_mode`
- `scope_order`
- `project_root_from`

It retains the previous defaults when callers omit these properties.
Behavioural tests in the `hello_world` example exercise the new `--config`/`-c`
flags alongside the environment overrides to confirm the precedence order is
preserved.

Automatic candidates are partitioned into `System`, `User`, and `Project`
scopes. `compose_layers()` retains its historic first-successful-file
behaviour: the candidate list is scanned most-preferred first and the scan
stops at the first file that loads.

Consumers that need layered configuration select `AutomaticMode::StackScopes`
and an ordered scope list. Every requested scope is resolved in `scope_order`
and every applicable candidate within it is loaded, so the result is a stack of
all the files that exist rather than the one highest-priority file. Because a
`MergeComposer` applies layers in order and the last one wins, scope order is
precedence order: project layers naturally override user layers.

Two orderings meet here and they run in opposite directions. The candidate list
is a *preference* order — most-preferred first, since index 0 is what the
first-wins scan selects. A composed layer list is a *precedence* order — last
applied is highest. A scope therefore walks its candidates in reverse
preference order, applying the least-preferred location first and the
most-preferred last, so the historically-winning location still wins while
every lower-preferred location contributes a base layer for the keys it alone
sets. This keeps "later applied wins" as the single rule for the whole system.
Emitting candidates in preference order instead would let a fallback such as
`~/.demo.toml` silently override `$XDG_CONFIG_HOME/demo/config.toml`, inverting
established behaviour the moment a second location starts loading.

Canonical paths are de-duplicated across scopes, retaining the earliest
position in application order — which, within a scope, is the lowest-precedence
one. The `extends` chain of each file remains parent-first, so a parent is
still applied before the child that overrides it.

`StackScopes` attempts every applicable candidate rather than stopping at the
first success, so it opens files the first-wins scan never reached. Their
defects are reported through the usual partitioned diagnostics instead of being
swallowed, and a failed lower-preferred candidate does not prevent the layers
that did load from being returned.

`ConfigFilePolicy` adds an ordered chain of explicit selectors above automatic
discovery. A winning CLI or environment selector suppresses later selectors and
automatic probing. `RequiredExclusive` reports a selected-file failure without
falling back; `Optional` accepts an absent selected path. The policy returns a
replayable `FileLayerOutcome`, allowing callers to inspect scalar file values
early and then add the same layers to a `MergeComposer`.

The selector vocabulary lives in
`ortho_config/src/discovery/policy_selector.rs`, which owns
`ConfigPathSelector`, `ExplicitMode`, and `ResolvedSelection`; `policy.rs` owns
`ConfigFilePolicy` and `FileLayerOutcome`. The split keeps the selector's
ordering rules — where a value came from and which selector wins — separate
from the policy's decision about whether a failed selected file is tolerated.
Callers reach the selector types through the `discovery` re-export; do not push
policy decisions into the selector module, and do not duplicate the ordering
rules at a call site.

The project scope is rooted at the working directory by default. A policy that
needs it elsewhere replaces every automatic project root with one
caller-selected directory, either by calling `ConfigFilePolicy::project_root`
on a hand-built policy or by naming a CLI field through the derive attribute
`project_root_from`. The named field must be a non-skipped `PathBuf` or
`Option<PathBuf>`, and the derive rejects any other field at compile time; a
`None` value leaves the default root in place.

`ConfigDiscovery::load_first` delegates to `load_config_file`. The walk keeps
the first candidate that loads, but it does **not** stop there: every remaining
*required* candidate is still attempted, because its failure must be reported
even when a value has already been found. Only optional candidates are skipped
after a success. Required candidates are fatal: a path added with
`add_required_path`, or a non-empty path selected by the builder's `env_var`
selector, reports its missing, unreadable, malformed, disabled-format,
`extends`, or unanchorable-relative-path failure even when a later candidate
loads. An empty path given to `add_required_path` names no file and is a
required assembly failure rather than a candidate, whereas an empty selector
*value* selects nothing. Paths are resolved and read natively, so a selected
name that is not valid Unicode is never substituted by its lossy
replacement-character spelling. That matches the derive-generated
`compose_layers` policy, which always appends required errors, and chain
composition reports a malformed file as `OrthoError::File` on that route too.
Automatic discovery candidates stay optional, preserving the buffered-error
policy established for
[issue 96](https://github.com/leynos/ortho-config/issues/96). When a required
candidate fails, or when no candidate loads and an optional candidate recorded
an error, the helper returns `Err` containing the aggregated diagnostics
(required diagnostics, plus optional diagnostics only when nothing loaded) so
callers can surface them together. If no candidates exist, or every candidate
was optional and absent, the function returns `Ok(None)`. Returning
`OrthoResult` keeps the API aligned with the rest of the crate and allows
downstream binaries to continue using their existing `From<Arc<OrthoError>>`
implementations.

Discovery reads the named environment variables it needs — the
configuration-path selector, the XDG base directories, the Windows
application-data variables, and the user's home directory — through the
injectable `EnvSource` boundary (`ortho_config/src/env_source.rs`). The trait
carries two distinct capabilities: `get` performs name-based
environment-variable lookup, and the separate `home_fallback` supplies the
platform home-directory fallback consulted only when neither `HOME` nor
`USERPROFILE` is set — an injected source can suppress it, so a test's
candidate list stays machine-independent. The trait is object-safe and offers
lookup by name only; it deliberately has no enumeration method because a
process holding many unrelated secrets must never have its environment scanned
by undirected enumeration, copied in bulk, or logged in bulk. Callers that know
a variable name may still request, copy, or log that variable's value.
`ProcessEnv` is the default and preserves existing behaviour exactly; `MapEnv`
supplies a fixed, deterministic set of values for tests and for embedding
`OrthoConfig` in another tool. The environment merge layer has a deliberately
separate `ScanEnvSource` capability: `CsvEnv::with_source` enumerates only
through that explicit type, retaining `EnvSource`'s lookup-only safety
property. The injected `CsvEnv` path replays only its declarative prefix, case,
split, and CSV transforms; arbitrary `map` and `filter_map` closures are opaque
and are rejected when a source is injected. The process-backed path remains
delegated to figment and keeps its existing behaviour. Source-aware derived
loading uses `OrthoConfig::load_from_iter_with_sources`, so one `MapEnv` can
drive discovery and `APP_*` merging without a process environment mutation.
Profile-opted-in structs extend the same boundary to selection through the
`load_with_profile_from_iter_with_sources` entry point and its
`compose_layers_with_selection_from_iter_with_sources` primitive, so a test can
resolve a profile from a `MapEnv` without touching the process environment; the
process-backed `load_with_profile_from_iter` remains for the ordinary case.
This completes [issue #412](https://github.com/leynos/ortho-config/issues/412).

Default project-root resolution is a distinct boundary.
`ConfigDiscoveryBuilder` asks its environment source for the working directory
(`EnvSource::current_dir`, which defaults to `std::env::current_dir` and which
`MapEnv::with_current_dir` pins; a private test-only resolver closure can
override it, see `discovery/builder.rs`). When no explicit project roots are
configured and that lookup fails, discovery does not fail: it omits only the
implicit default project root and emits the bounded `discovery.project_root`
event with `state = "cwd_unavailable"`. Configuring one or more explicit
project roots suppresses the resolver entirely, since a caller who names roots
has taken responsibility for them.

A path the source names resolves against that same working directory unless it
is already complete. Completeness is `Path::is_absolute()` and nothing weaker,
which on Windows admits only a prefix followed by a root. The two shapes
between absolute and relative therefore follow the resolver's relative rule
rather than escaping to process state
([ADR-0029](adrs/adr-0029-windows-path-shapes-in-injected-working-directories.md)):

- In derived discovery a drive-less rooted path (`\config.toml`) is joined to
  the source's working directory, and the join keeps that directory's prefix —
  drive, UNC share, or verbatim prefix — so the candidate names the injected
  drive. A drive-relative path (`C:config.toml`) is dropped, because Windows
  would resolve it against that drive's own current directory, and the selector
  telemetry reports the existing `dropped` state.
- In subcommand path discovery both shapes count as unusable, like a plain
  relative value, and the `HOME` → `USERPROFILE` → `home_fallback()` ladder
  moves on. That resolver has no working directory to anchor against, so
  refusing is its only consistent rule.

On Unix-likes a rooted path is absolute, so neither shape arises and only plain
relative paths are anchored.

### Discovery telemetry and metrics

Configuration discovery emits structured `tracing` events drawn from a closed
vocabulary declared in `ortho_config/src/discovery/telemetry.rs`:

- `discovery.source_selected` — `source`: `process` or `injected`.
- `discovery.selector` — `state`: `not_configured`, `unset`, `empty`,
  `accepted`, or `dropped` (a relative selector whose source reported no
  working directory to resolve it against).
- `discovery.xdg` — `config_home` and `dirs`: `absent`, `empty`, or `present`;
  `resolution`: `default` or `list`.
- `discovery.home` — `source`: `home`, `userprofile`, `fallback`, or `none`.
- `discovery.attempt` — `operation`: `discover_first`, `compose_layers`, or
  `policy_resolve`.
- `discovery.candidate` — `operation`; `outcome`: `required_failure` or
  `optional_failure`; `required`: `bool`; `source`: `required_explicit`,
  `explicit`, `selector`, `xdg`, `windows`, `home`, or `project`; `category`:
  `file`, `cyclic_extends`, `extends_depth`, `gathering`, `validation`, or
  `other`; `scope`: `system`, `user`, or `project`, present only when a scoped
  walk met the candidate and omitted on the flat first-wins walk.
- `discovery.project_root` — `state = "cwd_unavailable"`, emitted only when
  the default project-root resolver fails.
- `discovery.load` — `operation`: `discover_first`, `compose_layers`, or
  `policy_resolve`; `outcome`: `success` or `not_found`, plus
  `required_failure` or `optional_failure` under `policy_resolve`, which has no
  `discovery.candidate` event to report a failed selected file and so carries
  the terminal outcome here; on success only, `source`: `required_explicit`,
  `explicit`, `selector`, `xdg`, `windows`, `home`, or `project`, naming the
  rung that produced the winning candidate, and omitted for `policy_resolve`,
  which consults no candidate list; `scope`: `system`, `user`, or `project`,
  present only as the per-scope terminal event of a scoped walk, and omitted
  for the flat first-wins walk even when it reports a `source`.
- `discovery.policy` — `operation`: `policy_resolve`; `selector_class`: `cli` or
  `environment`, omitted when no selector matched and the supplied scopes
  produced the layers.

Behind the optional `metrics` feature, discovery also increments three counter
families using the same bounded labels:

- `ortho_config.discovery.attempts`, labelled `operation`.
- `ortho_config.discovery.outcomes`, labelled `operation` and `outcome`.
- `ortho_config.discovery.candidate_failures`, labelled `operation`, `source`,
  and `category`.

Every field is a `&'static str` drawn from a closed set declared in
`telemetry.rs`, or a `bool`. Neither the events nor the metric labels ever
carry an environment variable's value, a resolved filesystem path, a
configuration value, file contents, or a raw error string.

The vocabulary and the emitters are separate modules. `telemetry.rs` declares
the label constants and holds the callsites whose field lists are fixed.
`telemetry_events.rs` holds one callsite per field subset, because a `tracing`
event's field names are fixed in its static metadata by the macro's field list:
recording `None` omits a value but leaves the name, so a field documented as
"omitted" needs its own call. `telemetry.rs` dispatches to those emitters and
is the only module that calls them. The counters sit behind the `metrics`
feature in `telemetry_counters.rs`. The
[developers' guide](developers-guide.md) records the one-emission-per-function
rule that shapes these callsites and the metadata-level test that pins the
field names.

### Aggregated errors

To surface multiple failures at once, `OrthoError::aggregate<I, E>(errors)`
accepts any iterator of items that implement `Into<Arc<OrthoError>>`. When the
caller cannot guarantee errors are present, the fallible
`OrthoError::try_aggregate` returns `Option<OrthoError>`. For a single error,
the helper unwraps it and returns the underlying `OrthoError`; for two or more
errors it returns `OrthoError::Aggregate` containing a shared collection.

### CLI and Configuration Merge Flow

```mermaid
flowchart TD
    CLI[CLI Arguments]
    Flattened[Flattened Groups]
    Prune[Prune Empty Objects]
    Config[Config File/Env]
    Merge[Merged Config]
    Error[OrthoError::Merge on Failure]

    CLI --> Flattened
    Flattened --> Prune
    Prune --> Merge
    Config --> Merge
    Merge -->|Success| Merged
    Merge -->|Failure| Error
```

```mermaid
erDiagram
    CLI_ARGS ||--o{ FLATTENED_GROUPS : contains
    FLATTENED_GROUPS ||--o| CONFIG : merged_into
    CONFIG ||--o| MERGED_CONFIG : produces
    MERGED_CONFIG ||--o| ORTHOERROR : error_on_failure
```

## 4. Component Deep Dive

### 4.1. The `OrthoConfig` Trait

This defines the public API. It will be simple:

```rust
// in ortho_config/src/lib.rs

pub use ortho_config_macros::OrthoConfig;

pub trait OrthoConfig: Sized + serde::de::DeserializeOwned {
    /// Loads, merges, and deserializes configuration from all available
    /// sources according to predefined precedence rules.
    fn load() -> OrthoResult<Self>;
    
    // Potentially add other methods in the future, e.g.,
    // fn load_from(path: &Path) -> OrthoResult<Self>;
}
```

### 4.2. The `#[derive(OrthoConfig)]` Macro

This is the most complex component. It needs to perform the following using
`syn` and `quote`:

1. **Parse Attributes:** Define `#[ortho_config(...)]` attributes for both
   struct-level (e.g., `prefix`, `file_name`) and field-level (e.g., `cli_long`,
   `env`, `default`, `merge_strategy`). A small helper named
   `parse_ortho_config` walks all attributes once and delegates each nested
   meta item to a callback. Both struct- and field-level parsers call this
   helper, so the iteration logic is not duplicated. The inner type extraction
   uses a generic `type_inner` function that accepts the wrapper name, with
   thin wrappers such as `option_inner` forwarding to it. The matcher focuses
   on the final path segments, so crate-relative forms like
   `crate::option::Option<T>` are recognized.
2. **Generate a `clap`-aware Struct:** In the generated code, create a hidden
   struct derived from `clap::Parser`. Its fields should correspond to the main
   struct's fields but be wrapped in `Option<T>` to capture only user-provided
   values. The macro translates `#[ortho_config(cli_long="…")]` and
   `#[ortho_config(cli_short='x')]` attributes into `#[arg(long=…, short=…)]`
   on this struct. When these attributes are absent, long names are derived
   automatically from the field name with underscores replaced by hyphens (not
   fully kebab-case), so the generator never emits underscores. Short names
   default to the field's first character. If the short letter is already used,
   the macro tries the upper-case variant. A further collision triggers a
   compile error and requires the user to supply `cli_short`. Short flags must
   be ASCII alphanumeric and cannot reuse clap's `-h` or `-V`. Generated long
   flags use only ASCII alphanumeric characters plus `-`, and overrides
   provided via `cli_long` must obey the same constraint. Long names may not be
   `help` or `version`. Fields marked `#[command(subcommand)]` or
   `#[clap(subcommand)]` are treated as command selectors rather than
   configuration fields. The derive omits them from generated CLI/default/merge
   field paths and uses the field type's `OrthoConfigSubcommandDocs`
   implementation to populate recursive `DocMetadata.subcommands` values.

   **Spelling opt-outs.** Both `cli_long` and `cli_short` accept `false`, in
   the flat keys and in the nested `cli(long = …)` and `cli(short = …)` forms.
   The parsed value is three-state: absent means "derive", a literal means "use
   this", and `false` means "disabled". `true` is rejected, because deriving is
   expressed by omitting the key. A disabled spelling is neither validated nor
   reserved: the duplicate and reserved-name checks (`help`, `version`, `-h`,
   `-V`) describe flags the parser accepts, so a field with no long option
   claims no long name and a field with no short option claims no letter. The
   opt-outs exist for documentation-only consumers such as `cargo-orthohelp`,
   whose real parser is usually handwritten. Disabling both spellings
   normalizes the field onto the existing `skip_cli` path during parsing, so
   there is one configuration-only shape rather than two: the parser carries no
   argument, the documentation metadata reports `cli: None`, and the
   environment and file metadata are retained. A `config_path` field cannot
   take that path, because discovery reads the parsed `config_path` argument
   unconditionally. The nested `cli(…)` namespace is a closed set of four keys —
   `long`, `short`, `value_name`, and `hide_in_help` — and an unknown key is a
   hard error, so a guessed opt-out spelling fails at compile time instead of
   being discarded.
3. **Generate `impl OrthoConfig for UserStruct`:**
   - This block contains the `load_from_iter` method used by the `load`
     convenience function.
   - The generated loader performs the architectural flow described in section
     3, parsing the CLI into the hidden struct before layering file and
     environment sources.
   - It dynamically generates the `figment` profile based on parsed attributes.
     For example, it uses the `prefix` attribute for
     `figment::providers::Env::prefixed(…)`.

### 4.5. Orthographic Name Mapping

The macro must enforce naming conventions automatically.

- **Struct Field to CLI Flag:** A field `listen_port` should automatically
  become `--listen-port` unless overridden by
  `#[ortho_config(cli_long = "…")]`. This involves replacing underscores with
  hyphens (i.e., not fully kebab-case).
- **Struct Field to Env Var:** A field `listen_port` within a struct with
  `#[ortho_config(prefix = "MY_APP")]` should become `MY_APP_LISTEN_PORT`.
  Nested structs (e.g., `database.url`) should become `MY_APP_DATABASE__URL`
  (using a configurable delimiter). This involves converting `snake_case` to
  `UPPER_SNAKE_CASE`.
- **Struct Field to File Key:** This is handled by `serde` and `figment`. By
  default, `serde` expects file keys to match Rust field names (`snake_case`).
  We can consider adding a struct-level attribute
  `#[ortho_config(rename_all = "kebab-case")]` which would pass the
  corresponding `#[serde(rename_all = "…")]` attribute to the user's struct.

### 4.6. Array (`Vec<T>`) Merging

This is a key user-experience feature.

- **`merge_strategy = "append"` (Default):** The generated `load()` function
  cannot simply use `figment::extract()` when merging arrays. It must:
  1. Create separate `figment` instances for each source layer (File, Env, CLI).
  2. Extract the `Vec<T>` field from each layer individually, ignoring errors if
     the field is absent.
  3. Concatenate the resulting `Vec`s in the correct order (File -> Env -> CLI).
  4. Create a final "override" `figment` provider containing only the merged
     `Vec`.
  5. Merge this override provider on top of the main `figment` instance before
     calling `extract()` on the final result. This ensures the combined `Vec`
     is present for deserialization.

### 4.7. Error Handling

A custom, comprehensive error enum is non-negotiable for a good user experience.

```rust
// in ortho_config/src/error.rs

use thiserror::Error;

/// Wraps multiple configuration errors and implements [`Display`].
pub struct AggregatedErrors(pub Vec<Arc<OrthoError>>);

impl std::fmt::Display for AggregatedErrors {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, err) in self.0.iter().enumerate() {
            if i > 0 {
                writeln!(f)?;
            }
            write!(f, "{}: {err}", i + 1)?;
        }
        Ok(())
    }
}

#[derive(Debug, Error)]
pub enum OrthoError {
    #[error("Failed to parse command-line arguments: {0}")]
    CliParsing(#[from] Box<clap::Error>),

    #[error("Configuration file error in '{path}': {source}")]
    File {
        path: std::path::PathBuf,
        #[source]
        // Wraps IO and TOML parsing errors.
        source: Box<dyn std::error::Error + Send + Sync>,
    },

    #[error("Failed to gather configuration: {0}")]
    Gathering(#[from] Box<figment::Error>),

    #[error("Failed to merge CLI with configuration: {source}")]
    Merge { #[source] source: Box<figment::Error> },

    #[error("multiple configuration errors:\n{0}")]
    Aggregate(Box<AggregatedErrors>),

    // More specific errors as needed
    #[error("Validation failed for '{key}': {message}")]
    Validation {
        key: String,
        message: String,
    },
}
```

The implementation must be careful to wrap errors from `clap`, `figment`, and
file IO into this enum, adding contextual information (like file paths) where
possible. `Gathering` covers failures while sourcing defaults from files or the
environment. When CLI values are overlaid onto those defaults, any merge or
deserialization failures map to `Merge`.

Some applications prefer `Cli::try_parse()` over `Cli::parse()`, so they retain
full control of diagnostics and error reporting. `clap` reports `--help` and
`--version` via `ErrorKind::DisplayHelp` / `DisplayVersion`. To preserve the
expected zero exit code without relinquishing control to `clap`, the runtime
exposes `ortho_config::is_display_request`. Entry points inspect the error via
this helper and delegate to `err.exit()` before mapping it into their own error
type, keeping process exits well-defined and preventing regressions where help
text is treated as a failure.

### 4.8. Configuration File Discovery

On Unix-like systems and Redox, the crate uses the `xdg` crate to locate
configuration directories. It respects `XDG_CONFIG_HOME` and falls back to
`$HOME/.config` when the variable is unset.

On Windows and other platforms, the `directories` crate provides the standard
paths for configuration files. On Windows this uses the Known Folder API and
resolves to `%APPDATA%` (a.k.a. `FOLDERID_RoamingAppData`) and `%LOCALAPPDATA%`
(`FOLDERID_LocalAppData`). The crate does not consult `XDG_CONFIG_HOME` at all.

Support for `XDG_CONFIG_HOME` on Windows could be added later using
`directories` to mimic the XDG specification.

#### Subcommand file discovery

Subcommand loading resolves its own candidates through
`candidate_paths_at(prefix, base, source)`. It does not use `ConfigDiscovery`;
instead it re-implements the XDG candidate search against an injected
`EnvSource` rather than calling the `xdg` crate. An oracle child-process test
pins parity with XDG-3 `find_config_file`.

The inputs are a `SubcommandFileContext`: an explicit local base path and a
lookup-only `EnvSource`. Named lookups cover `HOME`, `USERPROFILE` (non-Unix),
`XDG_CONFIG_HOME`, and `XDG_CONFIG_DIRS`. On non-Unix targets the source's
`config_dir_fallback()` supplies the native platform configuration directory,
which `ProcessEnv` backs with `directories::BaseDirs`.

On Unix and Redox, candidates are generated in this order: the injected `HOME`
with `.<prefix>.<ext>` files; the XDG bases — `XDG_CONFIG_HOME` when it is
absolute, otherwise `$HOME/.config`, otherwise the source's `home_fallback()` —
followed by every absolute entry of `XDG_CONFIG_DIRS` (defaulting to `/etc/xdg`
when unset, empty, or entirely relative), each joined with the prefix; and
finally the explicit base with `.<prefix>.<ext>`. On other targets the order is
`HOME`, else `USERPROFILE`, else `home_fallback()`, with `.<prefix>.<ext>`
files; the source's `config_dir_fallback()` scoped by the prefix, with
`config.<ext>` files; and then the explicit base with `.<prefix>.<ext>`.

Within the XDG bases only the first existing `<base>/config.<ext>` is kept per
extension, in base order. Existence uses metadata-only semantics, so a
directory at a candidate path counts as existing, matching the `xdg` crate's
`find_config_file`. The process-backed `load_and_merge_subcommand*` wrappers
keep the historical behaviour by passing `Path::new(".")` and `ProcessEnv`.
Absence is the only probe outcome that means "no candidate": any other failure
is reported as an `OrthoError::File` naming the probed path and aborts the load
before a file is selected, rather than treated as an absent candidate.

### 4.9. Comma-Separated Environment Lists

Environment variables often provide simple comma-separated strings for lists.
The crate introduces a `CsvEnv` provider that wraps `figment::providers::Env`
and converts comma-separated values into arrays unless the value already
resembles structured data. This preserves JSON syntax while allowing variables
like `DDLINT_RULES=A,B,C` to deserialize as `["A", "B", "C"]`. Values
containing literal commas must be wrapped in quotes or brackets to avoid being
split. The derive macro now uses `CsvEnv` instead of `Env` so list handling is
consistent across files, environment, and CLI inputs.

Each variable becomes its own nested dictionary, and those dictionaries are
combined with a recursive merge rather than a shallow insertion. Two variables
that share a parent therefore contribute sibling keys to one object:
`APP_DATABASE__URL` and `APP_DATABASE__POOL_SIZE` both survive under
`database`. The merge follows these rules at every depth:

- two objects keep the union of their keys, merged recursively;
- a key present in only one dictionary is inserted;
- two leaves at one key take the later value, matching Figment's merge
  precedence; and
- an object paired with a leaf is rejected with a diagnostic naming the dotted
  key path and both type names.

The last rule matters because environment enumeration order is not stable:
`ScanEnvSource` implementations such as `MapEnv` iterate a hash map, and the
process environment has no guaranteed order either. Silently letting the last
variable win would make the loaded configuration depend on that order, so the
conflict is reported instead. The check compares both sides after they are
known, so either visitation order yields the same error for one conflicting
pair.

The determinism guarantee is per pair, not across the whole environment. When
several independent object/leaf conflicts exist, the first one encountered is
reported, so the named path can vary between orders even though every order
fails. Two variables that assign the same leaf keep Figment's incoming-wins
rule and therefore remain order-dependent; that is the selected leaf
precedence, not a collision. See
[ADR-0028](adrs/adr-0028-reject-scalar-object-collisions-when-merging-environment-keys.md).

A consumer whose documented configuration accepts values outside that single
scalar rule can register a per-path parser with `CsvEnv::value_parser`. The
registry is keyed by the normalized dotted path the provider emits after its
prefix, case, and split transforms, and matches case-insensitively. A
registered parser receives the raw, untrimmed value and its result replaces
both CSV parsing and the default scalar rule for that path only; every other
path keeps `parse_scalar` behaviour. This keeps the layer-wide rule intact
while allowing, for example, one Boolean field to accept `1` and `0` beside an
integer field for which `1` must stay numeric. A parser failure is reported
against the full configuration path by prepending the collected key's
components to the error's path, and is recorded under the closed `value_parser`
telemetry category. The hook applies only to manual `CsvEnv` composition: no
derive attribute exposes it to the generated loaders, so a derived loader
cannot select a different parser per field.

Registry lookup compares the emitted normalized key exactly, folding only ASCII
case. Registration trims whitespace around each dot component, so a caller may
write `" database.enabled "`, but an emitted key is never trimmed: Figment
trims the whole key yet preserves whitespace inside a component, so
`database. enabled` is a distinct path that does not inherit a registration for
`database.enabled`. A path containing an empty component, including the empty
path, registers nothing; that is a silent no-op rather than an error, because
the builder stays infallible and no emitted key can contain an empty component.

### 4.10. Configuration Inheritance

Some projects require a base configuration that can be extended by other files.
A configuration file may specify an `extends` key whose value is a relative or
absolute path to another file. When present, the loader first loads the
referenced file and then merges the current file over it. The path is resolved
relative to the file containing the `extends` key. On Windows a drive-relative
value such as `C:base.toml` is rejected with a `File` error naming the
extending file: `Path::join` would return it unchanged, leaving Windows to
resolve it against that drive's process working directory, so the parent could
come from outside the selected file's tree. A configuration that relied on that
form was already loading a process-relative file; write the parent as an
absolute path, or relative to the extending file, to name the target
explicitly. Missing files are reported with a not-found error that names both
the resolved absolute path and the extending file. The loader detects cycles
and reports a `CyclicExtends` error listing the chain of files.

To avoid missing loops on case-insensitive filesystems, such as Windows and the
default macOS configuration, the loader stores case-folded canonical paths
while tracking visited files. On Windows only ASCII characters are folded to
reflect the platform's case-insensitive comparison rules, whereas macOS uses a
Unicode-aware fold. Referencing the same file with different casing now
triggers the usual `CyclicExtends` diagnostic rather than re-entering the cycle.

The chain is walked iteratively in both the merged-Figment and layered loaders,
so a long acyclic chain consumes no process stack. A single chain may name at
most `MAX_EXTENDS_DEPTH` files, counting the file that starts it; a deeper
chain returns `OrthoError::ExtendsDepthExceeded`, which names the limit and the
chain resolved so far, before the offending file is read. The cycle check runs
first, so a loop that closes at the limit is still a `CyclicExtends` diagnosis
rather than a depth violation.

Precedence across all sources becomes:

1. Base file specified via `extends`
2. The extending file itself
3. The selected profile, when profiles are enabled
   (`#[ortho_config(profiles)]`): one overlay layer per file in the chain that
   defines the selected profile, in chain order (base first), per
   [ADR-0012](adrs/adr-0012-profile-selection-and-layering.md)
4. Environment variables
5. Command‑line arguments

Prefixes and subcommand namespaces are applied at each layer just as they would
be without inheritance. Profiles are strictly opt-in: without the attribute the
precedence remains the four tiers above minus the profile tier.

### 4.11. Improved Subcommand Merging

Earlier versions extracted subcommand defaults before applying CLI overrides.
Missing required fields in `[cmds.<name>]` caused deserialization failures even
when the CLI supplied those values. The revised implementation builds the
`Figment` from file and environment sources first, then merges the already
parsed CLI struct before extraction. This ensures that required CLI arguments
fulfil missing defaults and eliminates workarounds like
`load_with_reference_fallback`. The legacy `load_subcommand_config` helpers
were removed in v0.5.0.

A helper trait, SubcmdConfigMerge, provides a default load_and_merge method for
subcommand structs. It borrows self to avoid unnecessary cloning and removes
the need for repetitive implementation blocks across subcommands.

Import it with:

```rust
use ortho_config::SubcmdConfigMerge;
```

The sequence below shows how subcommand defaults are gathered and how gathering
errors propagate to the caller.

```mermaid
sequenceDiagram
  autonumber
  actor CLI as CLI
  participant SC as Subcommand Loader
  participant Fig as figment::Figment
  participant Err as OrthoError

  CLI->>SC: load_subcommand_config<T>()
  SC->>Fig: extract::<T>()
  alt Success
    Fig-->>SC: T
    SC-->>CLI: T
  else Gathering error
    Fig-->>SC: figment::Error
    SC->>Err: OrthoError::gathering(figment::Error)
    Err-->>SC: OrthoError::Gathering
    SC-->>CLI: Err(OrthoError::Gathering)
  end
```

### 4.12. Localization architecture

`clap` surfaces every string presented to end users, so localization must be
first-class. The `ortho_l10n` crate introduces a `Localizer` trait that
abstracts string lookup and delegates to a Fluent-powered implementation
layered over built-in defaults; `ortho_config` re-exports those types and owns
the Clap adapters. Consumers can therefore opt into internationalization
without giving up a working baseline, and applications that never load
configuration can use the runtime directly. See
[ADR-0015](adrs/adr-0015-localization-runtime-boundary.md).

- **Trait surface:** The trait exposes a single lookup entry point,
  `fn lookup(&self, id: &str, args: Option<&HashMap<&str, FluentValue<'_>>>)`,
  plus a convenience `message` helper that accepts the same arguments and a
  fallback string. A `NoOpLocalizer` implements the trait for applications that
  decline to ship translations.

- **Fluent-backed implementation:** `FluentLocalizer` wraps a default bundle of
  library strings and an optional consumer bundle. Lookups favour the consumer
  bundle, falling back to the defaults when a message or attribute is missing.
  A formatting error is reported to the installed reporter and the lookup
  continues with the next bundle, so a broken consumer pattern can still be
  covered by embedded copy. Only when every bundle misses or fails to format
  does the lookup return `None`, letting the caller fall back to `clap`'s
  native message.

- **Bundling defaults:** Default message catalogues live under
  `ortho_l10n/locales/<lang>/messages.ftl` and are embedded with
  `include_str!`. A helper constructs the default `FluentBundle` for the
  selected locale, parsing the static resources once at start-up. Additional
  locales reuse the same helper by passing a different language identifier.

- **Consumer integration:** Callers either pass a fully built
  `FluentBundle<Arc<FluentResource>>` through `with_consumer_bundle` or supply
  `&'static str` resources through `with_consumer_resources`, which the builder
  parses and registers in caller-provided order. A prebuilt bundle takes
  precedence over resource strings, even invalid ones. The derive macro's
  builder gains optional setters for locale selection and for registering
  consumer bundles so applications can perform all localization wiring
  alongside existing configuration discovery.

- **Bidirectional isolation:** while `use_isolating` is `true`, `Fluent` wraps
  a substituted variable, or another non-literal expression, in an outer pair
  of U+2068 FIRST STRONG ISOLATE and U+2069 POP DIRECTIONAL ISOLATE marks when
  the pattern also contains literal text, which protects right-to-left
  substitutions inside left-to-right copy. The resolver adds no outer marks in
  three cases: a pattern that is a single placeable, such as
  `name = { $name }`, because there is no surrounding text to protect; a direct
  message reference or term reference; and a string literal. A referenced
  message can still isolate its own placeables, so the outer marks are not a
  guarantee about a reference's rendered content. The marks are invisible, but
  they defeat `grep`, exact string comparison, and snapshot assertions taken
  from diagnostics, and some terminals and log viewers render them as
  replacement glyphs. `FluentLocalizerBuilder::with_use_isolating` stores an
  `Option<bool>`: `None` preserves each bundle's own setting—`Fluent`'s `true`
  default for resource-built bundles and whatever a supplied bundle chose—while
  an explicit value is applied once in `try_build` to both the defaults bundle
  and the consumer bundle, including a prebuilt one, so both then agree.
  Applying the value after construction keeps setter order irrelevant and makes
  fallback lookups and the embedded Clap error copy agree with the consumer
  catalogue. A locale-script default—disabling isolation automatically for
  left-to-right scripts—was rejected: it would make rendering depend on the
  locale tag rather than the text, change output for existing callers who only
  upgrade the crate, and still be wrong for right-to-left values interpolated
  into a left-to-right locale's copy. The setting controls one `Fluent`
  formatting option; it is not general bidirectional sanitization.

- **Macro participation:** Generated code accepts a `&dyn Localizer` and emits
  identifiers for every user-facing string. Developers can override the
  defaults with `#[ortho_config(help_id = "…")]` metadata; otherwise IDs are
  derived from the struct and field names. The generated `load_from_iter`
  bootstrapper instantiates the localizer before building the `clap::Command`
  tree and routes all `about`, `help`, and `long_help` strings through the
  abstraction.

- **Error formatting:** A dedicated helper maps `clap::ErrorKind` variants to
  Fluent identifiers, injects any available context as Fluent arguments, and
  produces a final string through the shared `Localizer`. Applications install
  this formatter via `Command::error_handler` so validation failures are also
  localized. When no translation exists the formatter delegates to the standard
  `clap` display implementation.

This architecture keeps localization opt-in yet comprehensive. Default
catalogues guarantee that every message has a fallback, while consumer bundles
unlock per-application phrasing and additional languages without forking the
library.

The shipped implementation builds a concurrent `FluentBundle` from the embedded
`ortho_l10n/locales/en-US/messages.ftl` catalogue and layers any
consumer-provided resources over it. Formatting errors raised during
`format_pattern` are logged via `tracing::warn!` by default and yield `None`,
allowing the next bundle—or the caller’s fallback string—to supply the final
message. Builders expose `with_error_reporter` so applications and tests can
capture these issues without reconfiguring global loggers.

The implementation introduces a `LocalizationArgs<'a>` alias that wraps a
`HashMap<&'a str, FluentValue<'a>>` so Fluent lookups retain access to named
placeholders without forcing each caller to spell out the map shape. The
`Localizer` trait itself is `Send + Sync`, exposing `lookup` for optional
translations and `message` when callers need a convenient fallback string. A
`NoOpLocalizer` ships alongside the trait so binaries that have not adopted
translations can opt out without additional glue. The `hello_world` example
exercises the trait via a `DemoLocalizer`, threading translations into
`CommandLine::command().with_base("hello_world.cli").localize(&demo)` and
`parse_localized_command` to prove that the Command-Line Interface (CLI) help
text and errors can be patched without rewriting parser wiring.

- **Command-tree localization:** `LocalizeCmd` is a public extension trait on
  `clap::Command`. It walks command metadata, value-bearing argument metadata,
  and immediate child commands recursively while leaving missing translations
  untouched. The walker uses `Command::mut_arg` for per-argument edits because
  clap exposes no `get_arguments_mut`; it pulls each child command out with
  `std::mem::take` because clap setters consume `self` and
  `get_subcommands_mut` is shallow. Argument `value_name` localization is
  guarded so boolean flags keep their original `ArgAction`, since
  `Arg::value_name` would otherwise turn a flag into a value-taking option.
  Collision checks are scoped per parent: two sibling commands or two sibling
  arguments that normalize to the same Fluent id panic as programmer errors.

- **Error formatter:** `localize_clap_error_with_command` maps each `ErrorKind`
  onto a Fluent identifier (`clap-error-<kebab-kind>`), special-casing help on
  missing subcommands to reuse the `clap-error-missing-subcommand` copy. It
  forwards context values such as the invalid argument, offending value, and
  available subcommands using keys like `argument`, `value`, `expected`,
  `actual`, `subcommand`, and `valid_subcommands`. A nonempty `clap`-supplied
  `ValidSubcommand` list wins and is forwarded verbatim, so the translated
  message agrees with the stock one, including any hidden names `clap` chose to
  include. When `clap` omits these details (for example,
  `DisplayHelpOnMissingArgumentOrSubcommand` or a `FromArgMatches` conversion
  error), the command is inspected to populate subcommand names, and that
  fallback lists only direct children whose `Command::is_hide_set` is false:
  stock help never shows a hidden command, so a fallback message must not
  introduce one. An empty visible set omits the placeholder and the formatter
  falls back to the original error. Display requests (`--help`/ `--version`)
  bypass localization. When a lookup fails, the original `clap` message is
  preserved, ensuring the formatter is non-destructive. A companion
  `clap_error_formatter` closure wraps a shared `Arc<dyn Localizer>` so command
  builders can reuse the formatter without cloning localizer internals;
  `localize_clap_error` remains as a convenience when the command is
  unavailable.

### 4.13. Dynamic rule tables

Configuration structures may include map fields such as
`BTreeMap<String, RuleCfg>` to support dynamic tables where the keys are not
known at compile time. The loader deserializes any sub-table beneath the map
key and preserves unknown rule names. This allows applications to accept
arbitrary rule configurations like `[rules.consistent-casing]` without
additional code. Entries may originate from files, environment variables or CLI
flags and follow the usual precedence rules.

### 4.14. Ignore pattern lists

Vector fields such as `ignore_patterns` can be populated from comma-separated
environment variables and CLI flags. Values are merged using the `append` merge
strategy so that patterns from configuration files are extended by environment
variables and finally CLI arguments. Whitespace is trimmed and duplicates are
preserved.

### 4.15. Renaming the configuration path flag

The derive macro exposes the generated `config_path` field, allowing projects
to rename the hidden `--config-path` flag by defining their own field with a
`cli_long` attribute. The associated environment variable remains `CONFIG_PATH`.

### 4.16. Collection merge strategies

Vector fields continue to append values from each layer unless a caller
explicitly opts into replacement. Applying
`#[ortho_config(merge_strategy = "replace")]` ensures that higher-precedence
layers discard previous entries instead of extending them. Map fields default
to keyed merges where later layers only update the entries they define. When a
configuration needs to swap the entire table—such as the hello_world example's
`greeting_templates` map—setting the merge strategy to `"replace"` records the
last observed map as typed data and reapplies it after processing all layers.
This keeps keyed defaults available by default while providing a deterministic
escape hatch for wholesale replacements.

### 4.17. Cargo external-subcommand entry points

Cargo invokes external subcommands through an intentional argument-shape
contract: `cargo <name> [OPTIONS]` resolves `cargo-<name>` on `PATH` and then
executes `cargo-<name> <name> [OPTIONS]`. A clap parser whose top level is only
`cargo-<name> [OPTIONS]` rejects that injected `<name>` token before any
application logic can run.

OrthoConfig should make this pattern easy to adopt for Cargo subcommand
binaries, but it should not move Cargo dispatch semantics into the
`OrthoConfig` trait or the configuration merge pipeline. The entry-point shape
belongs at the command boundary; configuration precedence remains defaults →
files → selected profile (opt-in) → environment → explicit command-line
arguments, with the profile tier present only for structs that opt in via
`#[ortho_config(profiles)]` (see
[ADR-0012](adrs/adr-0012-profile-selection-and-layering.md)).

The near-term API is a small `ortho_config::cargo` helper for callers that
build clap commands by hand. A function such as
`external_subcommand("cargo-orthohelp", "orthohelp", args_command)` produces
the standard wrapper:

```rust
clap::Command::new("cargo")
    .bin_name("cargo")
    .subcommand_required(true)
    .subcommand(
        clap::Command::new("orthohelp")
            .bin_name(clap::builder::Resettable::Reset)
            .display_name("cargo-orthohelp")
        // existing options live here
    )
```

The helper shipped in 8.3.1 as `ortho_config::cargo::external_subcommand`. Help
renders two forms: the top-level usage is `Usage: cargo <COMMAND>`, and the
inner subcommand usage is `Usage: cargo orthohelp [OPTIONS]`. The installed
binary name is carried as the inner command's display name, so `--version`
output names the installed binary; see the ADR-0004 amendment.

The helper must preserve the inner command's existing options rather than
introducing a second source of configuration semantics. Its success criterion
is narrow: a binary should accept both `cargo <name> [OPTIONS]` through Cargo
dispatch and `cargo-<name> <name> [OPTIONS]` when invoked directly with the
same injected token.

Derive-based users need a documented template because `clap` already models the
required shape cleanly:

```rust
#[derive(clap::Parser)]
#[command(name = "cargo", bin_name = "cargo-mytool")]
struct Cli {
    #[command(subcommand)]
    command: CargoSubcommand,
}

#[derive(clap::Subcommand)]
enum CargoSubcommand {
    Mytool(MyToolArgs),
}

#[derive(clap::Args)]
struct MyToolArgs {
    // Existing options.
}
```

The derive sketch keeps the installed binary name in `bin_name`, so help renders
`Usage: cargo-mytool <COMMAND>` and `Usage: cargo-mytool mytool [OPTIONS]`.
This differs from the hand-built helper's Cargo-dispatch spelling
(`Usage: cargo <COMMAND>`), recorded in the ADR-0004 amendment. Both shapes
accept Cargo's injected token; only the parent usage spelling differs. The
[user's guide](users-guide.md#derive-based-template) documents both templates
and their help strings.

The user guide and README explain why Cargo injects the subcommand name and
state that the wrapper is CLI entry-point structure, not configuration loading.
This avoids implying that `OrthoConfig::load` or subcommand merging can erase
the injected argument after clap has already rejected it.

A macro extension may be useful later if several OrthoConfig-powered Cargo
tools repeat the wrapper. Candidate syntax is:

```rust
#[ortho_config(cargo_subcommand = "orthohelp", cargo_bin = "cargo-orthohelp")]
```

That extension should be accepted only if it removes repeated boilerplate
without hiding Cargo's dispatch contract. The macro design must decide whether
to generate a companion wrapper parser, expose a helper function, or emit
metadata consumed by documentation tooling. If the evidence is weak, the
project should keep the helper plus documentation as the supported abstraction.

Regression coverage should exercise both invocation forms. A shared fixture or
test helper should run `cargo-<name> <name> --help`, then run
`cargo <name> --help` with the fixture binary on `PATH`. Future `cargo-*` tools
should reuse that coverage, so a flat direct invocation cannot pass while Cargo
dispatch fails.

### 4.18. Trust-aware policy composition

Ordinary precedence remains defaults → files → environment → explicit CLI
arguments, with later layers resolving preference conflicts. Security and
resource policy needs a separate authority dimension: a later project layer
must not acquire the right to add a trusted interpreter, enable network access,
or raise a resource ceiling merely because it appears later.

[RFC 0003](rfcs/rfc-0003-trust-aware-policy-composition.md) proposes the opt-in
contract. Applications define a validated partial order of authority classes,
classify each participating source deliberately, and supply authoritative
anchors and typed delegation grants. OrthoConfig supplies semantic monotonic
families, runtime composition, active-constraint provenance, and bounded
diagnostics. Scope and origin from
[RFC 0002](rfcs/rfc-0002-config-layer-resolution-policy.md) feed source
identity but never imply authority by themselves.

The runtime composer precedes derive support. Protected fields use their
declared policy family instead of `append`, `replace`, or `keyed`; unprotected
fields retain those strategies unchanged. Applications continue to enforce the
effective policy at network, filesystem, interpreter, process, and provider
boundaries.

### 4.19. Executable documentation-test build ownership

Executable README and user's-guide examples use private integration-test
support. It compiles each exact published source body, creates private
manifests, inputs, run directories, and executable snapshots, and reads
executable paths from Cargo's JSON artefact records. Documentation tests use
Cargo's configured shared package cache and resolved target directory. A
cross-process lock spans the build and snapshot interval so a same-named binary
cannot be overwritten before its private copy is made. The production
`cargo-orthohelp` bridge has a separate lock and helper with ownership limited
to bridge builds.

Build-tool environment preparation has a narrow infrastructure allow-list,
separate from the smaller application environment. It preserves Cargo
configuration, compiler and documentation wrappers, warning enforcement,
configured jobs, and relevant instrumentation without forwarding unlisted
application variables or secrets. It leaves the shared Cargo cache under
Cargo's ownership.

Each documentation scenario has a single monotonic 956-second deadline within
its 960-second nextest per-test allowance. Build, execution, discovery, and
cleanup have respective 956-, 60-, 30-, and 2-second policies; each operation
is capped by the remaining scenario time. Output activity does not extend a
deadline. The documentation-example runner retains at most 1 MiB per stream and
continues draining, and also keeps a separate 64 KiB diagnostic tail, because a
stalled child's last compile-admission or heartbeat line explains the wait that
the leading bytes do not. Owned process-tree cleanup is bounded.

The shared capture and process-tree implementation lives in
`test_helpers/src/process/`, and the documentation runner applies its own 1 MiB
policy to it. The shared runner used by the CLI compile-time contracts keeps
the complete output of each stream, because its callers report compiler
diagnostics in full. The two capture policies are deliberate and neither may be
described as the other. Both are test-only; the production bridge keeps the
separate build ownership and helper described above, and neither is a general
application subprocess API. See
[ADR-014](adrs/adr-0014-documentation-build-ownership.md).

### 4.20. Formal verification tooling boundary

Kani and Verus are contributor tooling, not runtime dependencies. The
repository owns the version pins in `tools/kani/VERSION` and
`tools/verus/VERSION`, the Verus archive digest, the selected harnesses and
proof files, and the CI lane. The pinned `rust-prover-tools` package owns
downloading, archive validation, installation, and Verus process execution; no
package source is vendored, and ordinary `make all`, `make test`, and
`make lint` runs never install or execute a prover.

Verus accepts only the Z3 build its release shipped with, so
`make install-verus` installs the release bundle and `VERUS_Z3_PATH` names the
solver inside it rather than a separately downloaded Z3. Kani harnesses are
bounded by their unwind depth; a Verus proof may reason about a model that is
not refined against runtime code. Both limits are stated wherever the evidence
is reported. An empty production inventory fails with `FORMAL-EMPTY` instead of
reporting a successful run, and the fixture lane asserts both acceptance and
rejection so that a runner that verifies nothing cannot pass. See
[ADR-0017](adrs/adr-0017-consumer-side-prover-tooling.md).

The first registered production proof is `verus/profile_redaction.rs`, which
verifies the profile-field disclosure model: noninterference and projection
integrity over an unbounded parent-before-child encoding of the command tree.
Any topological order satisfies that invariant; production's preorder
linearization is one instance. It reasons about a mirror of the projection
rather than the runtime types, so the differential property tests and the
generator's golden and contract suites remain the evidence that production
implements the model. See [ADR-0026](adrs/adr-0026-profile-field-redaction.md).

## 5. Dependency Strategy

- **`ortho_config_macros`:**
  - `syn`: To parse Rust code and attributes.
  - `quote`: To generate Rust code.
  - `proc-macro2`: For improved procedural macro APIs.
  - `ortho_l10n`: For the shared fallible identifier convention.
- **`ortho_l10n` (Runtime):**
  - `fluent-bundle` and `fluent-syntax`: For catalogue parsing, registration,
    and formatting.
  - `unic-langid`: For locale identifiers.
  - `thiserror`: For the builder error enum.
  - `tracing`: For the default formatting-issue reporter. It installs no
    subscriber.
- **`ortho_config` (Core):**
  - `clap`: For CLI parsing. Choose a version with the `derive` feature.
  - `figment`: As the core layering engine.
  - `ortho_l10n`: For catalogue lookup and message identifiers.
  - `serde`: For serialization/deserialization.
  - `serde_json`: For manipulating configuration when pruning `None` CLI
    values.
  - `toml`, `figment-json5`, `json5`, `serde_saphyr`: As optional feature-gated
    dependencies for different file formats. `toml` should be a default
    feature. The `json5` feature uses `figment-json5` and `json5` to parse
    `.json` and `.json5` files and relies on `serde_json` for validation.
    Loading these formats without enabling `json5` should produce an error, so
    users aren't surprised by silent TOML parsing. When the `yaml` feature is
    active, `serde_saphyr` should be configured with `Options::strict_booleans`
    so YAML 1.1 boolean shorthands (`yes`, `on`, `off`) remain strings and align
    with the YAML 1.2 specification.
  - `thiserror`: For ergonomic error type definitions.

  The core crate re-exports `figment`, `uncased`, `xdg` (on Unix-like and Redox
  targets), and the optional format parsers (`figment_json5`, `json5`,
  `serde_saphyr`, `toml`), so downstream libraries can import them via
  `ortho_config::` without declaring separate dependencies.
- **Verification tooling (development only):** Kani and Verus are pinned in
  `tools/` and installed through the shared `rust-prover-tools` package. They
  are contributor tools, not crate dependencies, and never appear in a
  `Cargo.toml`.

## 6. Historical implementation baseline

The following milestones describe the original bootstrap path for the crate.
They are retained as historical context, not as the current future roadmap.
Current product planning lives in [roadmap.md](roadmap.md) and is anchored by
the agent-native design in
[agent-native-cli-design.md](agent-native-cli-design.md).

1. **V0.1 (Scaffolding):**

   - Set up the workspace with the two crates.
   - Define the `OrthoConfig` trait and `OrthoError` enum.
   - Create a basic derive macro that implements `OrthoConfig` with an empty
     `load` method.

2. **V0.2 (Core Layering):**

   - Implement the `load` method using `figment` to layer hardcoded TOML file
     and environment sources.
   - Implement `snake_case` to `UPPER_SNAKE_CASE` mapping for the `Env`
     provider.
   - Ensure basic deserialization works.

3. **V0.3 (`clap` Integration):**

   - Add `clap` as a dependency.
   - Update the derive macro to generate the hidden `clap`-aware struct.
   - Integrate the parsed CLI arguments as the highest-precedence `figment`
     layer.
   - Replace underscores with hyphens for CLI flag generation.

4. **V0.4 (Attribute Handling):**

   - Flesh out the attribute parsing logic in the macro for `prefix`, `default`,
     `cli_long`, etc.
   - Make the generated code respect these attributes.

5. **V0.5 (Advanced Features & Polish):**

   - Implement the `merge_strategy = "append"` logic for `Vec<T>`.
   - Refine error messages to be maximally helpful.
   - Add extensive documentation and examples.
   - Feature-gate the file format support (`json5`, `yaml`).

## 7. Hello world example

The example crate under `examples/hello_world` demonstrates how to layer global
flags on top of the derive macro while keeping the application logic explicit.

- `HelloWorldCli` derives `OrthoConfig` and exposes the public fields used by
  the binary. The struct defines short flags for the repeated salutation array
  and the recipient switch so the CLI remains terse when composed in scenarios.
- Validation lives alongside the struct. The `DeliveryMode` enumeration
  captures mutually exclusive switches and the helper trims salutation input so
  command execution never needs to re-implement parsing safeguards.
- `GreetingPlan` encapsulates the formatted message. The builder enforces the
  validation contract, canonicalizes punctuation, and records the delivery mode
  for downstream rendering. This keeps the `main` function focused on
  orchestration.
- Unit tests rely on `rstest` fixtures to exercise validation and message
  rendering. Behavioural coverage uses `rstest-bdd` to execute the compiled
  binary with different flag combinations, verifying exit codes and emitted
  text without a bespoke runner.
- Behavioural tests delegate CLI parsing and output assertions to the shared
  harness fixture so each step stays as a single, intention-revealing line.
- Subcommands showcase layering strategies: the `greet` command customizes
  punctuation and optional preambles, while `take-leave` composes switches,
  optional arguments, and shared greeting overrides to describe a farewell
  workflow. Declarative merging applies the `[cmds.<name>]` sections before CLI
  overrides, eliminating the bespoke `apply_greet_overrides` shim whilst still
  honouring clap validation.

## 8. Future Work

- **Agent-native CLI contracts:** Whole-CLI introspection, compact
  agent-context output, strict vocabulary and behavioural linting, and
  `cargo-orthohelp` dogfooding are the next product focus. See
  [agent-native-cli-design.md](agent-native-cli-design.md) and
  [roadmap.md](roadmap.md).
- **Cargo external-subcommand ergonomics:** roadmap item 8.3.1 shipped the
  `ortho_config::cargo::external_subcommand` helper for hand-built clap
  commands. The documented derive template, optional macro investigation, and
  regression fixture for Cargo-dispatched binaries remain future work. This
  work belongs at the CLI entry-point boundary rather than in
  `OrthoConfig::load`; see [roadmap.md](roadmap.md) §8.3.
- **Consumer application alignment:** Weaver and Netsuke requirements should be
  pushed left into OrthoConfig when they describe reusable command contracts,
  not when they describe semantic execution. Renderer metadata has shipped
  (roadmap 7.2.2), as has skill manifest validation (roadmap 6.3.2, whose
  contract is in [agent-native-cli-design.md](agent-native-cli-design.md)
  §3.4.1). JSON mode stream contracts, exit-code taxonomy metadata, capability
  provenance metadata, profile redaction, delivery and feedback parser
  contracts, and configurable execution ledgers remain. The authoritative
  consumer dependency tier for those reusable capabilities is
  [agent-native-cli-design.md](agent-native-cli-design.md) §2.2.
- **Trust-aware policy composition:** OrthoConfig should provide the runtime
  authority graph, monotonic policy families, explicit delegation, provenance,
  and diagnostics proposed in
  [RFC 0003](rfcs/rfc-0003-trust-aware-policy-composition.md). Applications
  retain authority classification and enforcement. See [roadmap.md](roadmap.md)
  phase 14.
- **Async configuration loading:** A version of `load` that uses non-blocking
  IO remains useful, but it is distinct from application-level async job
  metadata such as `--wait`, `jobs get`, or durable job ledgers.
- **Custom Sources:** An API for users to add their own `figment` providers
  (e.g., from a database or a remote service like Vault).
- **Live Reloading:** A mechanism to watch configuration files for changes and
  reload the configuration at runtime.

This design provides the baseline architecture for `OrthoConfig`. Future work
should preserve the single-source metadata model while extending it into
generated documentation, generated agent context, and enforceable CLI policy.

## 9. Decision log

- **Adopt a trait-based declarative merge pipeline (2024-05-27):** The derive
  macro will generate `DeclarativeMerge`, `MergeLayer`, and `MergeComposer`
  scaffolding so applications and examples no longer hand-roll Figment
  providers.[^hello-world-feedback] The approach keeps layering predictable,
  allows behavioural tests to inject bespoke layers, and ensures merge failures
  consistently surface as `OrthoError::Merge`.
- **Generate field-specific declarative merge arms (2024-06-07):** The derive
  now accumulates vector fields in typed append buffers and emits per-field
  merge logic so defaults, nested structures, and enumerations survive layered
  declarative inputs without auxiliary helper structs.
- **Enumerate declarative precedence via fixtures (2024-06-21):** Parameterized
  `rstest` suites exercise `merge_from_layers` across defaults, file,
  environment, and CLI permutations while `trybuild` pass cases guard the
  generated helper signatures. This codifies precedence semantics and catches
  regressions in the derive macro before they reach downstream crates.

- **Adopt `rstest-bdd` (Behaviour-Driven Development) for behavioural coverage
  (2025-11-15):** Workspace and example behavioural suites now use `rstest-bdd`
  fixtures[^rstest-bdd-guide] instead of a custom `cucumber-rs` runner. The
  shared harness spawns binaries under `cargo test`, enforces execution
  timeouts, and binds feature files with compile-time tag filters so
  feature-gated scenarios disappear from unsupported builds.

- **Wire sccache through the action's wrapper, not a workflow name
  (2026-09-17):** Every Rust job selects the GitHub Actions cache backend with
  `SCCACHE_GHA_ENABLED`, and no workflow sets `RUSTC_WRAPPER`. The wrapper
  comes from the shared Rust setup action, which exports the absolute path of
  the sccache it installed and stands aside when a caller has already set the
  variable; a bare `RUSTC_WRAPPER: sccache` would replace that path with a name
  resolved through `PATH`, and an invocation resolving nothing compiles
  uncached without entering the hit-rate denominator, so the failure is
  invisible in the statistic a reader would check. `verify-published-assets` is
  the one job allowed no backend, because it dry-runs `cargo binstall` against
  published archives and builds nothing. `rust-build-release` and
  `mutation-cargo` are exempt from the single-SHA rule so they may diverge
  later; they do not diverge today.
  `tests/workflow_contracts/sccache_wiring_test.py` holds all of this, and each
  caching job reports sccache's own statistics unconditionally, because the
  wiring is otherwise invisible from outside the run.

- **Define downstream agent-context command naming (2026-06-14):**
  Downstream applications expose `context --json` and emit
  `kind: "<tool>.agent_context"`, while `cargo-orthohelp` retains
  `--format agent-context` as its generator format. ADR-0007 records the
  rationale, the compatibility rule: use `schema_version`, not parsed `kind`,
  to detect schema compatibility, and the split between the reusable JSON
  adapter and the application CLI literals.

- **Prefix normalization:** The `prefix` struct attribute now appends a trailing
  underscore when callers omit it (unless the string is empty). This keeps
  attribute usage ergonomic for API consumers—`#[ortho_config(prefix = "APP")]`
  produces environment variables such as `APP_PORT`—whilst preserving existing
  behaviour for code that already includes the delimiter.

- **Route merge deserialization errors to `OrthoError::Merge` (2025-12-09):**
  Deserialization errors during declarative merging now produce
  `OrthoError::Merge` instead of `OrthoError::Gathering`. This semantic
  distinction clarifies that failures at the merge phase (combining and
  deserializing layers) are separate from failures during the gathering phase
  (reading configuration sources). The `from_value_merge` function and
  `OrthoJsonMergeExt` trait provide explicit merge-context error routing,
  ensuring downstream binaries rely on a single shared error surface when
  combining loaders.

- **Treat clap defaults as absent for subcommand merging (2025-12-11):**
  Fields marked with `#[ortho_config(cli_default_as_absent)]` are excluded from
  the CLI layer when `clap::ArgMatches::value_source()` indicates the value
  came from a default rather than explicit user input. This allows
  configuration file and environment variable values to take precedence over
  clap's `default_value_t` while still honouring explicit CLI overrides. The
  derive macro generates a `CliValueExtractor` implementation that inspects
  `value_source()` for each annotated field, and
  `load_and_merge_subcommand_with_matches` uses this trait to extract only
  user-provided CLI values before merging. This eliminates the need for
  workarounds where `[cmds.greet]` sections were ignored because clap defaults
  always populated the CLI layer.

- **Replay clap string defaults through clap parsers (2026-08-24):**
  `cli_default_as_absent` now infers supported `default_value` declarations
  without duplicating them in `#[ortho_config(default = ...)]`. The parse IR
  retains the raw default, leaf type, field shape, and `value_parser` or
  `value_enum` metadata. Generated loader code resolves the value through a
  one-argument clap command before building the defaults layer. This preserves
  clap parser semantics for scalar, `Option<T>`, and `Vec<T>` fields while
  routing conversion failures into `OrthoError::DefaultValueConversion` and the
  existing error accumulator. Nested wrappers and map fields are rejected at
  compile time because their shape cannot be reconstructed faithfully.

- **Introduce post-merge hooks for custom configuration logic (2025-12-18):**
  The `PostMergeHook` trait and `#[ortho_config(post_merge_hook)]` attribute
  provide an opt-in mechanism for custom post-processing after declarative
  merging completes. When a struct has the attribute, the generated
  `merge_from_layers` function builds a `PostMergeContext` containing the
  prefix, loaded file paths, and whether CLI input was present, then invokes
  `PostMergeHook::post_merge(&mut result, &ctx)` before returning. This allows
  advanced cases to adjust the merged struct without manual glue code,
  addressing the boilerplate highlighted in the hello_world example where
  `apply_greet_overrides` had to be called separately.[^hello-world-feedback]
  The hybrid trait-plus-attribute approach was chosen over alternatives:
  - Pure trait-based: Would require manual invocation, defeating the purpose
  - Attribute-only with function pointer: Less type-safe, no IDE support
  - The hybrid approach provides a clear contract via the trait while the
    attribute signals automatic invocation by the derive macro.

- **Merge selected subcommand enums (2025-12-19):** Introduce the
  `SelectedSubcommandMerge` derive alongside
  `load_globals_and_merge_selected_subcommand` so applications can resolve
  merged global configuration and the selected subcommand configuration in a
  single call. This removes repetitive `match` scaffolding that existed solely
  to call `load_and_merge()` for each variant, keeping entry points focused on
  orchestration and business logic. The derive supports `cli_default_as_absent`
  by allowing variants to opt into `ArgMatches`-aware merging via
  `#[ortho_subcommand(with_matches)]`; this explicit marker was chosen over
  implicit detection to keep generated bounds predictable and to avoid
  surprising compile errors when a subcommand type does not implement
  `CliValueExtractor`.
- **Generate recursive subcommand documentation metadata (2026-05-24):**
  Introduce the `OrthoConfigSubcommandDocs` companion trait and derive for
  `clap::Subcommand` enums, as accepted in ADR-0005. `OrthoConfig` now
  recognizes a `#[command(subcommand)]` selector field, skips it as a
  configuration field, and fills `DocMetadata.subcommands` from the enum's
  per-variant metadata in declaration order.
- **Declare non-interactive execution and mutation boundaries (2026-08-14):**
  The `#[ortho_config(behaviour(...))]` struct-level group lets command authors
  declare interaction, mutation, bypass, and dry-run metadata that the derive
  carries into IR 1.2 and the agent-context bridge populates into
  `interaction_mode`, `mutation_effect`, `bypass_flag`, and `dry_run_flag`.
  ADR-0010 records the attribute shape, the no-inference rule, the pinned
  bypass/dry-run flag grammar, the non-interactive/bypass contradiction rule,
  and the IR version-skew contract.
- **Never test `ortho_config` features in derive output (2026-10-25):**
  Derive output compiles in the caller's crate, so a `#[cfg(feature = ...)]`
  attribute in generated code tests the caller's features, not
  `ortho_config`'s. The `cli_default_as_absent` extractor is therefore emitted
  unconditionally, which is sound because `ortho_config` does not build without
  its `serde_json` feature. Generated code that must depend on a feature
  `ortho_config` can genuinely be built without is selected inside
  `ortho_config`, with a compile-fail fixture for the disabled state; the
  developers' guide records the contract and its tests.
- **Declare renderer metadata rather than infer it (2026-10-30):** A command's
  human and machine rendering is now declared through a sibling `renderer(...)`
  attribute and carried through both documentation IR owners into agent
  context, completing roadmap 7.2.2. Inference was rejected on purpose: command
  names, flags, terminal detection, and locale all describe something other
  than what the command actually emits, and a wrong guess here invites an agent
  to pipe human prose into a parser. Support defaults stay per renderer (human
  supported, machine not) so an undeclared command claims exactly what it
  claimed before the field existed, and undeclared policy is reported as
  absence rather than as an affirmative "no". Localization copies the block
  verbatim, because it is presentation policy rather than text. ADR-0016
  records the vocabulary.
- **Import prover tooling without importing proof claims (2026-11-06):** Kani
  and Verus enter the repository as opt-in contributor tooling pinned in
  `tools/` and delegated to `rust-prover-tools`; ordinary gates never install
  or run them. The lane is accepted on Linux x86_64 only, installs the solver
  bundled with the pinned Verus release because Verus rejects a different Z3
  build, and reports `FORMAL-EMPTY` when no production inputs are registered.
  Fixture acceptance and rejection demonstrate the runners, not OrthoConfig
  behaviour. ADR-0017 records the boundary and its limits.
- **Redact protected profile fields from every generated artefact
  (2026-11-16):**
  `#[ortho_config(profile_field = "secret" | "reference_only")]` marks a field
  whose value may not be published. One projection in `ortho_config::docs`
  clears the default, field examples, CLI `possible_values`, and nested enum
  members, and suppresses command-level examples once any field in the tree is
  protected. The derive, the `cargo-orthohelp` pipeline, the generated bridge,
  and the agent-context boundary all apply it, and a selector returning several
  documents applies it to the whole group so the example rule is decided once
  for every sibling; the cache key carries the `profile-redaction-v1` salt so
  an entry produced under another policy is never reused. Public descriptors
  survive, including help identifiers, flag and file spellings, and the label,
  so consumers can still name the setting they must not echo. ADR-0026 records
  the contract, the wire additions, and the residual testing boundary;
  `verus/profile_redaction.rs` is the first registered production proof and
  establishes noninterference and projection integrity over the model.
- **Derive CLI-layer presence per field from clap value sources (2026-11-21):**
  The generated compose body now builds a sparse CLI layer containing only
  fields whose `ArgMatches::value_source` reports an explicit origin. The
  profile-enabled path previously kept whole-object equality as one arm of its
  push condition, so a load that supplied no configuration argument still added
  an empty CLI layer because the sanitized CLI object differed from the
  defaults object. Presence therefore depended on clap's default-filling
  behaviour rather than on user input. Per-field membership also makes the
  `cli_default_as_absent` and boolean-default pruning lists redundant in the
  loader: a parser default is simply absent from the sparse layer, while an
  explicit value equal to the default remains. The declarative path accepts only
  `CommandLine`; the profile path also accepts `EnvVariable`, preserving the
  existing contract that an environment-filled argument keeps outranking the
  profile layer. The sparse CLI layer and the defaults layer are both inputs to
  the configuration deserializer, so both name a field by its deserialization
  key; a serde rename, alias, or serialize-only rename therefore cannot split
  one override across two keys. Because a layer may still spell a renamed field
  under an accepted alias, the generated merge supersedes the accumulated
  spellings before overlaying: the highest layer that supplies the field
  determines the spelling the merged document carries, so an alias-valued file
  overrides a generated default without colliding with it and its spelling is
  preserved for route diagnostics. ADR-0030 records the rule and its
  nested-object limitation.

[^hello-world-feedback]: `docs/feedback-from-hello-world-example.md`.
[^behavioural-testing]: `docs/behavioural-testing-in-rust-with-cucumber.md`.
[^design-rstest]: `docs/rust-testing-with-rstest-fixtures.md`.
[^design-reliable]: `docs/reliable-testing-in-rust-via-dependency-injection.md`.
[^rstest-bdd-guide]: `docs/rstest-bdd-users-guide.md`.
