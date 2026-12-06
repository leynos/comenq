# Contributing

Comenq does not yet have a full developers' guide; this file collects the
policies contributors need in the meantime. See
[docs/comenq-design.md](docs/comenq-design.md) for the architecture and
[docs/](docs/) for testing and library-rationale guides, and the "Building and
testing" section of [README.md](README.md) for the `make` targets.

## Workflow testing

`make test-workflow-contracts` reads the workflow YAML and pins its shape. The
live counterpart is `make smoke-workflows`, which dispatches the workflows and
verifies the runs, runners, comments, and artefacts; see the "Live workflow
smoke tests" section of [docs/developers-guide.md](docs/developers-guide.md).
The live run supplements the static contracts and never replaces them: the
contracts still run on every pull request, while the live harness is manual and
opt-in.

## Workflow pins and Dependabot

Dependabot owns the upgrade of GitHub Actions and reusable workflows, including
calls into `leynos/shared-actions`. Contract tests that assert a caller's exact
commit SHA create a lockstep dependency: every time Dependabot opens a bump PR,
the test fails until a human edits the pinned constant to match. That defeats
the purpose of automated dependency updates and turns a routine bump into a
manual chore.

Contract tests may still verify the *shape* of a reusable-workflow caller. They
must not verify the specific SHA value.

- Do assert the workflow references the correct reusable workflow path.
- Do assert the ref is pinned to a full 40-character commit SHA, not a
  mutable branch such as `main` or `rolling`.
- Do assert the expected `on:` triggers, least-privilege `permissions:`, and
  the inputs the caller relies on.
- Do not hard-code the current SHA value as an expected string. Match it with
  a pattern instead.
- Do not fail a test purely because Dependabot bumped the pinned SHA.

```python
import re

SHA_RE = re.compile(r"^[0-9a-f]{40}$")


def test_uses_pinned_full_sha(caller_step):
    ref = caller_step["uses"].split("@")[-1]
    assert SHA_RE.match(ref), f"expected a 40-hex commit SHA, got {ref!r}"
```

If a workflow's behaviour genuinely depends on a feature only present from a
particular commit onwards, express that as a comment or a changelog note, not
as a test assertion on the SHA string.
