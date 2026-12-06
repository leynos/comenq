"""Contract for the dispatchable release dry run and its dry-run vetoes.

The dry-run caller must dispatch and must always ask the local reusable
release workflow for a non-publishing dry run. The reusable workflow must
refuse publishing and workflow-artefact upload on its own, so the veto does
not depend on the caller. Dependabot owns the shared-action pins, so only the
40-hex shape of each pin is asserted.

Run via ``make test-workflow-contracts``.
"""

from __future__ import annotations

import pathlib
import re
import typing as typ

import yaml

REPOSITORY_ROOT = pathlib.Path(__file__).resolve().parents[2]
WORKFLOWS = REPOSITORY_ROOT / ".github" / "workflows"
DRY_RUN = WORKFLOWS / "release-dry-run.yml"
RELEASE = WORKFLOWS / "release.yml"
SHA_RE = re.compile(r"^[0-9a-f]{40}$")
POLICY_JOB = "assert-dry-run-policy"
POLICY_VARIABLES = {
    "DRY_RUN": "true",
    "SHOULD_PUBLISH": "false",
    "SHOULD_UPLOAD_WORKFLOW_ARTIFACTS": "false",
}


def _document(path: pathlib.Path) -> dict[str, typ.Any]:
    """Return the parsed workflow document."""
    return yaml.safe_load(path.read_text(encoding="utf-8"))


def _on(document: dict[str, typ.Any]) -> dict[str, typ.Any]:
    """Return the ``on`` mapping, whatever key PyYAML produced."""
    return document.get(True, document.get("on")) or {}


def _uses_refs(document: dict[str, typ.Any]) -> list[str]:
    """Return every ``uses:`` value in the document's jobs."""

    def from_job(job: dict[str, typ.Any]) -> typ.Iterator[str]:
        """Yield the job-level and step-level ``uses:`` values of one job."""
        if "uses" in job:
            yield str(job["uses"])
        yield from (
            str(step["uses"]) for step in job.get("steps") or [] if "uses" in step
        )

    return [ref for job in (document.get("jobs") or {}).values() for ref in from_job(job)]


def test_the_dry_run_stays_dispatchable_and_pull_request_driven() -> None:
    """Add the manual trigger without losing the pull-request regression path."""
    on = _on(_document(DRY_RUN))
    assert set(on) == {"pull_request", "workflow_dispatch"}
    assert on["pull_request"]["types"] == [
        "opened",
        "synchronize",
        "reopened",
        "ready_for_review",
    ]


def test_the_correlation_input_is_optional() -> None:
    """Let a caller dispatch without a token."""
    dispatch = _on(_document(DRY_RUN))["workflow_dispatch"]
    correlation = dispatch["inputs"]["correlation_id"]
    assert correlation["required"] is False
    assert correlation["default"] == ""
    assert "inputs.correlation_id" in str(_document(DRY_RUN).get("run-name", ""))


def test_the_local_reusable_workflow_is_asked_for_a_dry_run() -> None:
    """Pass both explicit dry-run inputs to the local reusable workflow."""
    job = _document(DRY_RUN)["jobs"]["release"]
    assert job["uses"] == "./.github/workflows/release.yml"
    assert job["with"] == {"dry-run": True, "publish": False}


def test_the_policy_job_checks_all_three_outputs() -> None:
    """Assert the dry run through the reusable workflow's declared outputs."""
    job = _document(DRY_RUN)["jobs"][POLICY_JOB]
    assert "release" in str(job["needs"]).split()
    assert job["permissions"] == {}
    env = job.get("env") or {}
    outputs = {
        "DRY_RUN": "dry_run",
        "SHOULD_PUBLISH": "should_publish",
        "SHOULD_UPLOAD_WORKFLOW_ARTIFACTS": "should_upload_workflow_artifacts",
    }
    for variable, output in outputs.items():
        assert f"needs.release.outputs.{output}" in str(env[variable])
    run = "\n".join(str(step.get("run", "")) for step in job.get("steps") or [])
    for variable, expected in POLICY_VARIABLES.items():
        assert f'"${variable}" != "{expected}"' in run, variable


def _normalized(expression: typ.Any) -> str:
    """Return an expression with every run of whitespace collapsed."""
    return " ".join(str(expression).split())


def test_the_release_workflow_vetoes_publishing_on_a_dry_run() -> None:
    """Refuse publication through both the input and the metadata output."""
    condition = _normalized(_document(RELEASE)["jobs"]["release"]["if"])
    assert condition == (
        "${{ !inputs['dry-run'] && "
        "fromJSON(needs.metadata.outputs.should_publish) && "
        "!fromJSON(needs.metadata.outputs.dry_run) }}"
    ), condition


def test_the_release_workflow_vetoes_artefact_upload_on_a_dry_run() -> None:
    """Refuse upload through both the input and the metadata output."""
    steps = _document(RELEASE)["jobs"]["build-packages"]["steps"]
    upload = [step for step in steps if step.get("name") == "Upload artefacts"]
    assert len(upload) == 1
    condition = _normalized(upload[0]["if"])
    assert condition == (
        "${{ !inputs['dry-run'] && "
        "!fromJSON(needs.metadata.outputs.dry_run) && "
        "(fromJSON(needs.metadata.outputs.should_upload_workflow_artifacts) || "
        "fromJSON(needs.metadata.outputs.should_publish)) }}"
    ), condition


def test_the_release_triggers_and_concurrency_are_preserved() -> None:
    """Keep tag pushes and reusable calls as the release entry points."""
    document = _document(RELEASE)
    on = _on(document)
    assert set(on) == {"push", "workflow_call"}
    assert on["push"]["tags"] == ["v*.*.*"]
    assert document["concurrency"] == {
        "group": "release-${{ github.ref }}",
        "cancel-in-progress": False,
    }


def test_every_shared_action_pin_keeps_its_40_hex_shape() -> None:
    """Follow the Dependabot policy: assert the shape, never the SHA value."""
    refs = [
        ref
        for document in (_document(DRY_RUN), _document(RELEASE))
        for ref in _uses_refs(document)
        if ref.startswith("leynos/shared-actions/")
    ]
    assert refs, "the workflows must use the shared actions"
    for ref in refs:
        commit = ref.rsplit("@", 1)[-1]
        assert SHA_RE.fullmatch(commit), f"expected a 40-hex commit SHA, got {ref!r}"