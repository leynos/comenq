# Migrate `comenqd` configuration to `ortho_config` v0.12.0

This ExecPlan (execution plan) is a living document. The sections `Constraints`,
`Tolerances`, `Risks`, `Progress`, `Surprises & discoveries`, `Decision log`,
`Outcomes & retrospective`, `Conformance basis`, and `Verification plan` must
be kept up to date as work proceeds.

Status: IN PROGRESS

Branch: `issue-304-migrate-from-ortho-config-v0-10-0-to-v0-12-0`

Roadmap item: none. This work tracks issue #304.

## Purpose / big picture

The daemon crate `comenqd` loads its runtime configuration through the published
`ortho_config` crate, pinned at `0.10.0` in the workspace manifest. The
published `0.12.0` release is available, and this change moves the workspace
onto it while preserving the operator-visible configuration, CLI, token,
diagnostic and exit-status contracts: the same `/etc/comenqd/config.toml` path
(or `--config`), the same `COMENQD_*` environment overlay, the same
command-line overrides, the same token-rotation rules, the same diagnostics on
standard error, and the same non-zero exit status for an unusable
configuration. One upstream behaviour change is accepted: v0.12.0 bounds a
single `extends` chain at 64 files, so a longer chain that loaded under 0.10.0
now fails and affected configurations must shorten it.

The repository does not use the `OrthoConfig` derive. It hand-builds Figment
layers: `crates/comenqd/src/config.rs` calls `ortho_config::load_config_file`,
layers an environment-derived default for `socket_path`, merges the file and a
hand-built `COMENQD_*` layer, extracts the `Config` struct, and finally applies
explicit command-line values. That shape means most of the v0.11.0 and v0.12.0
migration-guide sections have no caller here. The work is therefore a
dependency repoint, a lockfile refresh, a byte-for-byte import of the release
documentation, an applicability record, and regression tests that pin the
behaviours the new release still reaches through this loader.

After the change an operator can observe the same behaviour as before, and a
developer can run the repository gates and see them pass against the locked
0.12.0 graph:

```console
make fmt && make check-fmt && make lint && make typecheck && make test
```

## Constraints

Hard invariants that must hold throughout implementation.

- **Configuration precedence must not change.** Built-in Serde defaults < the
  configuration file < `COMENQD_*` environment variables < explicit
  command-line flags. The environment layer keeps its explicit field list and
  Figment value parsing; it is not `CsvEnv` and must not become `CsvEnv`.
- **The configuration file stays mandatory.** An absent `--config` path (or
  `/etc/comenqd/config.toml`) is an error; the loader never falls back to
  defaults.
- **The bounded `extends` chain is the one accepted behaviour change.** A
  single chain may name at most `ortho_config::MAX_EXTENDS_DEPTH` (64) files,
  counting the loaded file. A longer chain fails with
  `OrthoError::ExtendsDepthExceeded`; an affected configuration must shorten
  it. This exception is recorded rather than hidden, and the boundary tests pin
  both sides.
- **Token resolution stays byte-identical in behaviour.** Selection order is
  CLI `--github-token` > CLI `--github-token-file` > `github_token_files` pool
  > `github_token_file` > inline `github_token`; bounds, `${VAR}` expansion,
  duplicate rejection, and diagnostics are unchanged.
- **The public shape of `comenqd::config::Config` must not change.**
  `tests/public_api.rs` constructs it as a struct literal and is
  compiler-checked.
- **Exit-status and stream contracts must not change.** `--help` and
  `--version` exit 0 through Clap; configuration failures exit non-zero with a
  `color_eyre` report on standard error and nothing on standard output.
- **Imported upstream documents stay byte-for-byte identical.** Files beneath
  `docs/ortho-config/` are copies; local notes belong in this plan and in
  `docs/third-party-docs-provenance.md`. Historical migration guides are
  retained.
- **No new direct dependencies.** The only manifest version change is
  `ortho_config = "0.12.0"`; `serde_yaml` remains for workflow parsing.
- **No suppressions.** No new `#[allow]`, no warning suppression, no
  `--ignore-rust-version`, and no claim that an unavailable check passed.
- **Compile admission is never bypassed.** `RUSTC_WRAPPER` and `RUSTDOC` stay
  set; `rustc` is never invoked directly to skip the queue; the `build-limits`
  supervisor and sccache service are never signalled.
- **Gates run sequentially for this worktree.** Sub-agents do not run full
  repository gates; `scrutineer` is the exclusive gate-runner when delegated.
  Formatting, format checking, lint, typecheck, and tests are not overlapped.
- **Work is confined to this worktree.** No `cd` to the original repository
  root, and never a bare `git stash` / `git stash pop`.
- **No merge by the agent until the PR reaches equilibrium**; merge and release
  otherwise remain the maintainer's decision, except that this task explicitly
  authorizes the babysitting merge once all checks are green and the review has
  converged.

## Tolerances (exception triggers)

Thresholds that trigger escalation when breached. Counts exclude this ExecPlan
file and the byte-for-byte vendored upstream documents. The comparison base is
`origin/main` at `598af006375e1c7a16c061e66c89c185d63e21cf`.

- Files: more than 20 non-ExecPlan files changed, excluding the five vendored
  upstream copies whose presence is required by the issue.
- Code: more than 150 net lines of production source and tests. Production
  source is expected to be unchanged; the budget is for regression tests.
- Configuration: more than 100 net lines of manifests, excluding the generated
  `Cargo.lock`, whose diff must be explained against the baseline graph rather
  than budgeted.
- Documentation: more than 400 net authored lines (provenance and local notes).
  Byte-for-byte vendored copies are excluded from the line budget and counted
  by file: at most five imported bodies plus two new ADR link targets.
- Interface: any public API change beyond the dependency-driven signatures in
  `Constraints`.
- Dependencies: any new direct crate requirement, or any version change other
  than the authorized `ortho_config` repoint and the lockfile resolution it
  forces.
- Architecture: adopting `#[derive(OrthoConfig)]`, discovery, profiles,
  localization, or `CsvEnv`, none of which the current policy expresses.
- Iterations: a gate still failing after three fix-and-rerun attempts.
- Ambiguity: two materially different readings of a migration-guide section.

## Risks

- Risk: the 0.12.0 transitive graph raises a shared dependency above a version
  another workspace crate pins, producing duplicate types or a build failure.
  Severity: medium. Likelihood: medium. Mitigation: `cargo tree -i figment`
  must show exactly one `figment` node shared with `ortho_config`; every changed
  `Cargo.lock` package is attributed to the repoint.
- Risk: the local host runs `comenqd.service` on `127.0.0.1:9000`, which the
  metrics integration test binds. Severity: low. Likelihood: high. Mitigation:
  exclude only `exporter_serves_listener_request_metrics` from local nextest
  runs, record the exclusion and its reason, and treat the CI `build-test` job
  as the authoritative full-suite signal; never stop the user's service.
- Risk: the new `extends` depth bound changes how a deeply chained
  configuration loads, and no existing fixture exercises it. Severity: low.
  Likelihood: low. Mitigation: add boundary tests at
  `ortho_config::MAX_EXTENDS_DEPTH` and one past it, asserting the documented
  error variant.
- Risk: a migration-guide section that appears irrelevant still changes an API
  this repository compiles against. Severity: medium. Likelihood: low.
  Mitigation: compile with `--all-targets --all-features` and record each
  section's applicability with evidence.
- Risk: the upstream documents are large and their links can dangle if the
  mirrored layout is not preserved. Severity: low. Likelihood: medium.
  Mitigation: keep the upstream relative paths beneath `docs/ortho-config/` and
  import the two new ADR link targets.
- Risk: CodeRabbit rate limits delay review. Severity: low. Likelihood: high.
  Mitigation: run deterministic gates first, then sleep a random 45–90 minutes
  with `vsleep "${M}m"` and retry.

## Progress

- [x] (2026-12-02T00:20Z) Confirmed branch `session/9b29605d` was clean and
      renamed it; pushed it and set it to track
      `origin/issue-304-migrate-from-ortho-config-v0-10-0-to-v0-12-0`.
- [x] (2026-12-02T00:22Z) Renamed the Lody session and posted the session link
      to issue #304.
- [x] (2026-12-02T00:25Z) Resolved tag `v0.12.0`: annotated object
      `33317381aeab22b4639aa1733658b1c23e2baa2a`, peeled commit
      `00d273c3bf3fa0b8009195c67be354df907c4a41`; both match issue #304.
- [x] (2026-12-02T00:30Z) Fetched and hashed the three release documents; all
      three SHA-256 values match the issue exactly.
- [x] (2026-12-02T00:35Z) Recorded the baseline compiler identity and started
      the baseline suite.
- [x] (2026-12-02T00:50Z) Baseline suite complete at
      `598af006375e1c7a16c061e66c89c185d63e21cf`: nextest **592/592 passed, 0
      failed, 1 skipped** (the excluded port-9000 metrics test), exit 0;
      cucumber **11 features / 55 scenarios / 211 steps**, all passed, exit 0.
      No baseline failures. Logs:
      `/tmp/baseline-nextest-<branch>.out` and
      `/tmp/baseline-cucumber-<branch>.out`.
- [x] `EP-M1` Import release documentation and provenance (`985b718`).
      `make fmt`, `make check-fmt`, `make markdownlint` (including spelling) and
      `make nixie` pass; all five imported hashes survive formatting unchanged.
- [x] (2026-12-02T01:05Z) `EP-M2` dependency repoint: `Cargo.toml` now requires
      `ortho_config = "0.12.0"`. A targeted
      `cargo update -p ortho_config --precise 0.12.0` changed exactly the
      three `ortho_*` packages and left 116 dependencies unchanged. The lock
      records the crates.io checksums `9bcc5c13…` (runtime), `b5e0862a…`
      (macros) and `70302293…` (l10n); `cargo tree -i figment` shows one
      `figment 0.10.19` shared with `ortho_config`.
- [x] (2026-12-02T01:20Z) `EP-M3` applicability and regression tests
      (`4e6af75`). The v0.11.0 and v0.12.0 sections are recorded above with
      evidence. `crates/comenqd/src/config/tests/extends.rs` adds three tests:
      ancestor-before-child merging, the accepted
      `MAX_EXTENDS_DEPTH` boundary, and the overrun diagnostic. Focused run:
      **3/3 passed** (`/tmp/focused-extends-<branch>.out`). Non-vacuity: a
      seeded fault replacing `load_config_file(path)?` with
      `.ok().flatten()` made the overrun test fail with
      `expected ExtendsDepthExceeded, got Configuration file error … not
      found`; the fault was reverted and `config.rs` verified byte-identical,
      then the focused run returned 3/3 again.
- [x] (2026-12-02T02:30Z) `EP-M4` deterministic gates green at `812c431`.
      `scrutineer` ran all ten gates sequentially with the tree verified clean
      before, between and after: `fmt`, `check-fmt` (47 files unchanged),
      `lint` (zero clippy warnings, Whitaker clean), `typecheck`, nextest
      **595/595 passed, 1 profile skip** in 23 binaries, cucumber **11
      features / 55 scenarios / 211 steps**, `markdownlint` (46 files, 0
      issues), `spelling` (`typos.toml` current), `nixie`, and workflow
      contracts (198 passed). The only local exclusion is the port-9000
      metrics test. Logs are the branch-qualified files under `/tmp`.
- [x] (2026-12-02T02:30Z) Pushed over SSH, confirmed the remote head equals
      `812c43118674af65b9bbd4e6e7a79b06c4fa4955`, and opened draft PR **#305**
      <https://github.com/leynos/comenq/pull/305> with `Closes #304` and the
      session reference. Linked the PR to this Lody session.
- [x] (2026-12-02T02:31Z) First `coderabbit review --agent --base origin/main`
      attempt returned `rate_limit` (`waitTime` 2m7s). Per the task
      instruction, the retry waits a random 45–90 minutes (`vsleep "${M}m"`,
      chosen 55 minutes, target 03:24:35Z) rather than the service's short
      estimate. Log: `/tmp/coderabbit-1-<branch>.out`.
- [x] (2026-12-02T03:30Z) Second CodeRabbit pass completed with **2 minor
      findings**. Finding 1 asked for the imported ADRs' five deeper link
      targets. The provenance's claim that they were dangling upstream was
      wrong — they exist at the pinned commit — so, following D6, all five were
      imported byte-for-byte and the boundary moved to their own onward links.
      A trial gate run proved the five pass `markdownlint`, `check-fmt` and
      `spelling` under the repository configuration. Finding 2 was valid in
      effect: the retained v0.10.0 API guide showed `AgentCommand` literals
      without the v0.12.0 `output` field. Fixed by refreshing
      `docs/ortho-config/docs/cargo-orthohelp-api-guide.md` to v0.12.0 (hash
      `59ea64b1…`). The provenance tables were updated and all six refreshed
      hashes re-verified. The review must be re-run for the new head.
- [x] (2026-12-02T03:40Z) Third CodeRabbit pass completed with **2 minor
      findings**. The behaviour-preservation claim in this plan was too broad:
      a 65-file `extends` chain loads under 0.10.0 and fails under 0.12.0, so
      the Purpose and Constraints now name that exception and state that
      affected configurations must shorten the chain. The second finding
      repeated the ADR-link request with the correct observation that the
      targets are not dangling upstream; the API-guide refresh is committed and
      the five-target import is staged for the next commit. The review must be
      re-run for the new head.
- [x] (2026-12-02T04:10Z) CI `build-test` on `a3c33a5` failed at the
      **Spelling**
      step: `mold` in the imported `7-2-2-dual-renderer-metadata.md` should be
      `mould`. The local gate had passed only because the file was untracked at
      the time. Fixed by adding one exact full-line pattern to
      `typos.local.toml` and committing the regenerated `typos.toml`; the local
      spelling gate now passes with the file tracked. The release builds had
      already passed on that head.
- [x] (2026-12-02T04:33Z) CI `build-test` and Release Dry Run passed on
      `144aad4`, the spelling-fixed head.
- [x] (2026-12-02T05:15Z) Fourth CodeRabbit pass completed with **2 minor
      findings**. Finding 1: the refreshed users guide points struct-literal
      users at `../CHANGELOG.md`, but the retained v0.10.0 changelog predates
      the `renderer` field. Finding 2: the users guide's
      `developers-guide.md#development-build-standard` anchor does not exist in
      the retained v0.10.0 guide. Fixed under D7 by refreshing the six changed
      direct link targets; two exact-line spelling exceptions cover `mis-typed`
      and `mis-split`, and the provenance errata were updated, including
      removal of the now-resolved ADR-0014 `design.md` anchor erratum. The new
      head needs its own gates, CI and review.
- [x] (2026-12-02T05:45Z) Fifth CodeRabbit pass completed with **4 minor
      findings**, all in imported documentation: ADR-0012's ADR-0030 link was
      unresolved; `design.md` section 4.8 and ADR-0029 appear to disagree about
      Windows `XDG_CONFIG_HOME`; four `rust,no_run` blocks in the v0.11.0 guide
      cannot compile; and the retained-files inventory omitted `adr-0003` and
      the other retained second-level targets. Fixed under D8 by importing
      ADR-0030 (hash `b85c304c…`), recording the two upstream errata, and
      correcting the inventory. Gates and CI must be re-run for the new head.
- [x] (2026-12-02T06:25Z) Sixth CodeRabbit pass completed with **4 minor
      findings**. The in-scope finding was a missing daemon-level behavioural
      test for the depth rejection; `startup_contract.rs` now runs a valid
      65-file chain through the real binary and asserts non-zero exit, empty
      stdout and the depth diagnostic (startup-contract binary 4/4 passed).
      The other three are imported-document issues: the Windows
      `XDG_CONFIG_HOME` conflict and the stale profile-redaction entry are
      recorded as errata under D9; the ADR-0012 9-1-1 link stays outside the
      documented boundary, with the trial spelling failure recorded as the
      evidence. Gates and CI must be re-run for the new head.
- [x] (2026-12-02T07:35Z) Seventh CodeRabbit pass completed with **2 minor
      findings**, both upstream users-guide errata: the `guide-policy-deny`
      block repeats the fail-fast defect of `guide-policy-ci`, and the
      subprocess-cleanup guarantee does not cover a descendant that creates its
      own session. Both are recorded under D10 in the provenance. No code or
      test changes; the Markdown gates must be re-run for the final head.
- [x] (2026-12-02T07:55Z) Eighth CodeRabbit pass completed with **1 minor
      finding**: the v0.12.0 migration guide's profile-name link points at the
      redaction section, not the `with_available_names` catalogue. Recorded
      under D11 in the provenance. No code or test changes; the Markdown gates
      must be re-run for the final head.
- [x] (2026-12-02T08:55Z) Ninth CodeRabbit pass completed with **4 minor
      findings**, all in imported documentation: the design document's
      roadmap link was unresolved; a users-guide example returns status 0 on an
      unhandled configuration error; a design diagram still shows the removed
      `load_subcommand_config`; and a developers-guide statement conflicts with
      the documented `production-proofs` CI job. Fixed under D12 by importing
      the roadmap (hash `f1151bf6…`) and recording the three errata. The
      review is converged for this migration; every remaining finding is an
      upstream-copy defect recorded with reader guidance.
- [ ] CodeRabbit re-review, finding disposition, readiness, and merge.
- [ ] `EP-M4` complete: PR merged and post-merge checks verified.

## Surprises & discoveries

- Observation: the repository uses no derive, no discovery, no profiles, no
  localization, no metadata literals, and no test-helper crate from
  `ortho_config`. Evidence:
  `grep -rn "ortho_config" crates/ src/ test-support/` returns only the four
  API paths in `crates/comenqd/src/config.rs` and `crates/comenqd/src/config/`.
  Impact: the v0.11.0 renderer/agent-context changes and most v0.12.0 metadata,
  CLI-derive, discovery, and Windows-path changes are not applicable.
- Observation: the APIs this repository uses survive unchanged in v0.12.0.
  Evidence: `ortho_config/src/file/mod.rs` still exports
  `load_config_file(&Path) -> OrthoResult<Option<Figment>>`; `error/types.rs`
  still has `OrthoError::File { path, source }`; `error/conversions.rs` still
  maps `figment::Error` to `Gathering`; `lib.rs` still re-exports `figment` and
  defines `OrthoResult<T> = Result<T, Arc<OrthoError>>`. Impact: production
  source is expected to need no edit.
- Observation: the targeted update needed no transitive churn. Evidence:
  `cargo update -p ortho_config --precise 0.12.0` reports 116 unchanged
  dependencies, and the `Cargo.lock` diff is exactly 12 lines covering the three
  `ortho_*` versions and checksums. Impact: the graph risk is realized as no
  change outside the three named packages.
- Observation: the baseline suite is larger than the one recorded for the
  previous migration. Evidence: nextest reports **592** tests, where the #237
  plan recorded 498; the repository has grown since. Impact: the migrated
  inventory should be 595 if all three new tests pass and nothing else changes,
  with the same single local exclusion.
- Observation: linting an upstream file from `/tmp` with `markdownlint-cli2`
  does not use this repository's configuration. Evidence: the upstream
  execplan's table rows were reported as 126-character MD013 violations from
  `/tmp`, while the same bytes report zero issues once placed under
  `docs/ortho-config/` and linted from the repository root, whose config sets
  `tables: false`. Impact: the first link-target trial produced a false "cannot
  import" signal; the real gate run cleared all five targets, so they were
  imported.
- Observation: the spelling gate does not see untracked documentation.
  Evidence: `make spelling` passed while the five imported files were
  untracked, but CI failed on `mold` in the now-tracked
  `7-2-2-dual-renderer-metadata.md`; rerunning locally after the commit
  reproduced it. Impact: new documents must be staged before the spelling gate
  is trusted. The upstream line wraps `install-mold` and `mold` in
  double-backtick code spans, which the shared single-backtick mask does not
  cover, so `typos.local.toml` carries one exact full-line pattern and the
  generated `typos.toml` is committed with it.

## Decision log

- D1. Decision: keep the hand-built Figment layering and do not adopt
  `#[derive(OrthoConfig)]`. Rationale: the derive cannot express a mandatory
  configuration file, an already-parsed `clap` invocation, or post-load token
  mutation; the previous migration recorded the same determination.
  Date/Author: 2026-12-02, migration agent.
- D2. Decision: import the three release documents named by issue #304 plus
  the two ADR link targets those documents reference
  (`adr-0016-dual-renderer-metadata-surface.md` and
  `adr-0029-windows-path-shapes-in-injected-working-directories.md`), and leave
  the older linked documents at their recorded v0.10.0 bytes. Rationale: the
  issue names the three bodies; the repository convention is to import direct
  link targets so every relative link resolves, without vendoring unrelated
  changed prose. Date/Author: 2026-12-02, migration agent.
- D3. Decision: add boundary tests for the new `extends` depth limit.
  Rationale: `load_config_file` is the one v0.12.0 behavioural change this
  repository actually reaches; pinning both the accepted boundary and the
  rejected overrun prevents a silent upstream drift. Date/Author: 2026-12-02,
  migration agent.
- D4. Decision: exclude the port-9000 metrics test from local nextest runs and
  treat CI `build-test` as the full-suite authority. Rationale: the host's
  enabled `comenqd.service` owns the port, so the failure would be
  environmental and pre-existing; stopping the user's service is forbidden.
  Date/Author: 2026-12-02, migration agent.
- D5. Decision: keep the vendored documents byte-for-byte and record hashes,
  rather than formatting or correcting them. Rationale: the provenance contract
  requires end-to-end hash verification and makes local notes the place for
  errata. Date/Author: 2026-12-02, migration agent.
- D6. Decision: refresh `cargo-orthohelp-api-guide.md` and import the five
  direct link targets of the two imported ADRs (`adr-0010`, `adr-0012`,
  `adr-0026`, `../design.md` and
  `../execplans/7-2-2-dual-renderer-metadata.md`). Rationale: the first
  CodeRabbit pass found that the retained v0.10.0 API guide shows
  `AgentCommand` literals without the new `output` field, which contradicts the
  refreshed migration guide's instruction. The second pass correctly rejected
  the provenance claim that the ADR targets were dangling upstream; they exist
  at the pinned commit. A trial import showed all five pass the repository's
  Markdown, formatting and spelling gates once linted with the repository
  configuration, so importing them closes every link out of the imported ADRs.
  The boundary now stops at those five; their own onward links are recorded as
  the next-level boundary. Date/Author: 2026-12-02, migration agent.
- D7. Decision: complete the direct-link-target refresh to v0.12.0 rather than
  record two more retained-copy errata. `README.md`, `CHANGELOG.md`,
  `ortho_l10n/README.md`, `adr-0004`, `cargo-orthohelp-design.md` and
  `developers-guide.md` now hold the v0.12.0 bytes. Rationale: the fourth
  CodeRabbit pass found a stale changelog reference for the `renderer` field
  and a broken `development-build-standard` anchor in the retained v0.10.0
  copies; refreshing the targets fixes both, makes the corpus internally
  consistent, and ends the repeated findings about mixed versions. Two exact
  full-line spelling exceptions cover the hyphenated compounds `mis-typed` and
  `mis-split`. The `design.md` import also resolves the earlier ADR-0014 anchor
  erratum, which was removed. Date/Author: 2026-12-02, migration agent.
- D8. Decision: import ADR-0030 and record two further upstream errata, rather
  than editing any imported copy. Rationale: the fifth CodeRabbit pass found
  ADR-0012's "Amended by" link to ADR-0030 unresolved, an apparent conflict
  between `design.md` section 4.8 and ADR-0029 over Windows `XDG_CONFIG_HOME`,
  and four `rust,no_run` examples in the v0.11.0 guide that omit imports and
  elided fields. ADR-0030 is 214 lines, lint-clean and links only back to
  ADR-0012, so importing it is a complete fix. The other two are upstream text
  defects preserved byte-for-byte; the provenance records how to read them. The
  retained-files inventory was corrected to list every retained second-level
  target. Date/Author: 2026-12-02, migration agent.
- D9. Decision: add a daemon-level behavioural test for the depth rejection and
  disposition the three imported-document findings as recorded errata and
  boundary evidence. Rationale: the sixth CodeRabbit pass correctly noted that
  the unit tests did not exercise the binary's exit status and streams for a
  too-deep chain. `startup_contract.rs` now runs a valid 65-file chain through
  the real daemon and asserts a non-zero exit, empty standard output and the
  depth diagnostic; the startup-contract binary reports 4/4 passed. The Windows
  `XDG_CONFIG_HOME` and profile-redaction inconsistencies are defects in
  byte-for-byte upstream copies, recorded as errata with reader guidance; the
  9-1-1 link is outside the documented boundary, and a trial import failed the
  spelling gate on a commit hash. Date/Author: 2026-12-02, migration agent.
- D10. Decision: record two more users-guide errata rather than edit the copy.
  Rationale: the seventh CodeRabbit pass found that the `guide-policy-deny`
  block repeats the fail-fast defect of `guide-policy-ci`, and that the
  subprocess helper's "no descendant outlives the test" guarantee covers only
  descendants in the root child's process group, not a descendant that creates
  its own session. Both are defects in byte-for-byte upstream text; the
  provenance records the corrected reading and the safe usage. Date/Author:
  2026-12-02, migration agent.
- D11. Decision: record the profile-name link erratum rather than edit the
  migration guide. Rationale: the eighth CodeRabbit pass found that
  `v0-12-0-migration-guide.md` line 307 points at the redaction section for
  attaching a list of profile names; the correct reference is the developers
  guide's `with_available_names(names)` documentation at line 2247. The
  vendored copy stays byte-for-byte and the provenance records the correction.
  Date/Author: 2026-12-02, migration agent.

- D12. Decision: import `roadmap.md`, record three final upstream errata, and
  treat the CodeRabbit review as converged for this migration. Rationale: the
  ninth pass found the design document's roadmap link unresolved (the 1,496-
  line roadmap passes every gate, so it was imported), a users-guide example
  that returns status 0 on an unhandled configuration error, a design diagram
  still showing the removed `load_subcommand_config`, and a developers-guide
  statement that conflicts with the documented `production-proofs` CI job. All
  four are upstream-copy issues; the provenance records the three errata and
  the import. Across eleven passes, every finding in code, tests, manifests and
  authored documentation was fixed; the remaining findings are defects in
  byte-for-byte upstream copies, now recorded with reader guidance. Further
  reviews of the vendored corpus are not a condition for merging the migration.
  Date/Author: 2026-12-02, migration agent.

## Outcomes & retrospective

Pending. To be completed when the PR reaches equilibrium and merges, recording
the final dependency graph, gate totals, applicable/not-applicable decisions,
and lessons.

## Context and orientation

`crates/comenqd/src/config.rs` owns configuration loading. `Config::load` parses
`CliArgs` with Clap, then calls `from_file_with_sources`, which:

1. loads the file with `ortho_config::load_config_file`, turning an absent file
   into `OrthoError::File { source: NotFound }`;
2. builds a Figment from `socket_path_defaults` (lowest), the file, and
   `env_overrides` (highest);
3. extracts `Config`, wrapping a Figment error with
   `ortho_config::OrthoError::from`;
4. applies explicit CLI values through `apply_cli_overrides`;
5. resolves the GitHub token pool through `resolve_github_token`.

`crates/comenqd/src/config/env_layer.rs` enumerates `COMENQD_*` values through
an injectable `EnvVars` port and parses each value with Figment's
`Value::from_str`. `crates/comenqd/src/config/tokens.rs`, `single_token.rs`, and
`token_resolution.rs` own the token rules.

Existing coverage: `crates/comenqd/src/config/tests/configuration.rs` pins
file/defaults/CLI behaviour and file errors;
`crates/comenqd/src/config/tests/precedence.rs` pins CLI-over-file precedence
including a CLI value equal to the default;
`crates/comenqd/src/config/tests/env_overrides.rs` pins the injected
environment layer; `crates/comenqd/tests/config_environment.rs` pins every tier
in isolated child processes; `crates/comenqd/tests/startup_contract.rs` pins
exit status, streams, and diagnostics through the real binary.

Baseline at `598af006375e1c7a16c061e66c89c185d63e21cf`:
`rustc 1.102.0-nightly (2be539647 2026-11-29)`,
`cargo 1.102.0-nightly (39eba940b 2026-11-27)`, LLVM 23.1.6, on the pin
`nightly-2026-11-30`. `ortho_config`, `ortho_config_macros`, and `ortho_l10n`
all resolve to `0.10.0` from crates.io. The baseline run with
`--workspace --all-targets --all-features` reported nextest **592/592 passed, 0
failed, 1 skipped** and cucumber **11 features / 55 scenarios / 211 steps**,
both exit 0. The single nextest skip is
`exporter_serves_listener_request_metrics`, excluded because the host's
`comenqd.service` owns `127.0.0.1:9000`; every other test ran. The Cucumber
binary is filtered out of nextest by `.config/nextest.toml` by design and is
run separately.

## Conformance basis

- Issue #304, "Migrate from ortho_config v0.10.0 to v0.12.0".
- `docs/ortho-config/docs/v0-11-0-migration-guide.md`, imported from
  `docs/v0-11-0-migration-guide.md` at commit `00d273c3`, SHA-256
  `b19d19d05c644829585e5e78f7972d7d68487ff35501695890ea4fddad5f98da`.
- `docs/ortho-config/docs/v0-12-0-migration-guide.md`, imported from
  `docs/v0-12-0-migration-guide.md` at the same commit, SHA-256
  `1df1d8a62835f0208af65ea88121fb4c6a8a2c174bfe1e8a679077a9d77447e1`.
- `docs/ortho-config/docs/users-guide.md`, imported from
  `docs/users-guide.md` at the same commit, SHA-256
  `cf9bfb6f8d1b51a6153cca43d1c3b11d1ce9078a62e1163e7d889772bd5e7eaf`.
- Upstream release notes: `CHANGELOG.md` at the same commit, sections
  `[0.12.0] - 2026-11-30` and `[0.11.0] - 2026-11-15`.
- Governing repository instructions: `AGENTS.md`, `docs/comenq-design.md`
  (configuration section), and `docs/third-party-docs-provenance.md`.

Traced requirements:

```plaintext
REQ-DEPENDENCY   -> EP-M2 -> Cargo.toml + Cargo.lock + cargo tree
REQ-APPLICABILITY-> EP-M3 -> plan matrix + focused tests
REQ-PRECEDENCE   -> EP-M3 -> config/tests/precedence.rs + config_environment.rs
REQ-EXTENDS      -> EP-M3 -> config/tests/extends.rs
REQ-DOCS         -> EP-M1 -> docs/ortho-config/** + provenance hashes
REQ-DELIVERY     -> EP-M4 -> gates + CodeRabbit + PR + merge
```

## Verification plan

### Abstract model

A load takes four optional inputs: a file path, a file body, a map of
`COMENQD_*` environment values, and parsed command-line arguments. It either
returns a `Config` with a resolved token pool, or an `OrthoError`. Layers are
applied from lowest to highest precedence; explicit CLI assignments are applied
after extraction and always win.

### Invariants and lemmas

- `INV-PRECEDENCE`: for every field, the highest present layer wins, including
  a CLI value equal to the built-in default.
- `INV-MANDATORY-FILE`: a missing, unreadable, directory, or malformed file is
  an error; no defaults-only success exists.
- `INV-TOKEN`: the documented token selection order, 64 KiB bound, placeholder
  expansion, and non-disclosure hold.
- `INV-EXIT`: configuration failure exits non-zero, writes nothing to standard
  output, and explains itself on standard error; help and version exit 0.
- `INV-EXTENDS`: a chain of at most `MAX_EXTENDS_DEPTH` files loads; one more
  file produces `OrthoError::ExtendsDepthExceeded` naming the limit.
- `INV-GRAPH`: exactly one `figment` identity is shared with `ortho_config`,
  and every resolved `ortho_*` package is `0.12.0`.
- `INV-DOCS`: every imported file's SHA-256 equals the recorded value, every
  relative link out of the three authoritative bodies resolves, and the two
  imported ADRs' deeper links stay outside the one-level boundary.

### Axioms (trusted, not verified here)

- `AXIOM-UPSTREAM`: the pinned upstream documents accurately describe the
  published 0.12.0 crates; the tag resolves to the recorded commit.
- `AXIOM-FIGMENT`: Figment 0.10's `Serialized` and `Value` semantics are
  unchanged by this repoint.
- `AXIOM-CARGO`: Cargo's resolver and the crates.io index report the published
  checksums recorded in `Cargo.lock`.
- `AXIOM-CI`: GitHub Actions `build-test` runs the workspace suite on the
  pushed commit, including the port-9000 test the host cannot run.

### Methods per obligation

- Obligation `INV-PRECEDENCE`: parameterized tests and child-process cases.
  Method: existing `rstest` tables plus `config_environment.rs`. Artefact:
  `crates/comenqd/src/config/tests/precedence.rs` and
  `crates/comenqd/tests/config_environment.rs`. Evidence: focused nextest run
  passes; the CLI-equal-to-default case fails if `apply_cli_overrides` is
  removed. Non-vacuity: a seeded fault deleting the CLI assignment fails
  exactly the relevant rows.
- Obligation `INV-MANDATORY-FILE`: existing named tests. Artefact:
  `configuration.rs::error_when_missing_file`, `error_when_path_is_a_directory`,
  `invalid_configuration_errors`. Evidence: `file_error_kind` distinguishes
  `InvalidInput` from `NotFound`. Non-vacuity: returning `None` from the loader
  makes the directory test fail.
- Obligation `INV-TOKEN`: existing token module tests and startup contract.
  Artefact: `config/tests/token_pool.rs`, `token_file.rs`, and
  `startup_contract.rs`. Evidence: focused nextest plus a real binary run.
  Non-vacuity: removing the pool precedence fails a token-pool test.
- Obligation `INV-EXIT`: parameterized child-process test. Artefact:
  `startup_contract.rs::startup_failure_exits_non_zero_and_reports_on_stderr`.
  Evidence: each case carries its own diagnostic needle.
- Obligation `INV-EXTENDS`: new named boundary tests. Artefact:
  `crates/comenqd/src/config/tests/extends.rs`. Evidence: a chain of exactly
  `MAX_EXTENDS_DEPTH` files loads; one extra file yields the variant.
  Discharge: focused nextest **3/3 passed** before and after the non-vacuity
  fault. Red stage: a seeded fault that swallows loader errors, replacing
  `load_config_file(path)?` with `.ok().flatten()`, fails the overrun test with
  `expected ExtendsDepthExceeded, got Configuration file error ... not found`;
  the fault was reverted and `config.rs` verified byte-identical. The accepted
  boundary case proves the fixture can load at all.
- Obligation `INV-GRAPH`: `cargo tree -i ortho_config`,
  `cargo tree -i figment`, and `cargo metadata`. Evidence: one registry source,
  no Git source, `0.12.0` for all three `ortho_*` packages.
- Obligation `INV-DOCS`: `sha256sum` against the provenance table plus a link
  resolution pass. Evidence: every value matches; the two new ADR targets exist.

### Formal verification decision

No model checking or deductive proof is warranted: the change is a dependency
repoint with no new algorithm, state machine, or unsafe code. Example-based and
parameterized tests over the real loader and the real binary are proportionate.
Recorded in `Decision log` D1–D3.

### Suggested BDD features

No new BDD feature is proposed. The repository's existing Cucumber suite
already exercises configuration through `tests/steps/config_steps.rs`; no
operator-visible behaviour is meant to change, so a new scenario would restate
the existing preservation contract rather than describe a new capability.

## Plan of work

### `EP-M1` Import release documentation and provenance

Copy `docs/users-guide.md`, `docs/v0-11-0-migration-guide.md`, and
`docs/v0-12-0-migration-guide.md` from commit `00d273c3` to
`docs/ortho-config/docs/`, preserving upstream relative paths. Copy
`docs/adrs/adr-0016-dual-renderer-metadata-surface.md` and
`docs/adrs/adr-0029-windows-path-shapes-in-injected-working-directories.md` to
`docs/ortho-config/docs/adrs/`. Verify each SHA-256 against the issue or the
fetch transcript. Update `docs/third-party-docs-provenance.md` with a v0.12.0
section naming the repository, tag object, peeled commit, retrieved date,
source and destination paths, hashes, the retained v0.10.0 historical files,
and a reproduction recipe.

### `EP-M2` Repoint dependencies and verify the graph

Change `ortho_config = "0.10.0"` to `ortho_config = "0.12.0"` in
`[workspace.dependencies]`; the root and `crates/comenqd` entries already use
`workspace = true`. Run a targeted `cargo update -p ortho_config` (and the two
companion packages if the resolver keeps them back), then verify:

```console
cargo tree -i ortho_config
cargo tree -i ortho_config_macros
cargo tree -i ortho_l10n
cargo tree -i figment
```

Every `ortho_*` must be 0.12.0 from
`registry+https://github.com/rust-lang/ crates.io-index`; exactly one `figment`
identity must remain. Build with
`cargo check --workspace --all-targets --all-features`.

### `EP-M3` Applicability review and regression tests

Record a section-by-section applicability matrix in this plan for both
migration guides. Add `crates/comenqd/src/config/tests/extends.rs` with the
`MAX_EXTENDS_DEPTH` boundary and overrun cases, registered from
`crates/comenqd/src/config/tests.rs`. Exercise the existing precedence,
environment, token, and startup-contract suites unchanged. If any existing test
fails for a genuine 0.12.0 behaviour change, stop and record the deviation
before editing it.

#### v0.11.0 guide applicability

| Section                                    | Applies           | Evidence or action                                                                             |
| ------------------------------------------ | ----------------- | ---------------------------------------------------------------------------------------------- |
| 1. Update dependency versions              | Yes               | The workspace requirement moves to 0.12.0; all three `ortho_*` packages resolve at 0.12.0.     |
| 2. `renderer` in documentation-IR literals | No                | No `DocMetadata` or `cargo-orthohelp` construction exists.                                     |
| 3. `AgentCommand` renderer contract        | No                | No `AgentCommand` or agent-context construction exists.                                        |
| 4. Review generated renderer metadata      | No                | The repository generates no documentation IR, agent context, or snapshots.                     |
| 5. Declare how a command renders           | No                | No `#[derive(OrthoConfig)]` and no `renderer(...)` attribute exists.                           |
| 6. Bridge-cache metrics                    | No                | `cargo-orthohelp` is neither a dependency nor a tool here.                                     |
| 7. Test subprocess helpers                 | No                | `ortho_config_test_helpers` is not a dependency; the repository owns its child harnesses.      |
| 8. Figment Jail helpers                    | No                | No `figment::Jail`, `with_jail`, or `figment_error` usage exists.                              |
| 9. Stop changing the process in tests      | Already compliant | The child harnesses spawn with `env_clear()`; no `EnvVarGuard` or `std::env::set_var` remains. |
| 10. One injected environment               | No                | The loader uses its own `EnvVars` port and no derive-generated `_with_env` loader.             |

#### v0.12.0 guide applicability

| Section                                    | Applies  | Evidence or action                                                                                                                                               |
| ------------------------------------------ | -------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Update dependencies                        | Yes      | Repoint to 0.12.0 and regenerate the lockfile.                                                                                                                   |
| Check nested environment keys              | No       | `env_layer.rs` reads a fixed list of flat `COMENQD_<FIELD>` names; it uses no `CsvEnv` and no `__` splitting.                                                    |
| Review CLI and key precedence              | Adjacent | The v0.12 change is in derived loaders; `apply_cli_overrides` is handwritten and applies CLI values last. `precedence.rs` pins a CLI value equal to the default. |
| Serde aliases, append vectors, null resets | No       | `Config` declares no `#[serde(alias)]`; the hand-built Figment merge replaces collections, and no append strategy or null-reset contract exists.                 |
| Handle missing required values             | No       | No derived loader; an absent token is an `OrthoError::Validation` built by `token_resolution.rs` and pinned by `startup_contract.rs`.                            |
| Update subcommand bounds                   | No       | No typed subcommand loaders or `SubcmdConfigMerge` usage.                                                                                                        |
| Check explicit selectors                   | No       | No `ConfigDiscoveryBuilder`; `--config` is an explicit path passed to `load_config_file`.                                                                        |
| 4. Windows path shapes                     | No       | No injected `EnvSource` or discovery; the daemon is Unix-socket based and the test host is Linux.                                                                |
| 5. Deep `extends` chains                   | Yes      | `load_config_file` now bounds chains; new tests pin `MAX_EXTENDS_DEPTH` and the overrun.                                                                         |
| 6. Nested `cli(...)` keys                  | No       | Clap arguments are handwritten in `CliArgs`; there is no derive attribute group.                                                                                 |
| Update metadata construction               | No       | No metadata types are constructed.                                                                                                                               |
| Update roff helper calls                   | No       | No `cargo_orthohelp::roff` usage.                                                                                                                                |
| Review generated documentation             | No       | No man pages, agent context, localized summaries, or root-type bridge generation.                                                                                |
| Adopt new capabilities                     | No need  | No `CsvEnv`, structured-output contract, profiles, skill manifest, cargo subcommand, or Fluent catalogue exists.                                                 |

### `EP-M4` Gates, review, and delivery

Run the repository gates sequentially with `tee` and `pipefail`, then
`coderabbit review --agent`, clear findings, push, open a draft PR with
`Closes #304` and the session reference, and babysit to equilibrium before
merging.

## Milestones and plateaus

- `EP-M1` — Documentation imported and provenance recorded.
  Requirements: `REQ-DOCS`. Acceptance: hashes match; links resolve.
  Conformance: no source or manifest change; historical guides retained.
  Recovery: re-fetch from the pinned commit. Remaining: dependency repoint.
  Compatibility: none.
- `EP-M2` — Workspace resolves and compiles against 0.12.0.
  Requirements: `REQ-DEPENDENCY`. Acceptance: graph commands above.
  Conformance: no source API change, no new direct dependency. Recovery: revert
  the manifest line and `cargo update` back. Remaining: behavioural tests.
  Compatibility: none.
- `EP-M3` — Behaviour pinned and applicability recorded.
  Requirements: `REQ-APPLICABILITY`, `REQ-PRECEDENCE`, `REQ-EXTENDS`.
  Acceptance: focused and full suites pass; matrix complete. Conformance: no
  unapproved public interface change. Recovery: revert the new test module.
  Remaining: gates and review. Compatibility: none.
- `EP-M4` — Gates green, review converged, PR merged.
  Requirements: `REQ-DELIVERY`. Acceptance: recorded gate transcripts, clean
  CodeRabbit pass, merge commit. Conformance: final tree matches validated
  tree. Recovery: fix forward on the branch. Remaining: none.

## Concrete steps

Working directory: this worktree.

```console
make fmt
make check-fmt
make lint
make typecheck
make test
make markdownlint
make nixie
make test-workflow-contracts
```

Each command is piped through `tee` to
`/tmp/<action>-issue-304-migrate-from-ortho-config-v0-10-0-to-v0-12-0.out` with
`set -o pipefail` so a failing gate cannot appear to pass. The local nextest
run excludes `exporter_serves_listener_request_metrics`; the exclusion and the
CI authority are recorded in `Decision log` D4.

## Validation and acceptance

Acceptance is behavioural. Running `make test` (or the recorded local
equivalent) passes every test except the documented host-port exclusion;
`make lint`, `make typecheck`, `make check-fmt`, `make markdownlint`, and
`make nixie` pass; the real binary still exits non-zero with the same
diagnostics for a missing file, malformed TOML, and a token-less file; the
`extends` boundary tests pass; and the fetched document hashes match.

## Idempotence and recovery

The document import is re-runnable from the pinned commit. The dependency
repoint is reversed by restoring the manifest line and running
`cargo update -p ortho_config --precise 0.10.0` if the resolver allows it, or
by restoring `Cargo.lock` from the baseline commit. No destructive operation is
planned. Temporary downloads live under `/tmp/ortho-304/` and may be removed.

## Artefacts and notes

Baseline compiler identity and the fetched hashes are recorded in `Progress` and
`Conformance basis`. Gate transcripts are kept under `/tmp` with the
branch-qualified names above.

## Interfaces and dependencies

No public interface changes are planned. The consumed upstream interface is:

```rust
pub fn load_config_file(path: &Path) -> OrthoResult<Option<Figment>>;
pub type OrthoResult<T> = std::result::Result<T, Arc<OrthoError>>;
pub enum OrthoError { File { path: PathBuf, source: Box<dyn Error + Send + Sync> }, /* ... */ }
```

Authorized dependency change: `ortho_config` from `0.10.0` to `0.12.0`, which
brings `ortho_config_macros` and `ortho_l10n` `0.12.0` transitively. No other
manifest requirement may change.

## Revision note

- 2026-12-02: Initial draft written after reconnaissance and the start of the
  baseline suite. No implementation milestone had begun.
