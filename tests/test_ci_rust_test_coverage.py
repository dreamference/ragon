"""Which Rust tests a hosted workflow runs, without cargo (bugs #2510 and #2566, test gap #295)."""

from __future__ import annotations

import os
import subprocess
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


# What `cargo test` says of the three crates' tests that are ignored and still run.
RUN_ANYWAY = [
    "test lock_holder_process ... ignored, started by a_second_process_waits_for_the_lock",
    "test scheduled_cron_edits_its_worktree_through_the_real_app_server ... ignored, requires a built ragon",
    "test windows_service_registration_records_one_run ... ignored, registers a Windows service",
]


@pytest.mark.parametrize(
    "extra, cargo_exit, passes",
    [
        ([], 0, True),
        (["test a_scheduled_run_can_be_undone ... ignored, Undo is not available on Windows"], 0, False),
        (["test src/lib.rs - store (line 3) ... ignored"], 0, False),
        ([], 101, False),
    ],
)
def test_windows_scheduled_automations_step_fails_on_a_skipped_test(tmp_path, extra, cargo_exit, passes):
    """Test gap #295: the step's own script, with a stand-in `cargo`, is red when a test is skipped."""
    [step] = [s for s in steps("windows.yml") if s.get("name") == "Test scheduled automations"]
    (tmp_path / "ragon-rs").mkdir()
    (tmp_path / "ragon-rs" / "Cargo.toml").write_text("launcher\n", encoding="utf-8")
    said = tmp_path / "said"
    said.write_text("".join(f"{line}\n" for line in ["test a_test ... ok", *RUN_ANYWAY, *extra]))
    cargo = tmp_path / "bin" / "cargo"
    cargo.parent.mkdir()
    cargo.write_text(f'#!/bin/sh\necho "$*" >> asked\ncat said\nexit {cargo_exit}\n')
    cargo.chmod(0o755)
    env = {**os.environ, "PATH": f"{cargo.parent}{os.pathsep}{os.environ['PATH']}"}

    done = subprocess.run(["bash", "-c", step["run"]], cwd=tmp_path, env=env, capture_output=True, text=True)

    assert (done.returncode == 0) is passes, done.stdout + done.stderr
    assert (tmp_path / "ragon-rs" / "Cargo.toml").read_text(encoding="utf-8") == "launcher\n"
    asked = (tmp_path / "asked").read_text(encoding="utf-8")
    for crate in ["automations", "automations-runner", "automations-sched"][: 3 if cargo_exit == 0 else 1]:
        assert f"ragon-rs/{crate}/Cargo.toml" in asked
