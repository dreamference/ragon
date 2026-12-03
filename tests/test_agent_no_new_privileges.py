"""T13: no agent launch can reach `sudo` (spec RQ-9.2, row A68).

A mocked `sudo -n` runs in the launch each kind builds: it succeeds only where the launch lacks the
no-new-privileges flag, so a launch that dropped it fails here. Nothing starts a real process.
"""

import subprocess
import types
from pathlib import Path

import pytest

from dreamference.night_shift.night_shift_task_run import NightShiftTaskRun
from dreamference.runner import AgentPrivilegeGuard
from dreamference.runner import agent_privilege_guard as guard_module
from dreamference.runner import codex_runner as codex_runner_module
from dreamference.runner.codex_runner import CodexRunner


def mocked_sudo(argv: list[str]) -> subprocess.CompletedProcess:
    """What `sudo -n true` does inside `argv`'s process: refused when the flag is set."""
    if AgentPrivilegeGuard.sets_flag(argv):
        return subprocess.CompletedProcess(argv, 1, "", guard_module.REFUSAL)
    return subprocess.CompletedProcess(argv, 0, "", "")


def assert_sudo_fails(argv: list[str]) -> None:
    result = mocked_sudo(argv)
    assert result.returncode != 0
    assert "no new privileges" in result.stderr


@pytest.fixture
def with_setpriv(monkeypatch):
    monkeypatch.setattr(guard_module.shutil, "which", lambda name: f"/usr/bin/{name}")


def test_the_process_prefix_is_setpriv_with_the_flag(with_setpriv):
    assert AgentPrivilegeGuard.wrap(["ragon", "exec"]) == [
        "setpriv", "--no-new-privs", "--", "ragon", "exec",
    ]  # fmt: skip


def test_without_setpriv_the_command_is_unchanged(monkeypatch):
    monkeypatch.setattr(guard_module.shutil, "which", lambda name: None)
    assert AgentPrivilegeGuard.wrap(["ragon"]) == ["ragon"]


def test_a_launch_without_the_flag_would_let_sudo_run():
    assert mocked_sudo(["ragon", "exec"]).returncode == 0


def test_night_shift_launch_sets_no_new_privileges(with_setpriv, monkeypatch, tmp_path):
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
    assert argv.index("--no-new-privs") < argv.index("ragon")
    assert_sudo_fails(argv)


def test_work_mode_launch_sets_no_new_privileges(with_setpriv, monkeypatch):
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
    assert seen[0][:3] == ["setpriv", "--no-new-privs", "--"]
    assert_sudo_fails(seen[0])


def test_container_and_unit_options_set_the_flag():
    docker = ["run", "-d", *AgentPrivilegeGuard.docker_args(), "image"]
    unit = ["systemd-run", "--user", *AgentPrivilegeGuard.unit_args(), "--", "ragon"]
    assert_sudo_fails(docker)
    assert_sudo_fails(unit)
