# Architectural decision record (ADR) 0030: Derive CLI layer presence from clap value sources

## Status

Accepted.

Date: 2026-11-21.

This record amends the "Flag-equals-default resolution" subsection of
[ADR-0012](adr-0012-profile-selection-and-layering.md), which described the
legacy derive as keeping a whole-object comparison.

## Context and problem statement

The generated declarative loader used to decide whether the CLI layer existed
by comparing the whole sanitized CLI object with the sanitized defaults object.
Equality does not mean the user omitted every argument: an explicit value that
happens to equal its configured default produces an object equal to the
defaults. The comparison could therefore discard the entire CLI layer and let a
lower-precedence file or environment value win over an explicit argument.

The profile-enabled path kept that comparison as one arm of its push condition
alongside a per-field value-source check. That arm made a load with no
configuration argument add an empty CLI layer whenever the defaults object was
non-empty, because the empty sanitized CLI object differs from the defaults.
Layer presence therefore depended on clap's default-filling behaviour rather
than on user input, even though the merged values happened to be unaffected.

The derive already computes `CliFieldInfo` for every option field: the clap
argument ID answers `ArgMatches::value_source`, and the serialized key names
the JSON member that holds the parsed value. Clap reports `CommandLine`,
`EnvVariable`, or `DefaultValue` independently of the parsed value.

## Decision drivers

- An explicit argument equal to its configured default must outrank every
  lower-precedence layer.
- A parser default or an omitted argument must not outrank those layers.
- One rule must cover every generated field, including boolean and collection
  fields, without a per-attribute pruning list that can drift from the CLI
  surface.
- A load that supplies no configuration argument should add no CLI layer.
- The profile path must keep an environment-filled argument above the profile
  layer.

## Requirements

### Functional requirements

- Explicit scalar, boolean, optional, and collection values equal to their
  configured defaults remain in the CLI layer.
- Omitted arguments do not enter the CLI layer, whether or not clap filled a
  default for them.
- The declarative path admits only command-line values.
- The profile-enabled path admits command-line and environment values.

### Technical requirements

- The generated layer is a sparse `serde_json::Map` keyed by each field's
  deserialization key, the same key the defaults layer emits.
- Membership is decided per field through `ArgMatches::value_source`, never by
  comparing whole objects.
- An accepted alias spelling supplied by any layer overlays the same field as
  the canonical key instead of colliding with it.
- Generated selectors such as `profile` and `config_path` never enter the
  layer.
- Generated code remains warning-free under `-D warnings`, including for a
  configuration struct with no option fields.

## Options considered

### Option A: Keep the profile push gate and prune around it

Retain the whole-object arm only for the profile path and keep the existing
pruning lists. Rejected: the equality arm still adds an empty layer for absent
input, and the pruning lists duplicate a rule that the value-source lookup can
apply uniformly.

### Option B: Sparse per-field extraction through shared tokens

Build one shared sparse-layer emitter. Both compose paths pass the clap sources
they accept; the emitter copies only matching fields and pushes only when at
least one field matches. Accepted.

## Decision outcome / proposed direction

`ortho_config_macros/src/derive/load_impl/cli.rs` owns one sparse-layer emitter.
`build_cli_layer_tokens` takes an `ExplicitSource` policy; the declarative
call site passes `CommandLine`, and the profile-enabled call site passes
`CommandLineOrEnvironment`. The emitter computes `has_explicit_cli_value` from
the same per-field source checks and pushes an object containing only the
matching fields.

`CliFieldInfo` carries the three spellings a field can have: the Rust member
name that the synthetic CLI struct serializes, the clap argument ID that the
source check uses, and the configuration's deserialization key. The emitter
reads the parsed value by the member name and stores it under the
deserialization key. The defaults struct emits that same key, so both layers
name one member under `#[serde(rename)]`, an alias, or a serialize-only rename.
The serialized key remains only for `CliValueExtractor`, which serializes the
configuration struct.

The `cli_default_as_absent` field-name list and the boolean-default pruning
list are removed from `DefaultStructInit` and the loader: a `DefaultValue`
source is simply absent from the sparse layer, while an explicit value equal to
the default is present.

Parse bindings are derived from their consumers. The parsed struct is retained
for the generated `config_path` selector or the CLI layer, and `ArgMatches`
only for the CLI layer. A struct with neither emits a validation-only parse and
no layer; no artificial read is generated to silence an unused variable.

Keying both generated layers by the deserialization key exposes a collision the
merge engine must resolve. Serde accepts a field under its canonical key or any
`#[serde(alias = "...")]`, but the merge overlays JSON objects by key, so a
file that spells a renamed field under its alias and a defaults or CLI layer
that spells it canonically would leave both keys in the merged object and Serde
would reject the result as a duplicate field. The generated
`DeclarativeMerge::merge_layer` therefore supersedes the accumulated spellings
before overlaying: when the incoming layer supplies a spelling other than the
one the accumulator holds, every other accepted spelling already accumulated is
removed, so the highest layer determines the spelling the merged document
carries. A layer that reuses the accumulated spelling removes nothing, so its
value overlays a lower layer's and, for an object, the two merge recursively.
The user's spelling is never rewritten, so route diagnostics still quote what
the configuration really says. Supersession runs before collection strategies,
and the strategies themselves read and write each collection field's
deserialization key rather than its Rust member name, so a renamed collection
still appends or replaces under its configured key.

Two genuinely ambiguous inputs remain rejected by Serde's duplicate-field
detection for ordinary fields: a layer that supplies the canonical key beside
an alias, and a layer that supplies more than one alias. Append vectors and
replacement maps are the exception. Their extraction consumes every accepted
spelling and keeps the canonical value, because a collection has a defined
merge rule for a value that arrives more than once and one key cannot carry
both forms. An accepted alias may contain characters no identifier allows, such
as the `Host=Name` table header; supersession treats every accepted string
alias the same way, and the missing-value report still quotes whichever
spelling the merged document carries.

## Goals and non-goals

- Goals:
  - Make CLI-layer membership depend only on clap value sources.
  - Cover every generated field with one rule.
  - Keep both compose paths consistent while preserving their accepted source
    policies.
- Non-goals:
  - Changing the subcommand `CliValueExtractor` path, which already consults
    `value_source` and has its own `cli_default_as_absent` contract.
  - Changing the five-tier precedence order.

## Migration plan

1. Thread `CliFieldInfo` through the loader arguments.
2. Replace both CLI-layer builders with the shared sparse emitter and a
   per-path `ExplicitSource` policy.
3. Remove the redundant pruning plumbing, and align the defaults struct with
   the configuration deserialization key.
4. Add regression coverage for explicit and absent scalar, boolean, optional,
   and collection values on both compose paths, plus renamed and relabelled
   fields. The renamed-field cases cover a file layer spelling the field under
   its canonical key and under an accepted alias beside the generated default.
   A property test over every combination of typed and omitted fields states
   the membership rule itself: the CLI layer exists exactly when some argument
   was typed, and each typed field keeps the default it restates while each
   omitted field takes the disagreeing environment value.

Step 2 also satisfies the `bumpy_road_function` policy added to the developers'
guide: the parse shapes are split into named helpers with one decision each,
and the source policy is a single parameterized builder rather than two
near-identical functions. The finding is refactored, not suppressed.

## Known risks and limitations

- A future clap value source would need an explicit decision about whether it
  counts as explicit input; the shared emitter makes that a one-place change.
- Alias supersession is generated for the root struct's own fields. A child
  reached through `#[ortho_config(nested)]` or `#[serde(flatten)]` keeps its
  own key model, so a lower layer's accepted alias and a higher layer's
  canonical spelling for the same nested field can still reach Serde as a
  duplicate. A child's spellings are not canonicalized, so this state can still
  arise for a nested field; covering it would require traversing the merged
  value with the child's schema and is left as future work.
- An incoming alias removes a lower layer's differently spelled object rather
  than merging the two, because one key cannot carry both bodies. A layer that
  reuses the accumulated spelling does merge recursively.
- Supersession acts only on an unambiguous incoming spelling. An ordinary
  field that receives more than one accepted spelling in one layer is still
  rejected rather than silently choosing a winner. Append vectors and
  replacement maps are the exception: their extraction consumes every accepted
  spelling and keeps the canonical value, falling back to the first declared
  alias when the canonical key is absent.
- A serialize-only rename is honoured by using the deserialization key for both
  merge layers; `CliValueExtractor` keeps the serialized key because it
  serializes the configuration struct.
- No generated configuration-field argument binds a clap `env` today, so the
  profile path's `EnvVariable` arm is latent. It is retained so a future
  binding cannot silently fall below the profile layer.
- Collection merge strategies key on JSON presence, so omitting an absent
  collection is what preserves append and replace semantics. The sparse layer
  satisfies that by construction.

## Architectural rationale

The CLI layer is a projection of parsed input, not a general snapshot of the
parser. Projecting only fields with an explicit origin keeps the merge engine's
presence-based collection rules and makes the precedence guarantee independent
of whether a parsed value happens to coincide with a configured default.

## Amendments

None.
