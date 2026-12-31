"""`ragon-admin server stop` reports a container that docker refused to stop."""

import subprocess

import pytest

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
from dreamference.node import NodeAdvertiser
from dreamference.vllm_server import DiffusionServerManager, VLLMServerManager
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


def _diffusion_docker(monkeypatch, stderr):
    """Docker stops the model server and answers the diffusion sidecar's stop with `stderr`."""
    _docker(monkeypatch, 0)

    def run(command, **kwargs):
        refused = "dreamference-diffusion-8001" in command
        return subprocess.CompletedProcess(command, int(refused), "", stderr if refused else "")

    monkeypatch.setattr(subprocess, "run", run)


@pytest.mark.xfail(strict=True, reason="bug #4523: a refused stop of the sidecar is called stopped")
def test_server_stop_exits_non_zero_when_docker_refuses_the_diffusion_sidecar(monkeypatch, capsys):
    _diffusion_docker(monkeypatch, "Error response from daemon: permission denied")
    monkeypatch.setattr(NodeAdvertiser, "on_server_stopped", classmethod(lambda cls, *a: None))
    monkeypatch.setattr(
        DreamferenceCLIController, "_end_node_sidecars", classmethod(lambda cls, **k: None)
    )
    monkeypatch.setattr(ModelMatrixRegistry, "diffusion_enabled", classmethod(lambda cls: True))
    with pytest.raises(SystemExit) as exit_info:
        DreamferenceCLIController.run_cli(["server", "stop", "--diffusion-port", "8001"])
    assert exit_info.value.code not in (0, None)
    out = capsys.readouterr().out
    assert "Container dreamference-diffusion-8001 stopped." not in out
    assert "dreamference-diffusion-8001 is still running" in out
    assert "permission denied" in out


def test_a_diffusion_sidecar_that_does_not_exist_counts_as_stopped(monkeypatch, capsys):
    _diffusion_docker(monkeypatch, "Error response from daemon: No such container: x")
    DiffusionServerManager().stop_server(8001)
    assert "Container dreamference-diffusion-8001 stopped." in capsys.readouterr().out
