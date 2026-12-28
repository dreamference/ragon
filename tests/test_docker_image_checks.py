"""How the model server's image check treats a Docker that hangs or is not there (tracker #2829).

The checks run a stand-in `docker` from PATH, a real process: it can hang, and a time limit ends it.
"""

import os
import time
from types import SimpleNamespace

import pytest

from dreamference.vllm_server import VLLMServerManager, vllm_server_manager
from dreamference.vllm_server.vllm_server_manager import DockerUnavailableError

pytestmark = [
    pytest.mark.skipif(os.name == "nt", reason="the stand-in for docker is a shell script"),
    pytest.mark.usefixtures("airgap_off"),
]

# How long the stand-in hangs; a check without a limit takes this long.
HANG_S = 8


@pytest.fixture
def docker(monkeypatch, tmp_path):
    """Puts a `docker` on PATH whose `image inspect` does what the test says; returns that setter."""
    folder = tmp_path / "bin"
    folder.mkdir()
    log = tmp_path / "calls"

    def answers(inspect: str) -> SimpleNamespace:
        program = folder / "docker"
        program.write_text(
            f'#!/bin/sh\necho "$*" >> "{log}"\n'
            f'case "$1 $2" in\n"image inspect") {inspect} ;;\nesac\n',
            encoding="utf-8",
        )
        program.chmod(0o755)
        return SimpleNamespace(calls=lambda: log.read_text(encoding="utf-8").splitlines())

    monkeypatch.setenv("PATH", f"{folder}{os.pathsep}/usr/bin{os.pathsep}/bin")
    return answers


def test_a_hanging_engine_image_check_ends_and_says_so(docker, monkeypatch, capsys):
    fake = docker(f"exec sleep {HANG_S}")
    monkeypatch.setattr(vllm_server_manager, "IMAGE_CHECK_TIMEOUT_S", 0.5, raising=False)
    manager = VLLMServerManager()
    started = time.monotonic()
    assert manager.is_image_present("registry.example/engine:1") is False
    assert manager.ensure_docker_image("registry.example/engine:1") is False
    assert time.monotonic() - started < HANG_S / 2
    assert capsys.readouterr().out.count("did not answer within") == 2
    assert not [call for call in fake.calls() if call.startswith("pull")]


def test_only_the_asked_image_counts_as_here(docker):
    docker('[ "$3" = "registry.example/engine:1" ] || exit 1')
    manager = VLLMServerManager()
    assert manager.is_image_present("registry.example/engine:1") is True
    assert manager.is_image_present("registry.example/engine:2") is False
    assert manager.image_check_timed_out is False


def test_a_launch_without_docker_never_asks_for_the_image(monkeypatch):
    manager = VLLMServerManager()
    asked = []
    monkeypatch.setattr(manager, "is_docker_available", lambda: False)
    monkeypatch.setattr(manager, "is_image_present", lambda image: asked.append(image) or False)
    with pytest.raises(DockerUnavailableError):
        manager.build_launch_command("example/model", engine="vllm", gate=False)
    assert asked == []
