"""The workflows' launches of the packaged desktop app (`RAGON_APP_AUDIT`) need a model server that answers.

`ragon app-server` answers the app only once its model server does, so a launch pointed at nothing
ends the short audit session without a handshake and exits 1. Each shell step is run here as written,
against a stand-in app that asks that server and fails as the real one does.
"""

import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github" / "workflows"

# What the packaged app's exit status says: 0 only if `ragon app-server` could reach its model server.
ASKS_THE_SERVER = 'curl -sf --noproxy "*" -m 5 "${DREAMFERENCE_VLLM_HOST:-http://127.0.0.1:9}/v1/models" >/dev/null || exit 1\n'
# A build that is broken whatever its server does.
BROKEN = "exit 1\n"


def step_run(workflow: str, name: str) -> str:
    jobs = yaml.safe_load((WORKFLOWS / workflow).read_text())["jobs"]
    runs = [step["run"] for job in jobs.values() for step in job.get("steps", []) if step.get("name") == name]
    assert len(runs) == 1, f"{workflow}: {len(runs)} steps named {name!r}"
    return runs[0]


def program(path: Path, body: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("#!/usr/bin/env bash\n" + body)
    path.chmod(0o755)


def run_step(tmp_path: Path, workflow: str, name: str, app: str) -> subprocess.CompletedProcess:
    checkout = tmp_path / "checkout"
    (checkout / "scripts").mkdir(parents=True)
    shutil.copy(ROOT / "scripts" / "audit_model_server.py", checkout / "scripts")
    program(checkout / "desktop" / "electron" / "out" / "make" / "deb" / "arm64" / "ragon.deb", "")
    stubs = tmp_path / "stubs"
    program(stubs / "sudo", "exit 0\n")
    program(stubs / "xvfb-run", 'shift\nexec "$@"\n')
    program(stubs / "timeout", 'shift\nexec "$@"\n')
    program(stubs / "ragon-app", app)
    program(tmp_path / "Ragon.app" / "Contents" / "MacOS" / "Ragon", app)
    env = {
        "PATH": f"{stubs}{os.pathsep}{Path(sys.executable).parent}{os.pathsep}{os.environ['PATH']}",
        "HOME": str(tmp_path),
        "TMPDIR": str(tmp_path),
        "APP": str(tmp_path / "Ragon.app"),
    }
    return subprocess.run(["bash", "-e", "-c", step_run(workflow, name)], cwd=checkout, env=env,
                          capture_output=True, text=True, timeout=120)


LAUNCHES = [("mac-preview.yml", "Start the app"),
            ("release-build.yml", "Installed app starts, mounts its window and reaches ragon")]


@pytest.mark.skipif(sys.platform == "win32", reason="the steps are bash")
@pytest.mark.parametrize("workflow,name", LAUNCHES)
def test_the_step_gives_the_app_a_model_server_that_answers(tmp_path, workflow, name):
    done = run_step(tmp_path, workflow, name, ASKS_THE_SERVER)
    assert done.returncode == 0, done.stdout + done.stderr


@pytest.mark.skipif(sys.platform == "win32", reason="the steps are bash")
@pytest.mark.parametrize("workflow,name", LAUNCHES)
def test_the_step_still_fails_when_the_app_does(tmp_path, workflow, name):
    done = run_step(tmp_path, workflow, name, BROKEN)
    assert done.returncode != 0, done.stdout + done.stderr


def test_the_windows_launch_has_the_stand_in_too():
    run = step_run("windows.yml", "Install, start and quit, uninstall")
    server, host, launch = (run.index(part) for part in (
        "scripts\\audit_model_server.py", '$env:DREAMFERENCE_VLLM_HOST = "http://127.0.0.1:$(', "Start-Process -FilePath $app "))
    assert server < host < launch
    assert "finally {" in run[launch:] and "Stop-Process -Id $model.Id" in run[launch:]
