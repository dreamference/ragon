"""What the diffusion sidecar manager decides from Docker and the sidecar's health endpoint.

A `docker run` that fails is a failed start, with Docker's reason shown; a sidecar is healthy
only when /health answers 200; a machine without an image that has torch gets one plain sentence
and no container; its load error is reported as the sidecar wrote it; and the stop
and remove commands reach only the container on the port asked for.
"""

import subprocess
from types import SimpleNamespace

import pytest
import requests

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.hardware.model_matrix_registry import (
    DEFAULT_DIFFUSION_MODEL_ALIAS,
    DEFAULT_MODEL_ALIAS,
    ENGINE_RAGON,
    ModelMatrixRegistry,
)
from dreamference.vllm_server import DiffusionServerManager
from dreamference.vllm_server import diffusion_server_manager as dsm

# These tests answer `subprocess.run` themselves, the question for the air-gap level included.
pytestmark = pytest.mark.usefixtures("airgap_off")


class _Response:
    def __init__(self, status_code=200, payload=None):
        self.status_code = status_code
        self.payload = payload

    def json(self):
        if isinstance(self.payload, BaseException):
            raise self.payload
        return self.payload


def _docker(monkeypatch, run_rc=0, stderr=""):
    runs = []

    def run(cmd, **kwargs):
        runs.append(cmd)
        rc = run_rc if cmd[:2] == ["docker", "run"] else 0
        says = {"inspect": "running 0\n", "logs": "[diffusion] serving m on :8001\n"}
        return subprocess.CompletedProcess(cmd, rc, stdout=says.get(cmd[1], ""), stderr=stderr)

    monkeypatch.setattr(dsm.subprocess, "run", run)
    return runs


def _health(monkeypatch, answer):
    asked = []

    def get(url, timeout):
        asked.append(url)
        if isinstance(answer, BaseException):
            raise answer
        return answer

    monkeypatch.setattr(requests, "get", get)
    return asked


def test_a_docker_run_that_fails_is_a_failed_start_with_dockers_reason_shown(monkeypatch, capsys):
    runs = _docker(monkeypatch, run_rc=125, stderr="  port is already allocated\n")
    mgr = DiffusionServerManager()
    assert mgr.start_server(DEFAULT_DIFFUSION_MODEL_ALIAS, DEFAULT_MODEL_ALIAS) is False
    assert runs[0] == ["docker", "rm", "-f", "dreamference-diffusion-8001"]
    out = capsys.readouterr().out
    assert "failed to start: port is already allocated" in out and "started" not in out


def test_a_docker_run_that_succeeds_is_a_start(monkeypatch, capsys):
    _docker(monkeypatch)
    mgr = DiffusionServerManager()
    assert mgr.start_server(DEFAULT_DIFFUSION_MODEL_ALIAS, DEFAULT_MODEL_ALIAS) is True
    assert "'dreamference-diffusion-8001' started" in capsys.readouterr().out


def _start_as_server_start_does(monkeypatch):
    monkeypatch.setattr(ModelMatrixRegistry, "diffusion_enabled", classmethod(lambda cls: True))
    args = SimpleNamespace(
        model=DEFAULT_MODEL_ALIAS, diffusion_model=None, no_diffusion=False, diffusion_port=8001
    )
    config = SimpleNamespace(diffusion_model=DEFAULT_DIFFUSION_MODEL_ALIAS, hf_token=None)
    return DreamferenceCLIController._start_diffusion_sidecar(args, config)


def test_server_start_runs_the_sidecar_in_an_image_that_is_here_and_talks_of_no_download(
    monkeypatch, capsys
):
    # `docker run` would fetch a missing image itself, in silence; it is never let to.
    runs = _docker(monkeypatch)
    assert _start_as_server_start_does(monkeypatch) is not None
    image = ModelMatrixRegistry.get_launch_overrides(DEFAULT_MODEL_ALIAS, "sglang")["docker_image"]
    (launch,) = [cmd for cmd in runs if cmd[:2] == ["docker", "run"]]
    assert image in launch and "--pull=never" in launch
    out = capsys.readouterr().out
    assert "started" in out and "download" not in out.lower()


def test_the_pinned_image_has_a_size_to_name_and_another_image_none():
    # A new pin has to be measured before a size is shown for it.
    image = ModelMatrixRegistry.get_launch_overrides(DEFAULT_MODEL_ALIAS, "sglang")["docker_image"]
    assert "GB to download" in DiffusionServerManager.image_size(image)
    assert DiffusionServerManager.image_size("someone/else@sha256:" + "0" * 64) == ""


@pytest.mark.parametrize("why", ["platform", "recipes"])
@pytest.mark.parametrize("airgap", ["off", "on"])
def test_without_an_image_that_has_torch_no_container_starts_and_one_sentence_says_so(
    monkeypatch, capsys, why, airgap
):
    if why == "platform":  # the pinned images with torch are NVIDIA's
        monkeypatch.setenv("DREAMFERENCE_PLATFORM", "strix-halo-linux")
    else:
        spec = ModelMatrixRegistry.get_spec(DEFAULT_MODEL_ALIAS)
        monkeypatch.setattr(spec, "engine_recipes", {})
        assert ModelMatrixRegistry.engines(DEFAULT_MODEL_ALIAS) == [ENGINE_RAGON]
    monkeypatch.setattr(
        dsm.AirgappedResolver, "node_is_airgapped", classmethod(lambda cls: airgap == "on")
    )
    runs = _docker(monkeypatch)
    assert _start_as_server_start_does(monkeypatch) is None
    # One from an older Ragon, which can never load, goes; nothing is started.
    assert runs == [["docker", "rm", "-f", "dreamference-diffusion-8001"]]
    lines = capsys.readouterr().out.splitlines()
    assert len(lines) == 1
    assert "Diffusion sidecar not started: " in lines[0] and "PyTorch" in lines[0]


@pytest.mark.parametrize(
    ("answer", "healthy"),
    [
        (_Response(200), True),
        (_Response(503), False),
        (requests.ConnectionError("refused"), False),
    ],
)
def test_the_sidecar_is_healthy_only_when_its_health_answers_200(monkeypatch, answer, healthy):
    asked = _health(monkeypatch, answer)
    assert DiffusionServerManager("http://localhost:8001/").check_health() is healthy
    assert asked == ["http://localhost:8001/health"]


@pytest.mark.parametrize(
    ("payload", "state"),
    [
        ({"status": "ok"}, "ok"),
        ({"status": "loading"}, "loading"),
        ({"status": "error", "error": "CUDA out of memory"}, "CUDA out of memory"),
        ({"status": "error"}, "error"),
        ({"status": "error", "error": ""}, "error"),
        ({}, None),
        (ValueError("not json"), None),
    ],
)
def test_the_load_state_is_the_sidecars_own_words(monkeypatch, payload, state):
    _health(monkeypatch, _Response(503, payload))
    assert DiffusionServerManager().get_load_state() == state


def test_an_unreachable_sidecar_has_no_load_state(monkeypatch):
    _health(monkeypatch, requests.Timeout("slow"))
    assert DiffusionServerManager().get_load_state() is None


def test_stop_and_remove_reach_only_the_container_on_the_port_asked_for(monkeypatch):
    runs = _docker(monkeypatch)
    mgr = DiffusionServerManager()
    mgr.stop_server(port=8011)
    mgr.remove_server(port=8012)
    DiffusionServerManager.remove_leftover(port=8013)
    assert runs == [
        ["docker", "stop", "dreamference-diffusion-8011"],
        ["docker", "rm", "-f", "dreamference-diffusion-8012"],
        ["docker", "rm", "-f", "dreamference-diffusion-8013"],
    ]


@pytest.mark.parametrize(
    ("docker_status", "docker_error", "exit_code"),
    [
        (0, "", 0),
        (1, "Error response from daemon: No such container: dreamference-diffusion-8012", 0),
        pytest.param(
            1,
            "Error response from daemon: permission denied",
            1,
            marks=pytest.mark.xfail(strict=True, reason="bug #6697: Docker refusal is ignored"),
        ),
    ],
)
def test_server_remove_reports_the_diffusion_container_outcome(
    monkeypatch, capsys, docker_status, docker_error, exit_code
):
    calls = []

    def docker(command, **kwargs):
        calls.append(command)
        return subprocess.CompletedProcess(command, docker_status, "", docker_error)

    monkeypatch.setattr(dsm.subprocess, "run", docker)
    monkeypatch.setattr(ModelMatrixRegistry, "diffusion_enabled", classmethod(lambda cls: True))
    monkeypatch.setattr(DreamferenceCLIController, "_end_model_server", lambda *a, **k: None)
    monkeypatch.setattr(DreamferenceCLIController, "_end_node_sidecars", lambda *a, **k: None)
    status = 0
    try:
        DreamferenceCLIController.run_cli(["server", "remove", "--diffusion-port", "8012"])
    except SystemExit as error:
        status = error.code

    assert calls == [["docker", "rm", "-f", "dreamference-diffusion-8012"]]
    assert status == exit_code
    out = capsys.readouterr().out
    if exit_code:
        assert "was not removed" in out
        assert docker_error in out
