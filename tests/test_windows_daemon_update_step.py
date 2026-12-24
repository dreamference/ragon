"""The step 'Daemon updates through the primary' of windows.yml (trackers #1623 and #1624).

It runs tests/test_daemon_update.py as another user. Here the program that user starts runs as the step
writes it, in an empty environment and with only the packages the step installs; the built `ragon` is
a stand-in that answers as Codex does.
"""

import os
import re
import subprocess
import sys
from pathlib import Path

import pytest
import yaml
from test_daemon_update import UNSUPPORTED
from test_release_dry_run import RUNTIME_IMPORTS

ROOT = Path(__file__).resolve().parent.parent
STEP = "Daemon updates through the primary"

STAND_IN = f"""#!{sys.executable}
import json, sys
if sys.argv[1:] == ["app-server", "daemon", "update"]:
    sys.stderr.buffer.write("\N{WARNING SIGN} not a letter of the system's code page".encode())
    print(json.dumps({{"status": "unsupported", "message": {UNSUPPORTED!r}}}))
"""
ONLY_INSTALLED = """
import importlib.abc, sys

class Missing(importlib.abc.MetaPathFinder):
    def find_spec(self, name, path=None, target=None):
        if name.partition(".")[0] in {blocked!r}:
            raise ModuleNotFoundError("the step does not install " + name, name=name)

sys.meta_path.insert(0, Missing())
"""


def step() -> str:
    jobs = yaml.safe_load((ROOT / ".github/workflows/windows.yml").read_text("utf-8"))["jobs"]
    steps = [step for job in jobs.values() for step in job.get("steps", [])]
    found = [step["run"] for step in steps if step.get("name") == STEP]
    assert len(found) == 1
    return found[0]


def installed(run: str) -> set[str]:
    """The distributions the step's pip lines name; the package comes without its dependencies."""
    lines = re.findall(r"-m pip install (.*)", run)
    assert [line for line in lines if re.search(r"-e\s", line)] == ["-q --no-deps -e ."]
    names = set()
    for file in re.findall(r"-r (\S+)", "\n".join(lines)):
        names |= set(re.findall(r"^([A-Za-z0-9_.-]+)==", (ROOT / file).read_text("utf-8"), re.M))
    return names


@pytest.mark.skipif(sys.platform == "win32", reason="the stand-in is a script with a #! line")
def test_the_other_user_runs_the_tests_with_the_steps_settings_and_packages(tmp_path):
    run = step()
    blocked = {module for name, module in RUNTIME_IMPORTS.items() if name not in installed(run)}
    assert "sqlite_vec" in blocked
    (tmp_path / "sitecustomize.py").write_text(ONLY_INSTALLED.format(blocked=blocked))
    ragon = tmp_path / "ragon/ragon.exe"
    ragon.parent.mkdir()
    ragon.write_text(STAND_IN)
    ragon.chmod(0o755)

    lines = re.search(r"@\(\n(.*?)\n\s*\) \| Set-Content -Encoding ascii \$start\n", run, re.S)
    assert lines, "the step writes no program for the other user"
    program = "\n".join(re.findall(r'^\s*"(.*)"$', lines[1], re.M))
    start = tmp_path / "start.py"
    start.write_text(program.replace("$work", str(tmp_path)).replace("\\", "/"))
    assert '$words = "`"$start`" tests/test_daemon_update.py ' in run
    # Windows puts what Start-Process -Credential starts in a job no process may outlive, and the
    # daemon must; the job of a scheduled task lets one leave (#1637).
    assert "-Credential" not in run and "Register-ScheduledTask" in run

    words = (
        f"tests/test_daemon_update.py -q -rs -p no:cacheprovider --basetemp {tmp_path / 'pytest'}"
    )
    done = subprocess.run(
        [sys.executable, str(start), *words.split(), "-k", "test_with_the_switch_off"],
        cwd=ROOT,
        # A system whose code page is not UTF-8, as Windows': the messages of `ragon` always are (#1640).
        env={"PATH": os.defpath, "HOME": str(tmp_path), "PYTHONPATH": str(tmp_path)}
        | {"LC_ALL": "C", "PYTHONCOERCECLOCALE": "0", "PYTHONUTF8": "0"},
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert done.returncode == 0, done.stdout[-3000:] + done.stderr[-3000:]
    assert re.search(r"^2 passed", done.stdout, re.M), done.stdout[-3000:]
