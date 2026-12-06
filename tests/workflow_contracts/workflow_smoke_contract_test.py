"""Contract for the manual-only live workflow smoke orchestrator.

The workflow exists to run ``make smoke-workflows`` against the repository it
lives in. It must never run on a pull request or a schedule, it must carry only
the three permissions the harness needs, and its only secret is the workflow's
own ``GITHUB_TOKEN``. Operator inputs reach the harness only through inherited
step environment, never through ``GITHUB_ENV`` or Make recipe text.

Run via ``make test-workflow-contracts``.
"""

from __future__ import annotations

import itertools
import pathlib
import re
import typing as typ

import yaml

REPOSITORY_ROOT = pathlib.Path(__file__).resolve().parents[2]
WORKFLOW = REPOSITORY_ROOT / ".github" / "workflows" / "workflow-smoke.yml"
SHA_RE = re.compile(r"^[0-9a-f]{40}$")
INPUT_INTERPOLATION = re.compile(r"\$\{\{[^}]*\binputs\.")
EXPECTED_PERMISSIONS = {
    "actions": "write",
    "contents": "read",
    "pull-requests": "write",
}
DEFAULT_RUN_TIMEOUT_MINUTES = 60


def _document() -> dict[str, typ.Any]:
    """Return the parsed workflow document."""
    return yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))


def _on(document: dict[str, typ.Any]) -> dict[str, typ.Any]:
    """Return the ``on`` mapping, whatever key PyYAML produced."""
    return document.get(True, document.get("on")) or {}


def _job(document: dict[str, typ.Any]) -> dict[str, typ.Any]:
    """Return the single smoke job."""
    jobs = document["jobs"]
    assert list(jobs) == ["smoke"], f"unexpected jobs: {list(jobs)}"
    return jobs["smoke"]


def _strings(value: typ.Any) -> typ.Iterator[str]:
    """Yield every string nested inside a YAML value."""
    if isinstance(value, str):
        yield value
        return
    if isinstance(value, dict):
        children = itertools.chain.from_iterable(value.items())
    elif isinstance(value, list):
        children = iter(value)
    else:
        return
    for child in children:
        yield from _strings(child)


def test_the_workflow_is_manual_only() -> None:
    """Refuse every automatic trigger, including pull requests."""
    assert set(_on(_document())) == {"workflow_dispatch"}


def test_the_dispatch_inputs_are_optional() -> None:
    """Let an operator run with the documented defaults."""
    inputs = _on(_document())["workflow_dispatch"]["inputs"]
    assert set(inputs) == {
        "scenarios",
        "ref",
        "smoke_pr_number",
        "delay_minutes",
        "comment_mode",
        "expected_label_prefix",
        "queue_timeout_minutes",
        "run_timeout_minutes",
    }
    for name, body in inputs.items():
        assert body.get("required") is False, name
    assert inputs["scenarios"]["default"] == "release-dry-run"
    assert inputs["comment_mode"]["type"] == "boolean"
    assert inputs["comment_mode"]["default"] is False


def test_the_job_has_exactly_the_three_required_permissions() -> None:
    """Give the harness Actions write, contents read, and PR write only."""
    assert _job(_document())["permissions"] == EXPECTED_PERMISSIONS


def test_the_only_secret_is_the_workflow_token() -> None:
    """Refuse a personal token or any other secret."""
    secrets = [value for value in _strings(_document()) if "secrets." in value]
    assert secrets, "the workflow must pass the workflow token"
    for value in secrets:
        assert value.strip() == "${{ secrets.GITHUB_TOKEN }}", value


def test_the_job_timeout_outlives_the_default_run_timeout() -> None:
    """Leave GitHub room to cancel only after the harness has reported."""
    timeout = _job(_document())["timeout-minutes"]
    assert isinstance(timeout, int)
    assert timeout > DEFAULT_RUN_TIMEOUT_MINUTES, timeout


def test_the_concurrency_group_does_not_cancel_a_live_run() -> None:
    """Serialise smoke runs without cancelling one in favour of another."""
    document = _document()
    assert document["concurrency"] == {
        "group": "workflow-smoke",
        "cancel-in-progress": False,
    }


def test_the_live_opt_in_and_repository_are_set() -> None:
    """Take the live opt-in from the job and the repository from GitHub."""
    env = _job(_document())["env"]
    assert env["COMENQ_SMOKE_LIVE"] == "1"
    assert env["COMENQ_SMOKE_REPO"] == "${{ github.repository }}"


def test_no_input_is_written_to_the_environment_file() -> None:
    """Refuse overwriting GITHUB_ENV with operator-controlled text."""
    assert "GITHUB_ENV" not in _run_text()


def test_no_input_is_interpolated_into_a_run_block() -> None:
    """Refuse turning an input into shell text."""
    offenders = [
        step.get("name")
        for step in _job(_document())["steps"]
        if INPUT_INTERPOLATION.search(str(step.get("run", "")))
    ]
    assert not offenders, f"inputs interpolated into run blocks: {offenders}"


def test_optional_inputs_are_validated_before_the_harness_starts() -> None:
    """Reject an unsafe PR number or label prefix before dispatching."""
    run = _run_text()
    assert "smoke_pr_number must be empty or a positive whole number" in run
    assert "expected_label_prefix may contain only" in run
    assert "a delayed-comment smoke run requires smoke_pr_number" in run


def test_the_harness_runs_through_the_make_target() -> None:
    """Keep the live command behind the documented opt-in target."""
    run = _run_text()
    assert "make smoke-workflows" in run
    assert "SMOKE_ARGS" not in run
    assert "cargo run" not in run


def test_the_dispatch_ref_is_checked_out() -> None:
    """Run the harness from the ref whose workflows it verifies."""
    steps = _job(_document())["steps"]
    checkout = [step for step in steps if step.get("uses") == "actions/checkout@v7"]
    assert len(checkout) == 1
    assert checkout[0]["with"]["ref"] == "${{ inputs.ref }}"


def test_every_shared_action_pin_keeps_its_40_hex_shape() -> None:
    """Follow the Dependabot policy: assert the shape, never the SHA value."""
    pins = [
        step["uses"]
        for step in _job(_document())["steps"]
        if "uses" in step and str(step["uses"]).startswith("leynos/shared-actions/")
    ]
    assert pins, "the workflow must set up Rust through the shared action"
    for pin in pins:
        commit = pin.rsplit("@", 1)[-1]
        assert SHA_RE.fullmatch(commit), f"expected a 40-hex commit SHA, got {pin!r}"


def _run_text() -> str:
    """Return every ``run`` body in the smoke job, joined by newlines."""
    return "\n".join(
        str(step.get("run", "")) for step in _job(_document())["steps"]
    )