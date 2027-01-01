"""The release build runs the Asian messenger cases for real (#6861).

A case that is skipped, missing or failed ends the build.
"""

import os
import re
import subprocess
import sys
from pathlib import Path

import pytest
from test_release_build_messenger_round_trip_gate import ROOT, _index, _steps

STEPS = {
    "Asian messenger round trips against the built ragon": (
        "tests/test_messenger_asia_round_trip.py",
        3,
    ),
}


@pytest.mark.parametrize("name", STEPS)
def test_the_step_runs_after_the_build_and_before_packaging_and_cannot_be_skipped(name) -> None:
    assert _index("Build ragon") < _index(name) < _index("Package")
    step = _steps()[_index(name)]
    assert "if" not in step and "continue-on-error" not in step


@pytest.mark.parametrize(("files", "cases"), STEPS.values())
def test_without_a_binary_all_cases_skip_and_fail_under_the_gate(files: str, cases: int) -> None:
    dropped = {"PYTEST_ADDOPTS", "RAGON_MESSENGER_BIN", "RAGON_RELEASE_GATE"}
    env = {name: value for name, value in os.environ.items() if name not in dropped}
    command = [sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", *files.split()]

    def last_line(**switches: str) -> tuple[int, str]:
        run = subprocess.run(
            command, cwd=ROOT, env=env | switches, capture_output=True, text=True, timeout=120
        )
        return run.returncode, run.stdout.strip().splitlines()[-1]

    assert last_line()[1].startswith(f"{cases} skipped")
    code, summary = last_line(RAGON_RELEASE_GATE="1")
    # A case whose fixture finds no binary is an error, the others are failures.
    assert code == 1
    assert sum(map(int, re.findall(r"(\d+) (?:failed|error)", summary))) == cases, summary
    assert "passed" not in summary and "skipped" not in summary


@pytest.mark.skipif(sys.platform == "win32", reason="a shell stand-in for python")
@pytest.mark.parametrize("name", STEPS)
def test_the_step_needs_all_cases_passed(tmp_path: Path, name: str) -> None:
    files, cases = STEPS[name]
    python = tmp_path / "python"
    (tmp_path / "bwrap").write_text("#!/bin/sh\n")
    (tmp_path / "bwrap").chmod(0o755)
    script = _steps()[_index(name)]["run"]
    env = {"RUNNER_TEMP": str(tmp_path), "PATH": f"{tmp_path}:/usr/bin:/bin"}
    for summary, status, passes in (
        (f"{cases} passed in 36.90s", 0, True),
        (f"{cases} passed in 36.90s", 1, False),
        (f"{cases} skipped in 0.14s", 0, False),
        (f"{cases - 1} passed, 1 xfailed in 2.00s", 0, False),
        (f"{cases - 1} passed, 1 skipped in 2.00s", 0, False),
    ):
        python.write_text(
            "#!/bin/sh\n"
            '[ "$1" = -c ] && { echo /bin/sh; exit 0; }\n'
            '[ "$RAGON_RELEASE_GATE" = 1 ] && [ -x "$RAGON_MESSENGER_BIN" ] || exit 9\n'
            f'case "$*" in *"{files}"*) echo "{summary}"; exit {status};; esac\nexit 9\n'
        )
        python.chmod(0o755)
        # GitHub runs a step without `shell:` as `bash -e`.
        done = subprocess.run(["bash", "-e", "-c", script], cwd=tmp_path, env=env, timeout=60)
        assert (done.returncode == 0) is passes, summary
