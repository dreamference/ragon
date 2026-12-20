"""`ragon-admin voice` and `ragon-admin images` through the real sidecar classes.

Only the `docker` executable is a stand-in (tests/fake_docker.py, a process on PATH that keeps
state and logs argv); the CLI handlers, `SpeechSidecar` and `ImageSearchSidecar` are the shipped
code. Breaking a sidecar's start, stop or status, or a signature mismatch with the CLI, fails here.
"""

import argparse
import http.server
import socket
import subprocess
import threading

import pytest

from dreamference.chat import image_search_sidecar as image_module
from dreamference.chat.image_search_sidecar import ImageSearchSidecar
from dreamference.chat.sidecar_network import SIDECAR_NETWORK
from dreamference.chat.speech_sidecar import STT_CONTAINER_NAME, STT_IMAGE, SpeechSidecar
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController as Cli
from tests.fake_docker import FakeDocker

# tests/conftest.py replaces `start` for every test; these are the shipped ones, taken at import.
_REAL_SPEECH_START = SpeechSidecar.__dict__["start"]
_REAL_IMAGES_START = ImageSearchSidecar.__dict__["start"]


class _Config:
    vllm_host = "http://127.0.0.1:1"
    model = "m"


@pytest.fixture
def docker(tmp_path, monkeypatch):
    monkeypatch.setattr(SpeechSidecar, "start", _REAL_SPEECH_START)
    monkeypatch.setattr(ImageSearchSidecar, "start", _REAL_IMAGES_START)
    monkeypatch.setattr("sys.platform", "linux")
    return FakeDocker.install(tmp_path / "docker", monkeypatch)


def test_voice_start_runs_the_container_on_the_sidecar_network_then_status_and_stop(docker, capsys):
    assert Cli._run_voice("start") == 0
    assert "Speech-to-text is running" in capsys.readouterr().out
    run = next(a for a in docker.argv() if a[0] == "run")
    assert run[run.index("--name") + 1] == STT_CONTAINER_NAME
    assert run[run.index("--network") + 1] == SIDECAR_NETWORK
    assert run[-1] == STT_IMAGE
    assert docker.containers()[STT_CONTAINER_NAME] == {
        "status": "running",
        "network": SIDECAR_NETWORK,
    }
    assert any(a[0] == "exec" and "curl" in a for a in docker.argv())

    assert Cli._run_voice("status") == 0
    assert f"({STT_CONTAINER_NAME}): running on {SIDECAR_NETWORK}" in capsys.readouterr().out

    assert Cli._run_voice("stop") == 0
    assert docker.containers() == {}
    assert Cli._run_voice("status") == 0
    assert "absent" in capsys.readouterr().out


def test_voice_start_failure_prints_the_docker_error(docker, monkeypatch, capsys):
    monkeypatch.setenv("FAKE_DOCKER_RUN_FAILS", "port is already allocated")
    assert Cli._run_voice("start") == 1
    assert "port is already allocated" in capsys.readouterr().out


def test_voice_start_replaces_a_container_on_the_default_bridge(docker):
    subprocess.run(
        ["docker", "run", "-d", "--name", STT_CONTAINER_NAME, "--network", "bridge", STT_IMAGE],
        check=True,
        capture_output=True,
    )
    assert docker.containers()[STT_CONTAINER_NAME]["network"] == "bridge"
    assert Cli._run_voice("start") == 0
    assert docker.containers()[STT_CONTAINER_NAME]["network"] == SIDECAR_NETWORK


class _Health(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b"ok")

    def log_message(self, *args):
        pass


@pytest.fixture
def health_port(monkeypatch):
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    server = http.server.HTTPServer(("127.0.0.1", port), _Health)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    monkeypatch.setattr(image_module, "IMAGE_SEARCH_HOST_PORT", port)
    yield port
    server.shutdown()


def _images(command, no_siglip=False):
    return argparse.Namespace(images_command=command, no_siglip=no_siglip)


@pytest.fixture
def image_dirs(tmp_path, monkeypatch):
    data = tmp_path / "image-search"
    monkeypatch.setattr(image_module, "IMAGE_SEARCH_DATA_DIR", str(data))
    monkeypatch.setattr(image_module, "IMAGE_SEARCH_SECRET_FILE", str(data / "secret"))
    monkeypatch.setattr(image_module, "IMAGE_STORE_DIR", str(data / "data" / "images"))
    return data


def test_images_start_status_stop_with_siglip(docker, health_port, image_dirs, capsys):
    assert Cli._run_images(_images("start"), _Config()) == 0
    assert "Image search is running" in capsys.readouterr().out
    names = set(docker.containers())
    assert names == {image_module.IMAGE_SEARCH_CONTAINER_NAME, image_module.SIGLIP_CONTAINER_NAME}
    service = next(
        a for a in docker.argv() if a[0] == "run" and image_module.IMAGE_SEARCH_CONTAINER_NAME in a
    )
    assert service[service.index("--network") + 1] == SIDECAR_NETWORK
    assert (image_dirs / "service.py").is_file()
    assert (image_dirs / "secret").read_text().strip()

    assert Cli._run_images(_images("status"), _Config()) == 0
    out = capsys.readouterr().out
    assert f"({image_module.IMAGE_SEARCH_CONTAINER_NAME}): running on {SIDECAR_NETWORK}" in out
    assert f"({image_module.SIGLIP_CONTAINER_NAME}): running" in out

    assert Cli._run_images(_images("stop"), _Config()) == 0
    assert docker.containers() == {}
    assert Cli._run_images(_images("nope"), _Config()) == 2


def test_images_no_siglip_starts_only_the_service(docker, health_port, image_dirs):
    assert Cli._run_images(_images("start", no_siglip=True), _Config()) == 0
    assert set(docker.containers()) == {image_module.IMAGE_SEARCH_CONTAINER_NAME}


def test_images_start_failure_prints_the_docker_error(
    docker, health_port, image_dirs, monkeypatch, capsys
):
    monkeypatch.setenv("FAKE_DOCKER_RUN_FAILS", "no space left on device")
    assert Cli._run_images(_images("start", no_siglip=True), _Config()) == 1
    assert "no space left on device" in capsys.readouterr().out


def test_voice_without_a_subcommand_prints_usage(docker, capsys):
    assert Cli._run_voice(None) == 2
    assert "usage: ragon-admin voice" in capsys.readouterr().out
