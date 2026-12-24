"""The release build runs the live sync test against the ragon it built (tracker #1230)."""

import os
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = ROOT / ".github" / "workflows" / "release-build.yml"
SOURCE = ROOT / "ragon-rs" / "sync" / "tests" / "live.rs"
STEP = "Live sync against the built ragon"
NAME = "live_host_and_real_app_server_with_mock_model_stream_turns_and_answer_approvals"


def _steps() -> list[dict[str, Any]]:
    steps = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]["ragon"]["steps"]
    assert isinstance(steps, list)
    return steps


def _index(name: str) -> int:
    found = [i for i, step in enumerate(_steps()) if step.get("name") == name]
    assert len(found) == 1, f"expected one step named {name!r}, found {len(found)}"
    return found[0]


def test_the_step_runs_the_named_test_after_the_build_and_cannot_be_skipped() -> None:
    assert _index("Build ragon") < _index(STEP) < _index("Package")
    step = _steps()[_index(STEP)]
    assert "if" not in step and "continue-on-error" not in step
    assert f"-p ragon-sync --test live \\\n  real_app_server::{NAME} -- --exact" in step["run"]
    module = SOURCE.read_text(encoding="utf-8").split("\nmod real_app_server {", 1)[1]
    assert module.count(f"async fn {NAME}()") == 1


def _run_step(tmp_path: Path, result: str, status: int = 0, binary: str = "/bin/sh") -> int:
    """The step's own script against a stand-in cargo that prints the given result."""
    cargo = tmp_path / ".cargo" / "bin" / "cargo"
    python = tmp_path / "bin" / "python"
    gate = '[ "$RAGON_RELEASE_GATE" = 1 ] && [ -x "$RAGON_BIN" ] || exit 9\n'
    for tool, script in (
        (cargo, f'{gate}echo "{result}"\nexit {status}\n'),
        (python, f"echo {binary}\n"),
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
def test_the_step_needs_a_built_ragon_and_exactly_one_passed_test(tmp_path: Path) -> None:
    one = "test result: ok. 1 passed; 0 failed; 0 ignored"
    none = "test result: ok. 0 passed; 0 failed; 0 ignored"
    assert _run_step(tmp_path / "one", one) == 0
    assert _run_step(tmp_path / "none", none) != 0
    assert _run_step(tmp_path / "cargo-fails", one, status=101) != 0
    assert _run_step(tmp_path / "no-binary", one, binary="/nonexistent") != 0
