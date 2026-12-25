"""A check of the release's first job that breaks stops a release only when it is live (bug #2905).

The steps' own bash, taken from release.yml, runs over a script that crashes before or while it
checks: in shadow mode (also when the mode is empty or unset) the run goes on with a warning, and in
live mode it stops.
"""

import os
import subprocess
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
SCRIPTS = ("release_workflow_files.py", "release_asset_plan.py")
# What stands in the script's place; None is no file at all.
CRASHES = {
    "exception": "raise TypeError('broken')\n",
    "import error": "import no_such_module_of_ours\n",
    "syntax error": "def broken(:\n",
    "exit 2": "raise SystemExit(2)\n",
    "missing file": None,
}


def _run(folder: Path, script: str, text: str | None, mode: str | None):
    workflow = yaml.safe_load((ROOT / ".github/workflows/release.yml").read_text())
    steps = workflow["jobs"]["validate"]["steps"]
    commands = [step["run"] for step in steps if f"scripts/{script}" in step.get("run", "")]
    assert len(commands) == 1, f"validate runs {script} in {len(commands)} steps"
    (folder / "scripts").mkdir()
    if text is not None:
        (folder / "scripts" / script).write_text(text)
    env = {name: value for name, value in os.environ.items() if name != "MODE"}
    env |= {"DEFAULT_BRANCH": "main", "VERSION": "0.9.99", "SKIP_RELEASE_NOTES": "false"}
    if mode is not None:
        env["MODE"] = mode
    return subprocess.run(
        ["bash", "-e", "-o", "pipefail", "-c", commands[0]],
        cwd=folder,
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )


@pytest.mark.xfail(strict=True, reason="bug #2905: a crash in shadow mode stops the release run")
@pytest.mark.parametrize("mode", ["shadow", "", None], ids=["shadow", "empty", "unset"])
@pytest.mark.parametrize("crash", CRASHES)
@pytest.mark.parametrize("script", SCRIPTS)
def test_a_crash_in_shadow_is_a_warning(tmp_path: Path, script: str, crash: str, mode: str | None):
    done = _run(tmp_path, script, CRASHES[crash], mode)
    assert done.returncode == 0, done.stdout + done.stderr
    assert done.stdout.count("::warning::") == 1 and "::error::" not in done.stdout


@pytest.mark.parametrize("crash", CRASHES)
@pytest.mark.parametrize("script", SCRIPTS)
def test_a_crash_in_live_stops_the_run(tmp_path: Path, script: str, crash: str):
    done = _run(tmp_path, script, CRASHES[crash], "live")
    assert done.returncode != 0, done.stdout + done.stderr
    assert "live would have stopped it" not in done.stdout


@pytest.mark.parametrize("script", SCRIPTS)
def test_what_live_refuses_stops_the_run(tmp_path: Path, script: str):
    done = _run(tmp_path, script, "print('::error::refused')\nraise SystemExit(1)\n", "live")
    assert done.returncode == 1
    assert done.stdout == "::error::refused\n"


@pytest.mark.parametrize("mode", ["shadow", "live", "off"])
@pytest.mark.parametrize("script", SCRIPTS)
def test_a_check_that_passes_says_nothing_more(tmp_path: Path, script: str, mode: str):
    done = _run(tmp_path, script, "print('fine')\n", mode)
    assert (done.returncode, done.stdout) == (0, "fine\n")
