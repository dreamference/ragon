"""`ragon-admin server stop` reports a container that docker refused to stop."""

import subprocess

import pytest

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.vllm_server import VLLMServerManager
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.psi_guard_unit import PsiGuardUnit


def _docker(monkeypatch, returncode, stderr=""):
    calls = []

    def run(command, **kwargs):
        calls.append(list(command))
        return subprocess.CompletedProcess(command, returncode, "", stderr)

    monkeypatch.setattr(subprocess, "run", run)
    for name in ("stop", "stop_accounts", "stop_web"):
        monkeypatch.setattr(ModelGate, name, classmethod(lambda cls, *a: None))
    return calls


def test_a_refused_docker_stop_is_not_reported_as_stopped(monkeypatch, capsys):
    calls = _docker(
        monkeypatch, 1, "Error response from daemon: cannot stop container: permission denied"
    )
    teardown = []
    monkeypatch.setattr(
        PsiGuardUnit, "guard_what_runs", lambda: teardown.append("memory guard") or []
    )
    for name in ("stop", "stop_accounts", "stop_web"):
        monkeypatch.setattr(
            ModelGate, name, classmethod(lambda cls, *args, name=name: teardown.append(name))
        )
    assert VLLMServerManager().stop_server(8000) is False
    assert calls == [["docker", "stop", "dreamference-vllm-8000"]]
    assert teardown == []
    out = capsys.readouterr().out
    assert "stopped." not in out
    assert "still running" in out
    assert "permission denied" in out


def test_server_stop_exits_non_zero_when_docker_refuses(monkeypatch, capsys):
    _docker(monkeypatch, 1, "Error response from daemon: permission denied")
    with pytest.raises(SystemExit) as exit_info:
        DreamferenceCLIController.run_cli(["server", "stop"])
    assert exit_info.value.code not in (0, None)
    assert "stopped." not in capsys.readouterr().out


def test_a_container_that_does_not_exist_counts_as_stopped(monkeypatch, capsys):
    _docker(monkeypatch, 1, "Error response from daemon: No such container: dreamference-vllm-8000")
    assert VLLMServerManager().stop_server(8000) is True
    assert "stopped." in capsys.readouterr().out


def test_a_successful_docker_stop_is_reported_as_stopped(monkeypatch, capsys):
    _docker(monkeypatch, 0)
    assert VLLMServerManager().stop_server(8000) is True
    assert "Container dreamference-vllm-8000 stopped." in capsys.readouterr().out
