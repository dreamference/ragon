"""The daily Windows QA run cannot report green over a failing pytest suite.

The report job closes the "Windows QA failing" issue when every needed job succeeded, so a test
step that is allowed to fail (`continue-on-error`) turns a red Windows suite into a green day.
"""

from __future__ import annotations

import ast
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


def test_every_job_that_tests_something_is_needed_by_the_issue() -> None:
    """A job outside `needs` can be red while the run closes the issue."""
    jobs = _workflow()["jobs"]
    report = next(body for body in jobs.values() if "PASSED" in body.get("env", {}))
    tested = {name for name, body in jobs.items() if body is not report}
    assert "box-proofs" in tested
    assert set(report["needs"]) == tested
    for name in tested:
        assert f"needs.{name}.result == 'success'" in report["env"]["PASSED"], name


def test_the_box_proofs_build_the_launcher_in_the_export() -> None:
    steps = {step.get("name"): step for step in _workflow()["jobs"]["box-proofs"]["steps"]}
    export = steps["Export"]["run"]
    assert "prepare_source" in export and "RAGON_EXPORT" in export
    build = steps["Build the launcher's tests"]["run"]
    assert "Set-Location $env:RAGON_EXPORT" in build
    assert "exit $LASTEXITCODE" in build


def test_no_test_file_needs_a_unix_module_to_be_collected() -> None:
    """One such import is a collection error on Windows, and pytest then runs no test at all (tracker #2669)."""
    unix = {"crypt", "fcntl", "grp", "pty", "pwd", "resource", "syslog", "termios", "tty"}
    found = []
    for path in sorted(Path(__file__).parent.rglob("test_*.py")):
        for node in ast.parse(path.read_text(encoding="utf-8")).body:
            told = "" if isinstance(node, (ast.FunctionDef, ast.ClassDef)) else ast.dump(node)
            if "allow_module_level" in told or "importorskip" in told:
                break  # the rest of the file is not read on Windows
            names = [one.name for one in node.names] if isinstance(node, ast.Import) else []
            names += [node.module or ""] if isinstance(node, ast.ImportFrom) else []
            found += [f"{path.name}:{node.lineno} {name}" for name in names if name in unix]
    assert not found, f"use pytest.importorskip: {found}"
