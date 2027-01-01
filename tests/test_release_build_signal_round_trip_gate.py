"""The release build runs Signal's round trip for real; a skip there is a failure (tracker #6859)."""

import subprocess
import sys
from pathlib import Path

import pytest
from test_release_build_messenger_round_trip_gate import _index, _steps

STEP = "Signal from its setup to the answer against the built ragon"
CASES = "tests/test_messenger_signal_round_trip.py"


def test_the_step_runs_after_the_build_and_before_packaging_and_cannot_be_skipped() -> None:
    assert _index("Build ragon") < _index(STEP) < _index("Package")
    step = _steps()[_index(STEP)]
    assert "if" not in step and "continue-on-error" not in step


@pytest.mark.skipif(sys.platform == "win32", reason="a shell stand-in for python")
@pytest.mark.parametrize(
    ("summary", "status", "passes"),
    [
        ("4 passed in 36.90s", 0, True),
        ("4 passed in 36.90s", 1, False),
        ("4 skipped in 0.14s", 0, False),
        ("3 passed, 1 skipped in 2.00s", 0, False),
    ],
)
def test_the_step_needs_all_cases_passed(
    tmp_path: Path, summary: str, status: int, passes: bool
) -> None:
    python = tmp_path / "bin" / "python"
    python.parent.mkdir()
    python.write_text(
        "#!/bin/sh\n"
        '[ "$1" = -c ] && { echo /bin/sh; exit 0; }\n'
        '[ "$RAGON_RELEASE_GATE" = 1 ] && [ -x "$RAGON_MESSENGER_BIN" ] || exit 9\n'
        f'case "$*" in *"{CASES}"*) echo "{summary}"; exit {status};; esac\nexit 9\n'
    )
    python.chmod(0o755)
    env = {"RUNNER_TEMP": str(tmp_path), "PATH": f"{python.parent}:/usr/bin:/bin"}
    script = _steps()[_index(STEP)]["run"]
    # GitHub runs a step without `shell:` as `bash -e`.
    done = subprocess.run(["bash", "-e", "-c", script], cwd=tmp_path, env=env, timeout=60)
    assert (done.returncode == 0) is passes
