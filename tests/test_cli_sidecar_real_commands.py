"""`ragon-admin voice` and `ragon-admin images` through the real sidecar classes.

Only the `docker` executable is a stand-in (tests/fake_docker.py, a process on PATH that keeps
state and logs argv); the CLI handlers, `SpeechSidecar` and `ImageSearchSidecar` are the shipped
code. Breaking a sidecar's start, stop or status, or a signature mismatch with the CLI, fails here.
"""

import argparse
import http.server
import json
import os
import signal
import socket
import subprocess
import sys
import threading
import time

import pytest

from dreamference.chat import image_search_sidecar as image_module
from dreamference.chat import speech_sidecar as speech_module
from dreamference.chat.image_search_sidecar import ImageSearchSidecar
from dreamference.chat.sidecar_network import SIDECAR_NETWORK
from dreamference.chat.speech_model_fetch import SpeechModelFetch
from dreamference.chat.speech_sidecar import (
    STT_CONTAINER_NAME,
    STT_HOST_PORT,
    STT_IMAGE,
    STT_MODEL,
    SpeechSidecar,
)
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController as Cli
from tests.fake_docker import FakeDocker
from tests.fake_model_hub import FakeModelHub

# tests/conftest.py replaces `start` for every test; these are the shipped ones, taken at import.
_REAL_SPEECH_START = SpeechSidecar.__dict__["start"]
_REAL_SPEECH_FETCH = SpeechSidecar.__dict__["_fetch_model_in_background"]
_REAL_IMAGES_START = ImageSearchSidecar.__dict__["start"]

STT_FILES = {"config.json", "model.bin", "tokenizer.json", "vocabulary.json", "README.md"}


class _Config:
    vllm_host = "http://127.0.0.1:1"
    model = "m"


@pytest.fixture
def docker(tmp_path, monkeypatch):
    monkeypatch.setattr(SpeechSidecar, "start", _REAL_SPEECH_START)
    monkeypatch.setattr(SpeechSidecar, "_fetch_model_in_background", _REAL_SPEECH_FETCH)
    monkeypatch.setattr(ImageSearchSidecar, "start", _REAL_IMAGES_START)
    monkeypatch.setattr("sys.platform", "linux")
    return FakeDocker.install(tmp_path / "docker", monkeypatch)


def test_voice_start_runs_the_container_on_the_sidecar_network_then_status_and_stop(docker, capsys):
    assert Cli._run_voice("start") == 0
    assert "Speech-to-text is running" in capsys.readouterr().out
    run = next(a for a in docker.argv() if a[0] == "run")
    assert run[run.index("--name") + 1] == STT_CONTAINER_NAME
    assert run[run.index("--network") + 1] == SIDECAR_NETWORK
    assert run[run.index("--entrypoint") + 1] == "python"
    # The image was pulled; its own command runs behind the boot script.
    assert ["pull", STT_IMAGE] in docker.argv()
    assert run[run.index(STT_IMAGE) + 1 :] == ["-c", speech_module.STT_BOOT_SCRIPT, "image-server"]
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


def test_voice_start_failure_names_the_taken_port(docker, monkeypatch, capsys):
    monkeypatch.setenv("FAKE_DOCKER_RUN_FAILS", "port is already allocated")
    assert Cli._run_voice("start") == 1
    assert f"port {STT_HOST_PORT} is already in use" in capsys.readouterr().out


def test_voice_start_replaces_a_container_on_the_default_bridge(docker):
    subprocess.run(
        ["docker", "run", "-d", "--name", STT_CONTAINER_NAME, "--network", "bridge", STT_IMAGE],
        check=True,
        capture_output=True,
    )
    assert docker.containers()[STT_CONTAINER_NAME]["network"] == "bridge"
    assert Cli._run_voice("start") == 0
    assert docker.containers()[STT_CONTAINER_NAME]["network"] == SIDECAR_NETWORK


class _SpeechServer:
    """The container's server: its port refuses connections until `listen`, as after `docker run`.

    It lists a model as soon as the model's card is in its cache, as the real one does.
    """

    def __init__(self, monkeypatch, model_hub):
        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                there = "README.md" in model_hub.files(STT_MODEL)
                body = json.dumps({"data": [{"id": STT_MODEL}] if there else []}).encode()
                self.send_response(200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *args):
                pass

        self.server = http.server.ThreadingHTTPServer(
            ("127.0.0.1", 0), Handler, bind_and_activate=False
        )
        self.server.server_bind()  # the port is ours; nothing listens on it yet
        self.timers = []
        monkeypatch.setenv("FAKE_DOCKER_SERVER_PORT", str(self.server.server_address[1]))

    def listen(self, after=0.0):
        def serve():
            self.server.server_activate()
            self.server.serve_forever()

        timer = threading.Timer(after, serve)
        timer.daemon = True
        timer.start()
        self.timers.append(timer)

    def close(self):
        if self.timers:
            self.server.shutdown()
        self.server.server_close()


@pytest.fixture
def model_hub(tmp_path, monkeypatch):
    if os.name == "nt":
        pytest.skip("the fetch runs in a Linux container only: it needs fcntl and SIGALRM")
    return FakeModelHub.install(tmp_path / "model-hub", monkeypatch)


@pytest.fixture
def speech_server(docker, model_hub, monkeypatch):
    server = _SpeechServer(monkeypatch, model_hub)
    yield server
    server.close()


def test_voice_start_waits_for_a_server_that_listens_late_and_leaves_its_model(
    speech_server, model_hub
):
    speech_server.listen(after=2)
    assert Cli._run_voice("start") == 0
    assert model_hub.files(STT_MODEL) == STT_FILES
    # A second start finds the model and fetches nothing.
    assert Cli._run_voice("start") == 0
    assert model_hub.fetches() == [STT_MODEL]


def test_voice_start_says_when_the_server_never_listens(
    speech_server, model_hub, monkeypatch, capsys
):
    monkeypatch.setattr(speech_module, "STT_LISTEN_LIMIT_S", 2)
    began = time.monotonic()
    assert Cli._run_voice("start") == 1
    assert time.monotonic() - began < 20
    out = capsys.readouterr().out
    assert "did not answer within 2 s" in out and "is running" not in out
    assert model_hub.fetches() == []


def test_voice_start_reports_a_model_that_could_not_be_fetched(speech_server, model_hub, capsys):
    model_hub.now("down")
    speech_server.listen()
    assert Cli._run_voice("start") == 1
    out = capsys.readouterr().out
    assert f"Its model {STT_MODEL} could not be fetched" in out
    assert "The model hub cannot be reached" in out
    assert model_hub.fetches() == [STT_MODEL]


def test_voice_start_without_the_internet_is_fine_when_the_model_is_there(speech_server, model_hub):
    model_hub.now("down")
    model_hub.put(STT_MODEL, *STT_FILES)
    speech_server.listen()
    assert Cli._run_voice("start") == 0
    assert model_hub.fetches() == []


def test_the_background_start_returns_at_once_and_the_model_still_arrives(
    docker, speech_server, model_hub
):
    assert SpeechSidecar.start(wait_for_model=False) is True  # nothing listens yet
    assert docker.detached_exit() == 0
    assert model_hub.files(STT_MODEL) == STT_FILES


def test_the_background_start_without_the_internet_fetches_no_model_that_is_there(
    docker, speech_server, model_hub
):
    model_hub.now("down")
    model_hub.put(STT_MODEL, *STT_FILES)
    assert SpeechSidecar.start(wait_for_model=False) is True
    assert docker.detached_exit() == 0
    assert model_hub.fetches() == []


def test_the_background_start_asks_only_once_for_a_model_that_cannot_be_fetched(
    docker, speech_server, model_hub
):
    model_hub.now("down")
    assert SpeechSidecar.start(wait_for_model=False) is True
    assert docker.detached_exit() != 0
    assert model_hub.fetches() == [STT_MODEL]
    assert model_hub.files(STT_MODEL) == set()


def test_the_background_fetch_ends_when_the_model_hub_stalls(
    docker, speech_server, model_hub, monkeypatch
):
    monkeypatch.setattr(speech_module, "STT_FETCH_LIMIT_S", 1)
    model_hub.now("stalls")
    assert SpeechSidecar.start(wait_for_model=False) is True
    assert docker.detached_exit() == -signal.SIGALRM
    assert model_hub.fetches() == [STT_MODEL]


@pytest.mark.parametrize("left", [(), ("README.md",)])
def test_server_start_repairs_a_running_speech_server_without_its_model(
    docker, speech_server, model_hub, monkeypatch, left
):
    """Tracker #1384: such a container answered 503 for weeks, over every start of the node."""
    from dreamference.node.node_identity import NodeIdentity

    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: "node-1"))
    model_hub.now("down")
    assert SpeechSidecar.start(wait_for_model=False) is True
    assert docker.detached_exit() != 0
    (docker.root / "detached.exit").unlink()
    if left:  # what a fetch that was cut off left in the server's cache
        model_hub.put(STT_MODEL, *left)
    model_hub.now("up")
    assert SpeechSidecar.ensure_on_node() is None
    assert docker.detached_exit() == 0
    assert model_hub.files(STT_MODEL) == STT_FILES
    assert len([argv for argv in docker.argv() if argv[0] == "run"]) == 1


def test_review_repair_targets_the_active_speech_revision(
    docker, speech_server, model_hub, monkeypatch
):
    """An interrupted update can leave the old snapshot complete and the current one empty."""
    from dreamference.node.node_identity import NodeIdentity

    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: "node-1"))
    subprocess.run(["docker", "run", "-d", "--name", STT_CONTAINER_NAME, STT_IMAGE], check=True)
    model_hub.put(STT_MODEL, *STT_FILES)
    place = model_hub.cache / ("models--" + STT_MODEL.replace("/", "--"))
    current = place / "snapshots" / "1"
    current.rename(current.with_name("0"))
    model_hub.put(STT_MODEL, "README.md")
    (place / "refs").mkdir(exist_ok=True)
    (place / "refs" / "main").write_text("1", encoding="utf-8")

    assert SpeechSidecar.ensure_on_node() is None
    assert docker.detached_exit() == 0
    assert (current / "model.bin").is_file(), "active speech snapshot still lacks model.bin"


@pytest.mark.xfail(strict=True, reason="bug #5460: fetch accepts invalid speech metadata")
def test_whisper_fetch_repairs_nonempty_invalid_active_metadata(model_hub, monkeypatch, tmp_path):
    model_hub.put(STT_MODEL, *STT_FILES)
    place = model_hub.cache / ("models--" + STT_MODEL.replace("/", "--"))
    active = place / "snapshots" / "1"
    (active / "config.json").write_text("{", encoding="utf-8")
    (active / "tokenizer.json").write_text("{}", encoding="utf-8")

    # A local replacement for the network download, with valid JSON metadata.
    (tmp_path / "huggingface_hub.py").write_text(
        """from pathlib import Path

def snapshot_download(model, cache_dir, allow_patterns):
    repo = Path(cache_dir) / ("models--" + model.replace("/", "--"))
    snapshot = repo / "snapshots" / "2"
    snapshot.mkdir(parents=True)
    for pattern in allow_patterns:
        (snapshot / pattern.replace("*", "json")).write_text("{}")
    (repo / "refs").mkdir(exist_ok=True)
    (repo / "refs" / "main").write_text("2")
    return str(snapshot)
""",
        encoding="utf-8",
    )
    monkeypatch.setenv("PYTHONPATH", str(tmp_path))
    boot = [sys.executable, "-c", speech_module.STT_BOOT_SCRIPT]
    assert subprocess.run(boot, check=False).returncode == 1

    subprocess.run([sys.executable, *SpeechModelFetch.command(STT_MODEL, 15)[1:]], check=True)

    assert subprocess.run(boot, check=False).returncode == 0, "fetch left a model boot rejects"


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
