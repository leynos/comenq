# Architectural decision record (ADR) 0012: Profile selection and layering

## Status

Accepted (2026-08-09): profiles are named `[profile.<name>]` config overlays
selected statelessly via an opt-in `--profile`/`<PREFIX>PROFILE` selector,
merged as first-class per-file layers between files and environment, and
surfaced through additive agent-context and documentation-IR metadata. The text
is verified against the approved execution plan.

Amended by [ADR-0030](adr-0030-derive-cli-layer-presence-from-value-sources.md)
(2026-11-21).

## Date

2026-08-07 (created); 2026-08-09 (accepted).

## Context and problem statement

Downstream command-line interfaces (CLIs) built on OrthoConfig — Weaver and
Netsuke first among them — need named, reusable bundles of configuration,
called profiles, so that agents and humans can switch between prepared setups
(for example `--profile weekly-recap`) without re-supplying every flag. Today
OrthoConfig has no profile mechanism at all: the declarative merge engine knows
four layers (defaults, files, environment, CLI), the derive macro generates no
`--profile` flag, and the agent-context schema hard-codes
`"profiles": { "supported": false }`.

[Agent-native CLI assistance design](../agent-native-cli-design.md) §6.7,
titled "Persistent profiles", names the contract: profile support should be
optional, must use a canonical root flag when present, and should follow the
recommended precedence
`built-in defaults < config files < selected profile < environment < flags`.
The word "persistent" there describes profiles that live in configuration files
and survive across invocations; it does not require persisted *selection*
state. §6.7 further requires that if implementation work decides profiles are
named config overlays, the exact merge order and migration impact are
documented before code is changed. Roadmap item 9.1.1 tasks OrthoConfig with
designing and implementing that optional profile metadata. This record is the
required documentation; the governing execution plan is
[9.1.1 profile metadata](../execplans/9-1-1-profile-metadata.md).

Prior art surveyed before deciding: AWS CLI (named `[profile x]` sections in
shared INI files), kubectl and gcloud (named contexts plus a persisted
"current" selection), dbt (`--profiles-dir` with `--profile` selection), Cargo
(`[profile.<name>]` tables in `Cargo.toml`), Docker buildx, figment (named
profiles with silent fallback on unknown names), config-rs, mise
(per-environment file suffixes), and Spring Boot profiles.

## Decision drivers

- Hold the precedence
  `built-in defaults < config files < selected profile < environment < flags`
  exactly, including the case where a flag value equals the built-in default.
- Keep profile support strictly opt-in: derives that do not opt in must
  compile unchanged, keep their four-layer merge order, gain no new flags, and
  keep emitting `profiles: { "supported": false }` byte-for-byte.
- Keep documentation IR and agent-context changes additive. The agent-context
  wire schema holds at version `"1"`; the documentation IR gains an optional
  field that rides the unreleased `"2.0"` version `main` had already taken for
  its changed identifier values, rather than prompting a bump of its own (see
  "Agent-context exposure and the documentation IR").
- Keep OrthoConfig generic: no application-specific literals (profile names,
  app names, variable names) may enter the library.
- Keep provenance honest so roadmap 9.1.2 redaction diagnostics can trace a
  merged value back to the file and profile that supplied it.
- Fail loudly and structurally on unknown or invalid selections; figment's
  silent fallback on unknown profiles is a documented footgun.
- Settle the public API shape before implementation so no public surface is
  improvised mid-milestone.

## Requirements

### Functional requirements

- A configuration file may define `[profile.<name>]` tables; JSON5 and YAML
  files use the equivalent key path `profile.<name>`.
- Selecting a profile overlays that profile's values on top of the file
  layer, below environment variables and flags.
- Selection happens through a `--profile <name>` flag with a
  `<PREFIX>PROFILE` environment-variable fallback; the flag wins.
- Unknown, invalid, and reserved profile selections produce structured errors.
  Only an unknown selection names the selection source and lists the available
  profiles; an invalid or reserved name is rejected before that diagnostic can
  describe it.
- Agent context reports whether profiles are supported and how they are
  selected.
- After loading, an application can report which profile is selected and why.

### Technical requirements

- `MergeProvenance` gains a `Profile` variant; the enum is already
  `#[non_exhaustive]`, so the addition is non-breaking.
- No existing public item changes signature, with the single pre-approved
  exception recorded under "Migration plan" (the `AgentContext.profiles`
  retype).
- No new runtime dependencies; new dev dependencies are limited to the
  pre-approved test crates recorded in the execution plan.
- The selector must never leak into the merged configuration value.
- Crate dependency directions stay unchanged: `ortho_config_macros` generates
  code against `ortho_config`; `cargo-orthohelp` depends on `ortho_config`.

## Options considered

### Option A: Named overlay tables inside existing files

Profiles are `[profile.<name>]` tables within the resolved configuration file
chain, mirroring Cargo's `[profile.<name>]`. Selection overlays the chosen
table on the file layer. This reuses existing discovery machinery, needs no new
file formats, and keeps all configuration for a tool in the files users already
manage. It is the accepted option.

### Option B: Profile-per-file suffixes

Each profile lives in its own file, for example `app.staging.toml` (the
mise/Spring pattern). Rejected: it enlarges the discovery surface, introduces a
second naming convention beside in-file keys, and gains little, since a profile
typically overrides only a handful of keys.

### Option C: A separate profile store file

A dedicated store file holds all profiles. Rejected for 9.1.1: storage and any
`save`/`delete` helpers are roadmap 9.1.3's question, and adopting a store now
would pre-empt that decision without a consumer needing it.

| Topic                   | Option A | Option B      | Option C   |
| ----------------------- | -------- | ------------- | ---------- |
| New discovery surface   | none     | yes           | yes        |
| New file formats        | none     | naming scheme | store file |
| Cargo precedent         | direct   | partial       | none       |
| Defers cleanly to 9.1.3 | yes      | no            | no         |

*Table 1: Profile storage options.*

Two subsidiary shape decisions were also weighed. For the layer shape,
pre-merging profile values into the file layer's value was rejected because it
destroys provenance and makes the five-tier precedence unprovable, and a single
pre-merged profile layer was rejected because it loses the per-file trail that
9.1.2 needs; first-class per-file profile layers were chosen. For selection
state, a persisted "current profile" (kubectl/gcloud style) was rejected
because it causes the classic wrong-context incident class and requires a
store, which is 9.1.3's question; stateless selection was chosen.

## Decision outcome / proposed direction

Profiles are named config overlays inside existing files (Option A), selected
statelessly, merged as first-class layers, and surfaced through additive
agent-context and documentation-IR metadata. The subsections below record each
binding decision; together they correspond to decisions D1–D8 and D11–D15 in
the execution plan.

### Five-tier merge order with per-file profile layers

The merge order is exactly:

```text
built-in defaults < config files < selected profile < environment < flags
```

The profile layer is a first-class merge layer. `MergeProvenance` gains a
`Profile` unit variant, `MergeLayer` gains a `profile(value, path)`
constructor, and `MergeComposer` gains a `push_profile` method. Profile tables
are extracted from the file chain per contributing file, producing one profile
layer per file that defines the selected profile. Those layers are pushed in
file-chain order (base first) after all file layers and before the environment
layer. Per-file granularity preserves the provenance trail that 9.1.2's
redaction diagnostics will need. The selected profile's name travels in the
selection result types below, not inside `MergeLayer`, so the layer shape is
unchanged apart from the new provenance.

### Selection is stateless

Selection uses a generated `--profile <name>` clap argument with an
`env = "<PREFIX>PROFILE"` fallback, so the flag beats the environment variable
for selection. The selector environment variable defaults to `<PREFIX>PROFILE`,
derived from the existing `prefix` attribute exactly as other environment keys
are (prefix `APP_` gives `APP_PROFILE`). An empty selector value (for example
`APP_PROFILE=""` from a leaked export) is treated as unset, not as an invalid
name. There is no persisted "current profile" state in 9.1.1.

### Unknown profiles are structured hard errors

Selecting a profile for which no `[profile.<name>]` table exists fails with
`OrthoError::UnknownProfile { selected, selection_source, available }`. The
`available` list is sorted and capped at 16 names, with the error display
appending "and N more" beyond the cap. The error records whether the selection
came from the flag or the environment variable, so a leaked `<PREFIX>PROFILE`
is distinguishable from a typo on the command line. When no configuration file
was discovered at all, the error says so explicitly instead of reporting an
empty available list. File parse errors take precedence over unknown-profile
errors so the root cause is never masked.

### Name grammar and reserved names

Profile names are case-sensitive and validated against the grammar
`[A-Za-z0-9_-]+` (non-empty), following Cargo's validation precedent. The name
`default` is reserved: defining `[profile.default]` is an error, and selecting
`default` is equivalent to selecting no profile. The observable contract is
that the selection accessors report no selection and downstream
`context --json` commands report none; this is documented so agents are not
surprised. The key `inherits` is reserved inside profile bodies so that
Cargo-style single-parent inheritance can be added later without colliding with
a downstream field.

### Opt-in attribute and reserved selector projections

Profile support is opt-in via the struct-level derive attribute
`#[ortho_config(profiles)]`. Only structs carrying the attribute gain the
generated `--profile` flag, the selector environment variable, the profile
merge layer, and `profiles.supported = true` in agent context.

Opting in reserves the `profile` root key across all three projections:

- file tables named `profile` are extracted and never merged as ordinary
  values;
- the selector environment variable is stripped from the environment layer;
- the generated `--profile` flag is excluded from the serialized CLI layer.

A downstream field that claims the `profile` key, the `--profile` flag, or the
`<PREFIX>PROFILE` binding on an opted-in struct is a compile-time error.
Non-opted-in derives reading a shared file that contains `[profile.*]` tables
treat the `profile` key like any other unknown key; that existing behaviour is
pinned by a test.

### Subcommand loading ignores profiles

The subcommand loading path (`load_and_merge_subcommand*`) is a separate
figment pipeline that bypasses `MergeComposer`; profiles do not reach it in
9.1.1. To prevent silently dead configuration, a `[profile.<name>]` table
containing a `cmds` key fails validation with
`OrthoError::ProfileForbiddenKey`. The users' guide states the limitation, and
lifting it is recorded as the expected follow-up once 9.1 stabilizes.

### Interaction with `extends`

Profile tables are collected from the file chain after `extends` resolution:
one profile layer per contributing file that defines the selected profile, in
chain order (base first, extending file last), matching the file layers
themselves. A milestone-1 spike confirmed the premise:
`load_config_file_as_chain` returns an ancestor-first chain in which each
file's values remain distinct, and `ConfigDiscovery::compose_layers` maps each
entry to a separate `MergeLayer::file`. Discovery semantics are otherwise
unchanged: the first successful candidate wins, so profiles never merge across
independently discovered files.

### Relationship with RFC 0002

RFC 0002 (file-layer resolution policy, status Implemented) names the seam this
feature consumes: the ordered post-`extends` file values, which RFC 0002 models
as `FileLayerOutcome`. This decision implemented profile extraction against the
then-current discovery output rather than sequencing behind an unaccepted RFC,
and recorded a design obligation: `FileLayerOutcome` must expose the ordered
file values profile extraction needs, and the extraction helper is written
against the ordered layer vector so the two can be joined without a change to
extraction's own semantics.

That precondition is now satisfied. `FileLayerOutcome` carries the ordered
`MergeLayer` chain and exposes it through `into_layers_and_errors`, and its
`layers_are_empty` probe documents profile extraction as the reason the
emptiness of the chain must be observable before the outcome is consumed.
Together those are exactly what `extract_profile_layers` needs: the layer
vector itself, and the distinction between a chain that was searched and found
wanting and one that never loaded.

The re-seat question resolves differently on the two generated discovery paths,
and the obligation is met on the path it spoke to. A policy-configured struct
already resolves through `ConfigFilePolicy::resolve_layers`, and its
`FileLayerOutcome` feeds extraction exactly as the obligation anticipated: the
generated code reads `layers_are_empty` and the classified error buckets to
compute its discovery-failure flag, then takes the chain from
`into_layers_and_errors`. A struct without policy attributes still resolves
through `ConfigDiscovery::compose_layers`, yielding `DiscoveryLayersOutcome`,
and that is deliberate rather than pending: routing the ordinary candidate walk
through the policy engine would substitute explicit-selector and
automatic-scope resolution for it, a change of resolution semantics rather than
the mechanical re-seat the obligation anticipated. Both paths emit the same
ordered layer vector, so `extract_profile_layers` serves both unchanged. The
obligation is therefore discharged in the generated loader, and no follow-up
re-seat is required.

### Post-load selection surfacing

Opted-in structs gain generated associated functions
`load_with_profile_from_iter(iter) -> OrthoResult<ProfileLoadOutcome<Self>>`
and a `load_with_profile()` convenience, together with the injected pair
`load_with_profile_from_iter_with_sources` and `load_with_profile_with_sources`
and the `compose_layers_with_selection_from_iter_with_sources` primitive they
build on. The injected members keep discovery's lookup-only `SharedEnvSource`
separate from the merge layer's scanning `SharedScanEnvSource`, so a
profile-aware load can be driven hermetically without a process environment
that discovery can enumerate. `ProfileLoadOutcome<T>` has private fields with
accessors `config()`, `into_config()`, and `selection() -> &[SelectedProfile]`
(empty or singleton today; a slice so multiple simultaneous profiles can arrive
additively later). `SelectedProfile { name, source }` and
`#[non_exhaustive] ProfileSource { Flag, Environment }` are plain runtime types
without serde implementations: downstream `context --json` commands own their
JSON mapping per ADR-0003's ownership split, and the users' guide shows the
recommended snake_case rendering. The existing `load`/`load_from_iter`
signatures are untouched.

### Agent-context exposure and the documentation IR

`AgentContext.profiles` is retyped from `SupportDeclaration` to a new
`ProfilesDeclaration`. This is a deliberate, pre-approved breaking change to
the Rust API of a pre-1.0 crate (see "Migration plan"). It is not a wire-schema
break: the unsupported case serializes byte-identically to today's
`{ "supported": false }`, because the new optional fields are omitted when
absent. `ProfilesDeclaration` provides constructors
(`ProfilesDeclaration::unsupported()` and
`ProfilesDeclaration::supported(selection)`) so downstream construction
survives future field additions. The new fields are:

- `selection: Option<ProfileSelectionContract>` — the flag name following the
  `AgentInput::long` convention (no leading `--`) and the environment variable
  name;
- `list_command: Option<Vec<String>>` — a command path matching
  `AgentCommand::path` token-for-token, populated by roadmap 9.1.3 when listing
  helpers exist; carried now so the contract shape is settled.

Selected-profile semantics (which profile is active now and why) are a runtime
concern exposed through `ProfileLoadOutcome`; the static generated context
documents the mechanism, not the moment, following ADR-0007's static/runtime
split.

The bridge learns about profile support through the documentation IR:
`DocMetadata` gains an additive, defaulted field
`profiles: Option<DocProfilesMeta>` where `DocProfilesMeta { flag, env_var }`
mirrors `ProfileSelectionContract`. The derive emits it for opted-in structs and
`bridge_ir_to_agent_context` maps it into `ProfilesDeclaration`.

The field is additive with `#[serde(default)]`, so at the time this decision
was drafted a minor bump was enough and the branch carried the version `"1.2"` →
`"1.3"`. `main` meanwhile took the constant further, to `"2.0"`, for a reason
of its own: roadmap 11.1.3 changed the generated identifier *values* from dotted
(`{app}.fields.{field}.help`) to hyphenated
(`{mounted-path}-args-{field}-help`), so `"2.0"` records a meaning change for
any consumer keyed on the old shapes. That bump subsumes this branch's, and
both remain **unreleased** — `v0.9.1` still carries `"1.1"` — so `"2.0"` is not
a version that ever labelled a `behaviour`-only IR. The `profiles` field
therefore ships inside `"2.0"` rather than moving it. The distinction matters
because `cargo-orthohelp`'s cache key hashes `ir_version` (`src/cache.rs`): a
version assigned for the identifier change must not be re-attributed to an
additive field, and any *future* identifier change needs its own bump, not this
one's.

### Flag-equals-default resolution

The generated loader pushes the CLI layer only when the parsed CLI differs from
defaults (`differs_from_defaults`). Left unaddressed, an explicit flag set to
the built-in default value would be dropped and the profile would win,
violating the five-tier order. For opted-in structs, `push_cli` is therefore
gated on clap's value-source information: an argument counts as provided when
clap reports a command-line or environment origin, not by comparing values.
Legacy derives keep the existing heuristic untouched.

## Goals and non-goals

- Goals:
  - Provide the five-tier merge order with a first-class profile layer.
  - Keep profile support strictly opt-in with a compile-time collision guard.
  - Expose profile support and selection metadata in agent context and the
    documentation IR additively.
  - Provide structured, source-attributed errors for unknown, invalid, and
    reserved selections.
  - Provide a post-load selection surface for downstream `context --json`.
- Non-goals (recorded to prevent drift):
  - Profile inheritance (`inherits =` semantics; the key is reserved only).
  - Multiple simultaneous profiles (the accessor shape allows it later).
  - Secret redaction (roadmap 9.1.2).
  - Any profile store helper (roadmap 9.1.3).
  - Profile-aware subcommand loading (the boundary above defines today's
    behaviour; lifting it is future work).

## Migration plan

Implementation proceeds in six milestones under the execution plan:
documentation first (this record), then the composer layer, extraction and
errors, derive opt-in, agent-context exposure, and finally user-facing
documentation. Two migration concerns deserve explicit notes.

### Rust-level break: `AgentContext.profiles` retype

Retyping `AgentContext.profiles` from `SupportDeclaration` to
`ProfilesDeclaration` breaks any consumer that constructs or matches
`AgentContext` by struct literal. This is accepted as a deliberate pre-1.0
breaking change carried on the next 0.x minor release, recorded in the
changelog and migration notes, with constructors provided so future field
additions do not repeat the break. The wire contract is unaffected; a
byte-identity test proves the unsupported serialization is unchanged.

Profiles are a soft ship-time dependency per
[agent-native-cli-design.md](../agent-native-cli-design.md) §2.2: Weaver and
Netsuke may carry temporary `--profile` parsing adapters until 9.1 ships, and
must replace them within their next release once it does; on shape conflict,
the OrthoConfig shape wins. Those adapters should parse only, mirroring the
§2.2 adaptation rule, so the published contract slots in without rework.

### Rollback story

Removing `#[ortho_config(profiles)]` from a struct restores pre-profile
behaviour: the four-layer merge order returns, the `--profile` flag and the
`<PREFIX>PROFILE` binding disappear, and agent context flips back to
`{ "supported": false }`. The cost is that users who scripted against
`--profile` lose the flag; `[profile.*]` tables left in files become inert
unknown keys. Downstream rollback notes should say both things.

## Known risks and limitations

- Profiles apply to the root configuration load only; the subcommand path
  ignores them, and `cmds` inside a profile table is rejected rather than
  silently ignored.
- The `AgentContext.profiles` retype is a Rust-level break for struct-literal
  consumers, mitigated by constructors and the pre-1.0 window.
- One schema field touches many fixture families (wire contract, contract
  support helpers, round-trip strategy, insta snapshots, `cargo-orthohelp`
  goldens, and the `hello_world` example surfaces); the execution plan lands
  them atomically.
- RFC 0002 has landed without retyping the seam: `FileLayerOutcome` carries the
  ordered `MergeLayer` chain, so the extraction helper needs no change on
  either discovery path. A later change to that shape would still require a
  re-seat; the vector-based helper bounds that work.
- The two selector reads reject a non-Unicode value through different channels,
  and the difference is deliberate rather than an inconsistency to repair. On
  the process path the generated `--profile` flag's `env = ...` binding lets
  clap resolve the variable, so clap rejects a value it cannot transcode as
  `ErrorKind::InvalidUtf8` and the load fails on that recorded parse error; the
  direct `std::env::var` read still runs, but a non-Unicode value makes it
  return `Err`, indistinguishable from an unset variable. That is safe because
  clap has already recorded the fault. On the injected path there is no parse
  step, so the loader converts the `OsString` itself and records
  `OrthoError::Validation`. Both fail; only the diagnostic differs.

## Consequences

- Downstream CLIs gain a canonical, opt-in profile mechanism with a
  provable five-tier precedence and honest provenance.
- Agent context gains truthful profile metadata: `profiles.supported = true`
  plus selection contract fields for opted-in CLIs, unchanged bytes for
  everyone else.
- Roadmap 9.1.2 (redaction metadata) and 9.1.3 (profile store helpers) build
  on settled type shapes without further breaking changes.

## References

- [Agent-native CLI assistance design](../agent-native-cli-design.md) §2.2,
  §6.7, §8.1, and §8.2.
- [Roadmap](../roadmap.md) §9.1.
- [ExecPlan: 9.1.1 profile metadata](../execplans/9-1-1-profile-metadata.md).
- [RFC 0002: Customizable configuration layering policy](../rfcs/rfc-0002-config-layer-resolution-policy.md).
- [ADR-0003: Define schema ownership for agent-native contracts](adr-0003-define-schema-ownership-for-agent-native-contracts.md).
- [ADR-0007: Downstream context command naming](adr-0007-downstream-context-command-naming.md).
- [Design Document: The `OrthoConfig` Crate](../design.md) §4.3 and §4.10.
- [Cargo book: profiles](https://doc.rust-lang.org/cargo/reference/profiles.html).
- [AWS CLI: named profiles](https://docs.aws.amazon.com/cli/latest/userguide/cli-configure-files.html).

## Amendments

### 2026-11-21 — CLI layer presence is per field

The "Flag-equals-default resolution" subsection described the legacy derive as
keeping the whole-object comparison. That is no longer true. Both compose paths
now build a sparse CLI layer from clap's per-field value sources, and the
profile path no longer keeps the equality arm. The policy that a profile cannot
outrank an environment-filled argument is retained by admitting `EnvVariable`
in the profile sparse layer. ADR-0030 records the replacement decision.
