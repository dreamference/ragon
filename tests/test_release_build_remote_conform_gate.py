"""Audit row 137 (#34): release-build runs remote conform and remote control with 0 skipped."""

from pathlib import Path

import pytest
import remote_conform
import test_remote_control_t15 as t15
import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = ROOT / ".github" / "workflows" / "release-build.yml"
STEP_NAME = "Test remote control against the built ragon"


def _remote_step() -> dict:
    data = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
    steps = data["jobs"]["ragon"]["steps"]
    build_idx = next(i for i, step in enumerate(steps) if step.get("name") == "Build ragon")
    remote_idx = next(i for i, step in enumerate(steps) if step.get("name") == STEP_NAME)
    assert remote_idx > build_idx
    return steps[remote_idx]


def test_release_build_runs_remote_conform_and_control_with_zero_skips_enforced() -> None:
    step = _remote_step()
    env = step.get("env", {})
    assert env.get("RAGON_REQUIRE_CONFORM") == "1"
    assert env.get("RAGON_REQUIRE_RELAY_FORWARD") == "1"
    assert env.get("RAGON_CONFORM_HERMETIC_PRIMARY") == "1"
    run_script = step["run"]
    assert 'export RAGON_BIN="$bin/ragon" RAGON_CONFORM_RAGON="$bin/ragon"' in run_script
    assert 'export RAGON_TEST_EXEC_REGISTRY_BINARY="$bin/ragon"' in run_script
    assert 'test -x "$RAGON_CONFORM_RAGON"' in run_script
    assert "tests/test_remote_conform_t*.py" in run_script
    assert "tests/test_remote_control_t15.py" in run_script
    assert "tests/test_remote_control_box_proof.py" in run_script
    assert "tests/test_model_gate_exec_registry.py" in run_script
    assert "tests/test_exec_server_sign_in.py" in run_script
    assert '--junitxml="$junit"' in run_script
    assert "junit_counts(Path(sys.argv[1]))" in run_script
    assert "if tests == 0 or skipped or bad:" in run_script


def test_conform_and_t15_fail_closed_under_require_flags(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv("RAGON_CONFORM_RAGON", raising=False)
    monkeypatch.delenv("RAGON_BIN", raising=False)
    monkeypatch.setenv("RAGON_REQUIRE_CONFORM", "1")
    with pytest.raises(pytest.fail.Exception, match="RAGON_CONFORM_RAGON names no binary"):
        remote_conform.binary("ragon")
    with pytest.raises(pytest.fail.Exception, match="names no ragon with relay-forward"):
        t15.require_ragon_binary()


def test_real_binary_t15_tests_carry_installed_binary_marker() -> None:
    for fn in (
        t15.test_t15_a_host_through_the_ragon_relay_forward_binary,
        t15.test_t15_real_ragon_attach_check_and_remote_watch_against_primary,
    ):
        marks = {mark.name for mark in getattr(fn, "pytestmark", [])}
        assert "installed_binary" in marks, fn.__name__
