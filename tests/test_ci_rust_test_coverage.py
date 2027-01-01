"""Which Rust tests a hosted workflow runs: read, never run (bugs #2510 and #2566)."""

from __future__ import annotations

from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github" / "workflows"


def steps(name: str) -> list[dict]:
    data = yaml.safe_load((WORKFLOWS / name).read_text(encoding="utf-8"))
    return [step for job in data["jobs"].values() for step in job.get("steps", [])]


def test_windows_runs_the_lib_unit_tests_of_the_supervisor():
    """Bug #2510: the workflow ran the supervisor's drills only; its unit tests ran in the dry run."""
    launcher = [s for s in steps("windows.yml") if s.get("name") == "Launcher tests"]
    assert launcher, "windows.yml has no 'Launcher tests' step"
    lines = [line.strip() for line in launcher[0]["run"].splitlines()]
    assert any(
        line.startswith("cargo test") and "-p ragon-supervisor" in line and "--lib" in line
        for line in lines
    ), "no cargo test -p ragon-supervisor --lib in the step"


def test_windows_runs_the_native_stop_of_an_advisor_that_reads_nothing():
    """The file is empty on every other system, and a run of no test exits 0: the count is checked."""
    source = ROOT / "ragon-rs" / "supervisor" / "tests" / "advisor_stage_windows.rs"
    text = source.read_text(encoding="utf-8")
    assert "#![cfg(windows)]" in text
    tests = text.count("#[test]")
    found = [s for s in steps("windows.yml") if "--test advisor_stage_windows" in s.get("run", "")]
    assert len(found) == 1, "one step of windows.yml runs advisor_stage_windows.rs"
    assert found[0].get("if") == "${{ !cancelled() }}" and not found[0].get("continue-on-error")
    run = found[0]["run"]
    assert "cargo test --release -p ragon-supervisor --test advisor_stage_windows 2>&1" in run
    assert "if ($code -ne 0) { exit $code }" in run
    assert f'-match "^test result: ok\\. {tests} passed")) {{ throw' in run


def test_the_windows_supervisor_drills_have_time_for_a_slow_machine():
    """The job was stopped at 30 minutes with every drill green: its first step alone took 22."""
    data = yaml.safe_load((WORKFLOWS / "windows.yml").read_text(encoding="utf-8"))
    assert data["jobs"]["supervisor-drills"]["timeout-minutes"] >= 60


@pytest.mark.xfail(strict=True, reason="bug #4771: no workflow asks the supervised bridges")
def test_windows_asks_both_supervised_bridges_for_their_health():
    """The crates' tests start no bridge under the supervisor: its arguments and the bridge's can part."""
    found = [s for s in steps("windows.yml") if "supervised-bridges-proof.py" in s.get("run", "")]
    assert len(found) == 1, "one step of windows.yml runs supervised-bridges-proof.py"
    assert not found[0].get("continue-on-error")
    lines = [line.strip() for line in found[0]["run"].splitlines()]
    built = next(i for i, line in enumerate(lines) if line.startswith("cargo build --release"))
    assert {"ragon-signal", "ragon-supervisor", "ragon-standin-engine"} <= set(lines[built].split())
    asked = next(i for i, line in enumerate(lines) if "supervised-bridges-proof.py" in line)
    for at in (built, asked):
        assert lines[at + 1] == "if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }"
