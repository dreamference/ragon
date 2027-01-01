"""The release build runs the real app-server bridge tests for real (tracker #159, #1201)."""

import os
import re
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = ROOT / ".github" / "workflows" / "release-build.yml"
STEP = "Bridge approval tests against the built ragon"
TELEGRAM = "real_app_server_command_approval_declined_stays_unrun_and_approved_runs"
SIGNAL = "group_reply_during_pending_command_approval_is_ignored_and_expires_declined"
ANSWERS = "an_answers_only_link_searches_and_answers_on_the_built_app_server"
SOURCES = {
    TELEGRAM: ROOT / "ragon-rs" / "chat" / "tests" / "telegram.rs",
    SIGNAL: ROOT / "ragon-rs" / "signal" / "src" / "serve.rs",
    ANSWERS: ROOT / "ragon-rs" / "web" / "tests" / "answers_real.rs",
}


def _steps(job: str = "ragon") -> list[dict[str, Any]]:
    steps = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"][job]["steps"]
    assert isinstance(steps, list)
    return steps


def _index(name: str) -> int:
    found = [i for i, step in enumerate(_steps()) if step.get("name") == name]
    assert len(found) == 1, f"expected one step named {name!r}, found {len(found)}"
    return found[0]


def test_the_step_runs_after_the_build_and_before_packaging_and_cannot_be_skipped() -> None:
    assert _index("Build ragon") < _index(STEP) < _index("Package")
    step = _steps()[_index(STEP)]
    assert "if" not in step and "continue-on-error" not in step


def test_the_gate_is_armed_in_this_step_and_not_for_every_crate() -> None:
    assert "RAGON_RELEASE_GATE=1" in _steps()[_index(STEP)]["run"]
    crates = [s for s in _steps("ragon-crates") if s.get("name") == "Test every ragon-rs crate"]
    assert len(crates) == 1 and "RAGON_RELEASE_GATE" not in str(crates)


@pytest.mark.parametrize("name", [TELEGRAM, SIGNAL, ANSWERS])
def test_the_named_test_exists_and_fails_without_a_ragon_under_the_gate(name: str) -> None:
    run = _steps()[_index(STEP)]["run"]
    assert re.search(rf"(?:\s|::){name}$", run, re.MULTILINE)
    source = SOURCES[name].read_text(encoding="utf-8")
    assert source.count(f"async fn {name}()") == 1
    assert re.search(
        r'assert!\([^;"]*!gate, "RAGON_RELEASE_GATE=1 but there is no built ragon', source
    )


def _run_step(tmp_path: Path, telegram: str, signal: str, answers: str, status: int = 0) -> int:
    """The step's own script against a stand-in cargo that prints the given result per crate."""
    cargo = tmp_path / ".cargo" / "bin" / "cargo"
    python = tmp_path / "bin" / "python"
    for tool, script in (
        (
            cargo,
            '[ "$RAGON_RELEASE_GATE" = 1 ] && [ -x "$RAGON_TEST_BIN" ] || exit 9\n'
            f'case "$*" in *ragon-chat*) echo "{telegram}";; *ragon-signal*) echo "{signal}";;'
            f' *) echo "{answers}";; esac\nexit {status}\n',
        ),
        (python, "echo /bin/sh\n"),
    ):
        tool.parent.mkdir(parents=True)
        tool.write_text("#!/bin/sh\n" + script)
        tool.chmod(0o755)
    (tmp_path / ".cache/dreamference/ragon-codex/src/codex-rs").mkdir(parents=True)
    env = {
        "HOME": str(tmp_path),
        "RUNNER_TEMP": str(tmp_path),
        "PATH": f"{python.parent}:{os.environ['PATH']}",
    }
    # GitHub runs a step without `shell:` as `bash -e`.
    script = _steps()[_index(STEP)]["run"]
    return subprocess.run(
        ["bash", "-e", "-c", script], env=env, capture_output=True, timeout=60
    ).returncode


@pytest.mark.skipif(sys.platform == "win32", reason="shell stand-ins for cargo and python")
def test_the_step_needs_exactly_one_passed_test_from_each_crate(tmp_path: Path) -> None:
    one = "test result: ok. 1 passed; 0 failed; 0 ignored"
    none = "test result: ok. 0 passed; 0 failed; 0 ignored"
    assert _run_step(tmp_path / "all", one, one, one) == 0
    assert _run_step(tmp_path / "no-telegram", none, one, one) != 0
    assert _run_step(tmp_path / "no-signal", one, none, one) != 0
    assert _run_step(tmp_path / "no-answers", one, one, none) != 0
    assert _run_step(tmp_path / "cargo-fails", one, one, one, status=101) != 0
