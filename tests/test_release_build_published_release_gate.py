"""The release build runs the update tests against this build; a skip fails (tracker #6909)."""

import os
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

WORKFLOW = Path(__file__).resolve().parent.parent / ".github/workflows/release-build.yml"
# Each step: its tests, and how many of them pass.
STEPS = {
    "Go back with accounts after an update": (
        (
            "tests/test_node_rollback_with_accounts.py",
            "tests/test_update_rollback_table_forms.py",
        ),
        9,
    ),
}


def steps():
    return yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]["ragon"]["steps"]


def run_step(folder, name, summary, status=0):
    """The step's own script, with a `python` that says `summary` for the tests."""
    python = folder / "bin" / "python"
    python.parent.mkdir(parents=True)
    python.write_text(
        "#!/bin/sh\n"
        '[ "$1" = -c ] && { echo /bin/sh; exit 0; }\n'
        '[ "$RAGON_RELEASE_GATE" = 1 ] && [ -x "$RAGON_CANDIDATE_BIN" ] || exit 9\n'
        f'case "$*" in *"{" ".join(STEPS[name][0])}"*) echo "{summary}"; exit {status};; esac\nexit 9\n',
        encoding="utf-8",
    )
    python.chmod(0o755)
    (script,) = [step["run"] for step in steps() if step.get("name") == name]
    env = {"RUNNER_TEMP": str(folder), "PATH": f"{python.parent}:{os.environ['PATH']}"}
    command = ["bash", "-e", "-c", script]
    return subprocess.run(command, cwd=folder, env=env, capture_output=True, check=False).returncode


@pytest.mark.parametrize("name", STEPS)
def test_the_step_stands_between_build_and_package_and_cannot_be_skipped(name):
    names = [step.get("name") for step in steps()]
    assert names.index("Build ragon") < names.index(name) < names.index("Package")
    step = steps()[names.index(name)]
    assert "if" not in step and "continue-on-error" not in step


@pytest.mark.skipif(sys.platform == "win32", reason="runs a Linux release-build.yml shell step")
@pytest.mark.parametrize("name", STEPS)
def test_the_step_needs_every_case(tmp_path, name):
    cases = STEPS[name][1]
    good = f"{cases} passed in 90.10s"
    assert run_step(tmp_path / "all", name, good) == 0
    assert run_step(tmp_path / "skipped", name, f"{cases} skipped in 0.14s") != 0
    assert run_step(tmp_path / "fewer", name, f"{cases - 1} passed in 80.00s") != 0
    assert run_step(tmp_path / "failed", name, good, status=1) != 0


@pytest.mark.skipif(sys.platform == "win32", reason="runs a Linux release-build.yml shell step")
def test_a_warning_of_python_does_not_fail_the_step(tmp_path):
    """Python 3.12 warns when the cut-off update forks, and pytest counts that in its last line."""
    name = "Go back with accounts after an update"
    said = f"{STEPS[name][1]} passed, {{}} in 32.04s"
    assert run_step(tmp_path / "one", name, said.format("1 warning")) == 0
    assert run_step(tmp_path / "two", name, said.format("2 warnings")) == 0
    assert run_step(tmp_path / "error", name, said.format("1 error")) != 0
