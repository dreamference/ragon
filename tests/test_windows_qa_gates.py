"""The daily Windows QA fails when its checks fail or are skipped (fake-tests audit row 52)."""

from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
QA = ROOT / ".github" / "workflows" / "windows-qa.yml"


def _jobs():
    return yaml.safe_load(QA.read_text())["jobs"]


def test_no_gating_step_swallows_its_failure():
    for name, job in _jobs().items():
        for step in job.get("steps", []):
            assert not step.get("continue-on-error"), (
                f"{name}: {step.get('name')} swallows failures"
            )


def test_a_skipped_desktop_e2e_fails_unless_waived_by_name():
    steps = {s.get("name"): s for s in _jobs()["desktop"]["steps"]}
    step = steps["End-to-end tests"]
    run = step["run"]
    assert "npm run e2e" in run
    assert "throw $note" in run and "E2E_SKIP_OK" in run
    # the skip path ends in a throw, not in an exit 0, unless the named waiver is set
    skip_path = run.split("$note = ", 1)[1]
    assert "exit 0" not in skip_path


def test_install_job_tests_the_checkout_install_script():
    job = _jobs()["install"]
    assert any(s.get("uses", "").startswith("actions/checkout@") for s in job["steps"])
    text = QA.read_text()
    assert "releases/latest/download/install.ps1" not in text
    assert 'Join-Path $env:GITHUB_WORKSPACE "install.ps1"' in text


def test_issue_closes_only_when_every_job_passed():
    for job in ("gate", "python", "desktop", "install", "launcher"):
        assert f"needs.{job}.result == 'success'" in QA.read_text()


def test_the_python_job_gates_on_the_suite_and_the_report_depends_on_it():
    jobs = _jobs()
    steps = {s.get("name"): s for s in jobs["python"]["steps"]}
    run = steps["Test suite"]["run"]
    assert "-m pytest tests/" in run
    assert "set -o pipefail" in run and "code=${PIPESTATUS[0]}" in run
    assert 'exit "$code"' in run
    report = next(j for j in jobs.values() if "PASSED" in str(j.get("env", {})))
    assert "python" in report["needs"]
    assert "needs.python.result == 'success'" in report["env"]["PASSED"]
