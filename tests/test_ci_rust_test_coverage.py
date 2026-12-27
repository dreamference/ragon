"""Which Rust tests a hosted workflow runs: read, never run (bugs #2510 and #2566)."""

from __future__ import annotations

from pathlib import Path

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
