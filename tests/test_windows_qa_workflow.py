"""Windows pytest reports its result while the suite is being ported."""

from __future__ import annotations

from pathlib import Path

import yaml

WORKFLOW = Path(__file__).resolve().parents[1] / ".github" / "workflows" / "windows-qa.yml"


def _workflow() -> dict:
    return yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))


def test_windows_pytest_is_advisory_until_the_suite_passes() -> None:
    job = _workflow()["jobs"]["python"]
    step = next(s for s in job["steps"] if "-m pytest tests/" in s.get("run", ""))
    assert step["continue-on-error"] is True
    assert 'exit "$code"' in step["run"]
    assert job["outputs"]["pytest_outcome"] == "${{ steps." + step["id"] + ".outcome }}"


def test_the_issue_closes_only_when_the_python_job_passed() -> None:
    report = next(body for body in _workflow()["jobs"].values() if "PASSED" in body.get("env", {}))
    assert "needs.python.result == 'success'" in report["env"]["PASSED"]
    assert "needs.python.outputs.pytest_outcome == 'success'" in report["env"]["PASSED"]
    assert "python" in report["needs"]
