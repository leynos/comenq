"""Contract for the dispatchable delayed-comment workflow.

The workflow is the repository-owned path the live smoke harness dispatches.
It must stay manual-only, keep its original three inputs, reject an unsafe
delay before the shell sees it, pass every input through ``env:``, cap the
wait with a job timeout, and leave no comment behind in dry-run mode.

Run via ``make test-workflow-contracts``.
"""

from __future__ import annotations

import pathlib
import re
import typing as typ

import yaml

REPOSITORY_ROOT = pathlib.Path(__file__).resolve().parents[2]
WORKFLOW = REPOSITORY_ROOT / ".github" / "workflows" / "delayed-pr-comment.yml"
MAX_DELAY_MINUTES = 340
INPUT_INTERPOLATION = re.compile(r"\$\{\{[^}]*\binputs\.")
ORIGINAL_INPUTS = {"pr_number", "delay_minutes", "message"}


def _document() -> dict[str, typ.Any]:
    """Return the parsed workflow document."""
    return yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))


def _triggers(document: dict[str, typ.Any]) -> list[str]:
    """Return a workflow's trigger names, whatever form ``on`` takes.

    PyYAML reads an unquoted ``on`` key as the boolean ``True``.
    """
    on = document.get(True, document.get("on"))
    if isinstance(on, dict):
        return list(on)
    return [on] if isinstance(on, str) else list(on or [])


def _inputs(document: dict[str, typ.Any]) -> dict[str, typ.Any]:
    """Return the ``workflow_dispatch`` inputs of the workflow."""
    on = document.get(True, document.get("on"))
    dispatch = on["workflow_dispatch"] if isinstance(on, dict) else {}
    return dispatch.get("inputs") or {}


def _job(document: dict[str, typ.Any]) -> dict[str, typ.Any]:
    """Return the single delayed-comment job."""
    jobs = document["jobs"]
    assert list(jobs) == ["delayed-comment"], f"unexpected jobs: {list(jobs)}"
    return jobs["delayed-comment"]


def _steps(job: dict[str, typ.Any]) -> list[dict[str, typ.Any]]:
    """Return the job's steps."""
    return job.get("steps") or []


def _step(name: str, job: dict[str, typ.Any]) -> dict[str, typ.Any]:
    """Return the one step with ``name``."""
    matches = [step for step in _steps(job) if step.get("name") == name]
    assert len(matches) == 1, f"expected one step named {name!r}, found {len(matches)}"
    return matches[0]


def test_the_workflow_is_manual_only() -> None:
    """Keep the workflow unreachable from pull requests and schedules."""
    assert _triggers(_document()) == ["workflow_dispatch"]


def test_the_original_inputs_stay_compatible() -> None:
    """Keep the three inputs the existing dispatch callers rely on."""
    inputs = _inputs(_document())
    assert set(inputs) >= ORIGINAL_INPUTS
    for name in ORIGINAL_INPUTS:
        assert inputs[name].get("required") is True, name


def test_the_smoke_inputs_are_optional() -> None:
    """Let a caller omit the dry-run switch and the correlation token."""
    inputs = _inputs(_document())
    assert inputs["dry_run"]["required"] is False
    assert inputs["dry_run"]["default"] is False
    assert inputs["dry_run"]["type"] == "boolean"
    assert inputs["correlation_id"]["required"] is False
    assert inputs["correlation_id"]["default"] == ""


def test_no_input_is_interpolated_into_a_run_block() -> None:
    """Refuse a shell body that expands an input expression."""
    offenders = [
        step.get("name")
        for step in _steps(_job(_document()))
        if INPUT_INTERPOLATION.search(str(step.get("run", "")))
    ]
    assert not offenders, f"inputs interpolated into run blocks: {offenders}"


def test_the_delay_is_capped_before_the_sleep() -> None:
    """Require an explicit maximum and an arithmetic check before sleeping."""
    run = str(_step("Validate inputs and wait", _job(_document()))["run"])
    assert f"max_delay={MAX_DELAY_MINUTES}" in run
    assert "delay_minutes must be a whole number" in run
    assert "pr_number must be a positive whole number" in run
    assert 'sleep "$secs"' in run


def test_the_job_timeout_is_above_the_delay_cap() -> None:
    """Hold a timeout that outlives the longest accepted wait."""
    timeout = _job(_document()).get("timeout-minutes")
    assert isinstance(timeout, int), "the job needs a literal timeout-minutes"
    assert timeout > MAX_DELAY_MINUTES, timeout


def test_the_comment_step_is_skipped_in_dry_run_mode() -> None:
    """Guard the comment step, not the whole job, so the wait still happens."""
    step = _step("Comment on the pull request", _job(_document()))
    condition = str(step.get("if", ""))
    assert "inputs.dry_run" in condition
    assert condition.replace(" ", "").startswith("${{!inputs.dry_run}}"), condition


def test_dry_run_writes_a_step_summary_instead() -> None:
    """Record the planned comment without posting it."""
    step = _step("Write dry-run summary", _job(_document()))
    assert "inputs.dry_run" in str(step.get("if", ""))
    assert "GITHUB_STEP_SUMMARY" in str(step.get("run", ""))


def test_the_run_name_carries_the_correlation_token() -> None:
    """Let a dispatched run be found by its title."""
    assert "inputs.correlation_id" in str(_document().get("run-name", ""))