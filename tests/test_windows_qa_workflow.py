"""The daily Windows QA run cannot report green over a failing pytest suite.

The report job closes the "Windows QA failing" issue when every needed job succeeded, so a test
step that is allowed to fail (`continue-on-error`) turns a red Windows suite into a green day.
"""

from __future__ import annotations

from pathlib import Path

import yaml

WORKFLOW = Path(__file__).resolve().parents[1] / ".github" / "workflows" / "windows-qa.yml"


def _workflow() -> dict:
    return yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))


def test_a_failing_pytest_step_fails_its_job() -> None:
    jobs = _workflow()["jobs"]
    steps = [
        (job, step)
        for job, body in jobs.items()
        for step in body.get("steps", [])
        if "pytest" in str(step.get("run", ""))
    ]
    assert steps, "windows-qa.yml runs no pytest step"
    for job, step in steps:
        assert step.get("continue-on-error") in (None, False), (
            f"{job}/{step.get('name')}: pytest may fail without failing the job"
        )
        assert "not gating" not in str(step.get("run", "")), (
            f"{job}/{step.get('name')}: the summary still says the suite is not gating"
        )


def test_the_issue_closes_only_when_the_python_job_passed() -> None:
    report = next(body for body in _workflow()["jobs"].values() if "PASSED" in body.get("env", {}))
    assert "needs.python.result == 'success'" in report["env"]["PASSED"]
    assert "python" in report["needs"]
