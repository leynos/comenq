# Architectural decision record (ADR) 002: Local workflow rehearsals and an opt-in live smoke harness

## Status

Accepted, 2026-12-06.

## Date

2026-12-06.

## Context and problem statement

The repository-owned GitHub Actions paths are covered by static YAML contract
tests and Cucumber scenarios, but neither can show that a dispatch acquires a
runner, completes, and leaves no comment, release, or artefact behind. The
delayed-comment job previously lived in the shared `leynos/shared-actions`
reusable workflow, whose YAML is not part of this checkout, so a harness could
not verify the runner declaration it dispatched. Dispatch also needs a bounded
wait, a dry-run switch, and a correlation token that the workflows did not
offer.

## Decision outcome

- `delayed-pr-comment.yml` owns its job locally. It validates every input
  through `env:`, caps the wait at 340 minutes under a 350-minute job timeout,
  and accepts `dry_run` and `correlation_id` inputs. The local job lets the
  harness read the same YAML it dispatches.
- `release-dry-run.yml` is dispatchable with a `correlation_id`, calls the
  local `release.yml` with `dry-run: true` and `publish: false`, and asserts
  the three reusable-workflow outputs in an `assert-dry-run-policy` job.
  `release.yml` vetoes publishing and artefact upload on both the caller's
  `dry-run` input and `dry_run` itself, so the protection does not depend on
  the metadata action alone.
- `tools/workflow-smoke` is an opt-in Rust binary. It refuses to run without
  `COMENQ_SMOKE_LIVE=1` and an explicit repository (`--repo` or
  `COMENQ_SMOKE_REPO`), correlates the run it owns, polls with separate queue
  and whole-run budgets, verifies runners against the checkout YAML, compares
  visible releases and assets against a pre-dispatch baseline, and leaves
  unexpected artefacts in place as evidence.
- Live execution is reachable only through `make smoke-workflows` and the
  manual-only `workflow-smoke.yml`. The workflow defaults to the release
  dry-run scenario; a delayed-comment selection requires a PR number. Live
  execution is outside `make all` and `make test`; the static contracts and
  Cucumber scenarios remain unchanged.

## Consequences

- The delayed-comment wait and comment logic are duplicated from the shared
  action and must be kept consistent deliberately.
- The harness cannot run on pull requests without Actions write access and a
  default-branch dispatch target; operators run it manually after changes to
  the workflows it covers.
- The runner checks depend on the checkout matching the dispatched ref. The
  harness reads the run's `head_sha` and refuses runner evidence unless it
  equals the local `HEAD` and the tracked workflow files have no uncommitted
  changes. The ports and test seams are described under "Harness structure" in
  the developers' guide.
- A token without push access cannot see draft releases, so the release
  baseline covers only visible releases and assets; the report states whether
  any draft was visible.
- `release-dry-run.yml` depends on the pinned `determine-release-modes` action
  accepting `workflow_dispatch`. The current `leynos/shared-actions` pin does,
  and Dependabot owns future bumps.
