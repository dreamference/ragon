"""The release build runs the phone's approvals, stop and groups for real; a skip there is a failure."""

import os
import subprocess
import sys

import pytest
import test_release_build_messenger_round_trip_gate as gate

STEP = "Messenger approvals, stop and groups against the built ragon"
FILES = [
    "tests/test_messenger_approvals.py",
    "tests/test_messenger_stop.py",
    "tests/test_messenger_topics_and_groups.py",
]


def test_the_step_runs_after_the_build_and_before_packaging_and_cannot_be_skipped():
    assert gate._index("Build ragon") < gate._index(STEP) < gate._index("Package")
    step = gate._steps()[gate._index(STEP)]
    assert "if" not in step and "continue-on-error" not in step


@pytest.mark.parametrize(
    ("switches", "end"), [({}, "25 skipped"), ({"RAGON_RELEASE_GATE": "1"}, "22 failed, 3 errors")]
)
def test_without_a_binary_all_cases_skip_and_fail_under_the_gate(switches, end):
    hidden = {"PYTEST_ADDOPTS", "RAGON_MESSENGER_BIN", "RAGON_RELEASE_GATE"}
    env = {name: value for name, value in os.environ.items() if name not in hidden}
    command = [sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", *FILES]
    run = subprocess.run(
        command, cwd=gate.ROOT, env=env | switches, capture_output=True, text=True, timeout=120
    )
    assert run.stdout.strip().splitlines()[-1].startswith(end), run.stdout[-2000:]


@pytest.mark.skipif(sys.platform == "win32", reason="a shell stand-in for python")
@pytest.mark.parametrize(
    ("summary", "status", "passes"),
    [
        ("25 passed in 99.90s", 0, True),
        ("25 skipped in 0.14s", 0, False),
        ("24 passed, 1 skipped in 2.00s", 0, False),
        ("25 passed in 99.90s", 1, False),
    ],
)
def test_the_step_needs_all_cases_passed(tmp_path, summary, status, passes):
    python = tmp_path / "python"
    python.write_text(
        "#!/bin/sh\n"
        '[ "$1" = -c ] && { echo /bin/sh; exit 0; }\n'
        '[ "$RAGON_RELEASE_GATE" = 1 ] && [ -x "$RAGON_MESSENGER_BIN" ] || exit 9\n'
        f'case "$*" in *"{" ".join(FILES)}"*) echo "{summary}"; exit {status};; esac\nexit 9\n'
    )
    python.chmod(0o755)
    env = {"RUNNER_TEMP": str(tmp_path), "PATH": f"{tmp_path}:{os.environ['PATH']}"}
    script = gate._steps()[gate._index(STEP)]["run"]
    # GitHub runs a step without `shell:` as `bash -e`.
    run = subprocess.run(["bash", "-e", "-c", script], cwd=tmp_path, env=env, timeout=60)
    assert (run.returncode == 0) is passes
