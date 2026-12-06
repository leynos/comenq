"""Behavioural tests for the shell guards in the repository workflows.

The static contracts assert that guard text is present. These tests extract the
guarded ``run:`` blocks and execute them with bash, so a removed comparison or
a missing ``exit "$failed"`` makes a test fail. A ``sleep`` test double on
``PATH`` records each call, so no test ever waits and the maximum delay is
asserted from the recorded argument.

Run via ``make test-workflow-contracts``.
"""

from __future__ import annotations

import os
import pathlib
import subprocess
import typing as typ

import pytest
import yaml

REPOSITORY_ROOT = pathlib.Path(__file__).resolve().parents[2]
WORKFLOWS = REPOSITORY_ROOT / ".github" / "workflows"
DELAYED = WORKFLOWS / "delayed-pr-comment.yml"
DRY_RUN = WORKFLOWS / "release-dry-run.yml"
SMOKE = WORKFLOWS / "workflow-smoke.yml"

DELAYED_JOB = "delayed-comment"
VALIDATE_STEP = "Validate inputs and wait"
POLICY_JOB = "assert-dry-run-policy"
POLICY_STEP = "Assert the release stayed a dry run"
SMOKE_JOB = "smoke"
SMOKE_VALIDATE_STEP = "Validate the operator inputs"
POLICY_VALUES = {
    "DRY_RUN": "true",
    "SHOULD_PUBLISH": "false",
    "SHOULD_UPLOAD_WORKFLOW_ARTIFACTS": "false",
}

SLEEP_STUB = """#!/usr/bin/env bash
printf '%s\\n' "$*" >> "$SLEEP_LOG"
"""


def _run_block(workflow: pathlib.Path, job: str, step: str) -> str:
    """Return the one ``run:`` body of ``step`` inside ``job``."""
    document = yaml.safe_load(workflow.read_text(encoding="utf-8"))
    steps = document["jobs"][job]["steps"]
    matches = [item for item in steps if item.get("name") == step]
    assert len(matches) == 1, f"expected one step named {step!r}"
    return str(matches[0]["run"])


def _execute(
    script: str,
    variables: typ.Mapping[str, str],
    tmp_path: pathlib.Path,
) -> tuple[subprocess.CompletedProcess[str], pathlib.Path]:
    """Run ``script`` with ``variables`` and a recording ``sleep`` on ``PATH``."""
    bindir = tmp_path / "bin"
    bindir.mkdir()
    stub = bindir / "sleep"
    stub.write_text(SLEEP_STUB, encoding="utf-8")
    stub.chmod(0o755)
    log = tmp_path / "sleep.log"
    environment = {
        **os.environ,
        **variables,
        "PATH": f"{bindir}{os.pathsep}{os.environ['PATH']}",
        "SLEEP_LOG": str(log),
    }
    completed = subprocess.run(
        ["bash", "-c", script],
        env=environment,
        capture_output=True,
        text=True,
        check=False,
    )
    return completed, log


def _sleeps(log: pathlib.Path) -> list[str]:
    """Return the recorded ``sleep`` arguments, if the stub was called."""
    if not log.exists():
        return []
    return log.read_text(encoding="utf-8").splitlines()


@pytest.mark.parametrize(
    ("pr_number", "delay_minutes"),
    [
        ("167", "341"),
        ("167", "1000"),
        ("0", "1"),
        ("-1", "1"),
        ("not-a-number", "1"),
        ("167", "not-a-number"),
        ("167", "1.5"),
    ],
)
def test_invalid_inputs_are_refused_before_the_sleep(
    pr_number: str,
    delay_minutes: str,
    tmp_path: pathlib.Path,
) -> None:
    """Refuse a bad number or an over-cap delay without sleeping."""
    script = _run_block(DELAYED, DELAYED_JOB, VALIDATE_STEP)

    completed, log = _execute(
        script,
        {"PR_NUMBER": pr_number, "DELAY_MINUTES": delay_minutes},
        tmp_path,
    )

    assert completed.returncode != 0, completed.stdout
    assert _sleeps(log) == [], "a refused input must never reach the sleep"
    assert "::error::" in completed.stdout


def test_the_cap_allows_exactly_340_minutes(tmp_path: pathlib.Path) -> None:
    """Accept the documented maximum and convert it to seconds."""
    script = _run_block(DELAYED, DELAYED_JOB, VALIDATE_STEP)

    completed, log = _execute(
        script,
        {"PR_NUMBER": "167", "DELAY_MINUTES": "340"},
        tmp_path,
    )

    assert completed.returncode == 0, completed.stderr
    assert _sleeps(log) == ["20400"]


@pytest.mark.parametrize("variable", sorted(POLICY_VALUES))
def test_a_wrong_policy_value_fails_the_job(
    variable: str,
    tmp_path: pathlib.Path,
) -> None:
    """Fail the policy step when any reusable-workflow output is wrong."""
    script = _run_block(DRY_RUN, POLICY_JOB, POLICY_STEP)
    values = dict(POLICY_VALUES)
    values[variable] = "wrong"

    completed, _ = _execute(script, values, tmp_path)

    assert completed.returncode != 0, f"{variable} did not fail the step"
    assert "::error::" in completed.stdout


def test_the_correct_policy_values_pass(tmp_path: pathlib.Path) -> None:
    """Pass only when all three outputs report a non-publishing dry run."""
    script = _run_block(DRY_RUN, POLICY_JOB, POLICY_STEP)

    completed, _ = _execute(script, POLICY_VALUES, tmp_path)

    assert completed.returncode == 0, completed.stderr
    assert "::error::" not in completed.stdout


def _smoke_validation() -> str:
    """Return the smoke workflow's operator-input validation script."""
    return _run_block(SMOKE, SMOKE_JOB, SMOKE_VALIDATE_STEP)


def _assert_smoke_validation(
    variables: typ.Mapping[str, str],
    *,
    accepted: bool,
    tmp_path: pathlib.Path,
) -> None:
    """Run the smoke validation and assert its disposition."""
    completed, _ = _execute(_smoke_validation(), variables, tmp_path)
    if accepted:
        assert completed.returncode == 0, completed.stdout + completed.stderr
        assert "::error::" not in completed.stdout
    else:
        assert completed.returncode != 0, completed.stdout
        assert "::error::" in completed.stdout


@pytest.mark.parametrize(
    ("variable", "value", "accepted"),
    [
        ("SMOKE_PR_NUMBER", "", True),
        ("SMOKE_PR_NUMBER", "1", True),
        ("SMOKE_PR_NUMBER", "12345", True),
        ("SMOKE_PR_NUMBER", "0", False),
        ("SMOKE_PR_NUMBER", "-1", False),
        ("SMOKE_PR_NUMBER", "1.5", False),
        ("SMOKE_PR_NUMBER", "abc", False),
        ("SMOKE_PR_NUMBER", "1 2", False),
        ("EXPECTED_LABEL_PREFIX", "", True),
        ("EXPECTED_LABEL_PREFIX", "namespace-profile-", True),
        ("EXPECTED_LABEL_PREFIX", "a b", False),
        ("EXPECTED_LABEL_PREFIX", "x;y", False),
        ("EXPECTED_LABEL_PREFIX", "$(id)", False),
        ("EXPECTED_LABEL_PREFIX", "a/b", False),
    ],
)
def test_the_smoke_operator_input_validation(
    variable: str,
    value: str,
    accepted: bool,
    tmp_path: pathlib.Path,
) -> None:
    """Accept safe PR numbers and label prefixes and refuse everything else."""
    variables = {
        "SCENARIOS": "release-dry-run",
        "SMOKE_PR_NUMBER": "",
        "EXPECTED_LABEL_PREFIX": "",
    }
    variables[variable] = value

    _assert_smoke_validation(variables, accepted=accepted, tmp_path=tmp_path)


@pytest.mark.parametrize(
    ("scenarios", "pr_number", "accepted"),
    [
        ("release-dry-run", "", True),
        ("all", "", False),
        ("delayed-comment", "", False),
        ("all", "1", True),
        ("delayed-comment", "1", True),
    ],
)
def test_a_delayed_selection_requires_a_pull_request(
    scenarios: str,
    pr_number: str,
    accepted: bool,
    tmp_path: pathlib.Path,
) -> None:
    """Require a PR number for every selection that includes delayed-comment."""
    _assert_smoke_validation(
        {
            "SCENARIOS": scenarios,
            "SMOKE_PR_NUMBER": pr_number,
            "EXPECTED_LABEL_PREFIX": "",
        },
        accepted=accepted,
        tmp_path=tmp_path,
    )
