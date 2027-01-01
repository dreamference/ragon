"""The release build runs the messenger round trip for real; a skip there is a failure (tracker #1237)."""

import os
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = ROOT / ".github" / "workflows" / "release-build.yml"
STEP = "Messenger round trip against the built ragon"
ROUND_TRIP = "tests/test_messenger_round_trip.py"
BOUND = "tests/test_messenger_bound_round_trip.py"
# Where the crate tests of the same job leave the supervisor.
SUPERVISOR = ".cache/dreamference/ragon-codex/target/release/ragon-supervisor"


def _steps() -> list[dict[str, Any]]:
    steps = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]["ragon"]["steps"]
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


def _round_trip(**switches: str) -> str:
    """The last line of the round-trip file's own run, with no built ragon named."""
    env = {
        k: v for k, v in os.environ.items() if k not in {"PYTEST_ADDOPTS", "RAGON_MESSENGER_BIN"}
    }
    env.pop("RAGON_RELEASE_GATE", None)
    run = subprocess.run(
        [sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", ROUND_TRIP, BOUND],
        cwd=ROOT,
        env={**env, **switches},
        capture_output=True,
        text=True,
        timeout=120,
    )
    return run.stdout.strip().splitlines()[-1]


def test_without_a_binary_all_cases_skip_and_fail_under_the_gate() -> None:
    assert _round_trip().startswith("7 skipped")
    assert _round_trip(RAGON_RELEASE_GATE="1").startswith("7 failed")


def _run_step(
    tmp_path: Path, summary: str, status: int = 0, binary: str = "/bin/sh", supervised: bool = True
) -> int:
    """The step's own script against a stand-in python that prints the given pytest summary."""
    python = tmp_path / "bin" / "python"
    python.parent.mkdir(parents=True)
    python.write_text(
        "#!/bin/sh\n"
        f'[ "$1" = -c ] && {{ echo {binary}; exit 0; }}\n'
        '[ "$RAGON_RELEASE_GATE" = 1 ] && [ -x "$RAGON_MESSENGER_BIN" ] && [ -x "$RAGON_SUPERVISOR_BIN" ] || exit 9\n'
        f'case "$*" in *"{ROUND_TRIP} {BOUND}"*) echo "{summary}"; exit {status};; esac\nexit 9\n'
    )
    python.chmod(0o755)
    supervisor = tmp_path / SUPERVISOR
    supervisor.parent.mkdir(parents=True)
    if supervised:
        supervisor.write_text("#!/bin/sh\n")
        supervisor.chmod(0o755)
    env = {
        "RUNNER_TEMP": str(tmp_path),
        "HOME": str(tmp_path),
        "PATH": f"{python.parent}:{os.environ['PATH']}",
    }
    # GitHub runs a step without `shell:` as `bash -e`.
    script = _steps()[_index(STEP)]["run"]
    return subprocess.run(
        ["bash", "-e", "-c", script], cwd=tmp_path, env=env, capture_output=True, timeout=60
    ).returncode


@pytest.mark.skipif(sys.platform == "win32", reason="a shell stand-in for python")
def test_the_step_needs_all_cases_passed(tmp_path: Path) -> None:
    assert _run_step(tmp_path / "all", "7 passed in 36.90s") == 0
    assert _run_step(tmp_path / "skipped", "7 skipped in 0.14s") != 0
    assert _run_step(tmp_path / "one-skipped", "6 passed, 1 skipped in 2.00s") != 0
    assert _run_step(tmp_path / "failed", "7 failed in 3.00s", status=1) != 0
    assert _run_step(tmp_path / "crash", "7 passed in 36.90s", status=1) != 0
    assert _run_step(tmp_path / "no-binary", "7 passed in 36.90s", binary="/nonexistent") != 0
    assert _run_step(tmp_path / "unsupervised", "7 passed in 36.90s", supervised=False) != 0
