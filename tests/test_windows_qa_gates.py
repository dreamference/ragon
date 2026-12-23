"""The daily Windows QA fails when its checks fail or are skipped (fake-tests audit row 52)."""

import importlib.util
import sys
from pathlib import Path

import pytest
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


def _box_proofs():
    spec = importlib.util.spec_from_file_location(
        "box_proofs", ROOT / "scripts" / "qa" / "box_proofs.py"
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


# A stand-in for cargo that prints what libtest prints; the exit codes are libtest's own: a name
# that matches nothing, or that is only listed as ignored, exits 0.
FAKE_CARGO = """
import sys
name = sys.argv[-1]
assert sys.argv[1:] == ["test", "--release", "-p", "ragon-launcher", "--lib", "--", "--ignored", "--exact", name]
mode = {mode!r}
counts = {{"ok": (1, 0, 0), "red": (0, 1, 0), "skipped": (0, 0, 1), "missing": (0, 0, 0)}}.get(mode)
if mode == "broken":
    sys.exit("error: could not compile")
word = {{"ok": "ok", "red": "FAILED", "skipped": "ignored, needs a box"}}.get(mode)
if word:
    print("test " + name + " ... " + word)
total = "FAILED" if mode == "red" else "ok"
print("test result: %s. %d passed; %d failed; %d ignored; 0 measured; 900 filtered out" % (total, *counts))
sys.exit(101 if mode == "red" else 0)
"""


@pytest.mark.parametrize(
    "mode, says",
    [("skipped", "skipped"), ("missing", "missing"), ("red", "red"), ("broken", "no test result")],
)
def test_a_box_proof_that_did_not_run_and_pass_is_an_error(tmp_path, capsys, mode, says):
    fake = tmp_path / "cargo.py"
    fake.write_text(FAKE_CARGO.format(mode=mode))
    proofs = _box_proofs()
    with pytest.raises(proofs.ProofFailed, match=says):
        proofs.run_named(proofs.LAN_DISCOVERY, tmp_path, (sys.executable, str(fake)))
    assert f"error: box proof {proofs.LAN_DISCOVERY}: {says}" in capsys.readouterr().out


def test_a_box_proof_that_ran_and_passed_is_accepted(tmp_path):
    fake = tmp_path / "cargo.py"
    fake.write_text(FAKE_CARGO.format(mode="ok"))
    proofs = _box_proofs()
    proofs.run_named(proofs.LAN_DISCOVERY, tmp_path, (sys.executable, str(fake)))


def test_the_box_proofs_run_on_a_throwaway_runner_and_gate_the_report():
    jobs = _jobs()
    job = jobs["box-proofs"]
    # They install and remove a real service: never the self-hosted runner, whatever the input says.
    assert job["runs-on"] == "windows-2025"
    assert [s for s in job["steps"] if s.get("run") == "python scripts/qa/box_proofs.py windows"]
    # No step may be passed over: a skipped step leaves its job green.
    assert not [s for s in job["steps"] if "if" in s]
    report = next(j for j in jobs.values() if "PASSED" in str(j.get("env", {})))
    assert "box-proofs" in report["needs"]
    assert "needs.box-proofs.result == 'success'" in report["env"]["PASSED"]
