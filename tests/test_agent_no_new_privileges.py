"""T13: no agent launch can reach `sudo` (spec RQ-9.2, row A68).

The refusal is modelled here at the boundary where the kernel applies it, independently of production
code: `docker run` honours `--security-opt no-new-privileges` only as an option before the image, and
the `ragon` launcher sets the flag itself before it starts anything. Nothing starts a real process.
"""

import re
import subprocess
import types
from pathlib import Path

import pytest

from dreamference.night_shift.night_shift_task_run import NightShiftTaskRun
from dreamference.runner import AgentPrivilegeGuard
from dreamference.runner import agent_privilege_guard as guard_module
from dreamference.runner import codex_runner as codex_runner_module
from dreamference.runner.codex_runner import CodexRunner

ROOT = Path(__file__).resolve().parent.parent
LAUNCHER = ROOT / "ragon-rs" / "src"


def docker_sets_flag(argv: list[str], image: str) -> bool:
    """True when `docker run` is given the option as an option: before the image, as its own pair."""
    if image not in argv:
        return False
    options = argv[: argv.index(image)]
    return any(
        options[i : i + 2] == ["--security-opt", "no-new-privileges"]
        for i in range(len(options) - 1)
    )


def sudo_in_container(argv: list[str], image: str) -> subprocess.CompletedProcess:
    """What `sudo -n true` does inside the container `argv` starts: refused only under the option."""
    if docker_sets_flag(argv, image):
        return subprocess.CompletedProcess(argv, 1, "", guard_module.REFUSAL)
    return subprocess.CompletedProcess(argv, 0, "", "")


def test_the_docker_option_makes_a_mocked_sudo_fail():
    argv = ["docker", "run", "-d", *AgentPrivilegeGuard.docker_args(), "image", "sleep", "infinity"]
    result = sudo_in_container(argv, "image")
    assert result.returncode != 0
    assert "no new privileges" in result.stderr


def test_marker_text_in_the_payload_does_not_count():
    # Negative control: the option text appears only after the image, as the command's own arguments.
    argv = ["docker", "run", "-d", "image", "echo", "--security-opt", "no-new-privileges"]
    assert sudo_in_container(argv, "image").returncode == 0
    joined = ["docker", "run", "-d", "--security-opt=no-new-privileges", "image"]
    assert (
        sudo_in_container(joined, "image").returncode == 0
    )  # the model accepts only the pair form


def test_night_shift_launch_starts_the_agent_directly(monkeypatch, tmp_path):
    """The scope's argv carries no wrapper: the agent is the effective executable and sets the flag."""
    seen: list[list[str]] = []

    class StopLaunchError(Exception):
        pass

    def popen(argv, **kwargs):
        seen.append(list(argv))
        raise StopLaunchError

    run = object.__new__(NightShiftTaskRun)
    run.unit_counter = 0
    run.task_id = "t13"
    run.settings = types.SimpleNamespace(task_memory="1G")
    run.model_host = None
    run.airgapped = False
    run.remote = None
    run.remote_sandbox = None
    run.deadline = 1e12
    monkeypatch.setattr(NightShiftTaskRun, "USE_SCOPE", True)
    monkeypatch.setattr("dreamference.night_shift.night_shift_task_run.subprocess.Popen", popen)
    with pytest.raises(StopLaunchError):
        run._run_capped(["ragon", "exec", "x"], Path(tmp_path), tmp_path / "out", 5)
    argv = seen[0]
    assert argv[0] == "systemd-run" and "--scope" in argv
    assert argv[-3:] == ["ragon", "exec", "x"]
    assert "setpriv" not in argv


def test_work_mode_launch_forwards_the_agent_as_the_executable(monkeypatch):
    seen: list[list[str]] = []
    monkeypatch.setattr(
        codex_runner_module.subprocess, "call", lambda argv, **kw: seen.append(list(argv)) or 0
    )
    monkeypatch.setattr(
        codex_runner_module.CodexInstaller, "install_if_missing", classmethod(lambda cls: True)
    )
    monkeypatch.setattr(
        codex_runner_module.CodexInstaller,
        "get_codex_executable",
        classmethod(lambda cls: "/opt/ragon"),
    )
    runner = object.__new__(CodexRunner)
    runner.config = types.SimpleNamespace(vllm_host="http://127.0.0.1:8000", ragon_gmail=False)
    assert runner.run_session(agent_args=["exec", "x"]) == 0
    assert seen[0][0] == "/opt/ragon"


def test_the_launcher_sets_the_flag_before_anything_else_and_refuses_on_failure():
    """Every route (Python, Electron, `ragon web`, Night Shift) reaches `prepare_args` first."""
    source = (LAUNCHER / "lib.rs").read_text(encoding="utf-8")
    body = source[source.index("pub async fn prepare_args") :]
    first = re.search(r"\{\n(?:\s*//[^\n]*\n)*\s*(\S[^\n]*)", body).group(1)
    assert first == "no_new_privs::set().map_err(anyhow::Error::msg)?;"
    flag = (LAUNCHER / "no_new_privs.rs").read_text(encoding="utf-8")
    assert "PR_SET_NO_NEW_PRIVS" in flag and "return Err" not in flag.split("pub fn set")[0]
    assert "if rc != 0" in flag
