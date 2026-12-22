"""Regression tests for the remote release gate and cross-platform collection."""

import builtins
from pathlib import Path
from types import SimpleNamespace

import pytest
import yaml

WORKFLOWS = Path(__file__).resolve().parents[1] / ".github/workflows"


def test_remote_release_gate_runs_the_primary_binary_on_its_own_architecture():
    dry_run = yaml.safe_load((WORKFLOWS / "release-dry-run.yml").read_text())
    producer = yaml.safe_load((WORKFLOWS / "release-build.yml").read_text())
    jobs = dry_run["jobs"]
    remote = jobs["e2e-remote"]
    assert remote["needs"] == "build"
    runner = jobs["build"]["with"].get(
        "ragon_runner", producer[True]["workflow_call"]["inputs"]["ragon_runner"]["default"]
    )
    assert remote["runs-on"] == runner == "ubuntu-24.04-arm"
    steps = remote["steps"]
    downloads = [
        step["with"]["name"]
        for step in steps
        if "actions/download-artifact@" in step.get("uses", "")
    ]
    assert downloads == ["ragon-binaries"]
    commands = "\n".join(step.get("run", "") for step in steps)
    assert "dist/ragon-aarch64-unknown-linux-gnu.gz" in commands
    assert 'pip install -e ".[dev]" pytest' in commands
    assert "apparmor_parser -r" in commands
    assert "sysctl -w" not in commands


def test_remote_pairing_failures_fail_the_release_dry_run():
    jobs = yaml.safe_load((WORKFLOWS / "release-dry-run.yml").read_text())["jobs"]
    remote = jobs["e2e-remote"]
    assert remote["env"]["RAGON_E2E_REQUIRE"] == "1"
    assert not remote.get("continue-on-error")
    pairing = [step for step in remote["steps"] if "test_e2e_node_pair.py" in step.get("run", "")]
    assert len(pairing) == 1
    assert not pairing[0].get("continue-on-error")
    assert "e2e-remote" in jobs["report"]["needs"]
    assert "&& needs.e2e-remote.result == 'success'" in jobs["report"]["env"]["PASSED"]


def test_windows_collection_skips_the_remote_session_before_importing_pty_modules():
    source = Path(__file__).with_name("test_e2e_remote_session.py")
    real_import = builtins.__import__

    def windows_import(name, *args, **kwargs):
        if name == "os":
            return SimpleNamespace(name="nt")
        assert name not in {"fcntl", "pty", "termios"}, f"Windows attempted to import {name}"
        return real_import(name, *args, **kwargs)

    namespace = {"__builtins__": {**vars(builtins), "__import__": windows_import}}
    with pytest.raises(pytest.skip.Exception, match="requires a POSIX pseudo-terminal"):
        exec(compile(source.read_text(), str(source), "exec"), namespace)
