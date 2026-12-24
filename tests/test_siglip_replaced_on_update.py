"""A SigLIP container made by 0.9.11 reports its usage; every way Ragon meets it replaces it (#2279).

It was created with a restart policy, so Docker starts it again after every boot. `server start` and
the installer (`ragon-admin images renew`) replace it from the image it already has, and neither
pulls anything on a machine that never had it.
"""

from __future__ import annotations

import json
import subprocess
import sys
from itertools import pairwise

import pytest

from dreamference.chat.image_search_sidecar import (
    IMAGE_SEARCH_CONTAINER_NAME,
    SIGLIP_CONTAINER_NAME,
    SIGLIP_IMAGE,
    ImageSearchSidecar,
)
from dreamference.chat.sidecar_network import SIDECAR_NETWORK
from dreamference.cli import dreamference_cli_controller as cli
from dreamference.node.node_identity import NodeIdentity
from tests.fake_docker import FakeDocker
from tests.test_image_search_sidecar import _siglip_cache, _siglip_start

IMAGE_ID = "sha256:0123456789abcdef"
OPT_OUT = ("VLLM_NO_USAGE_STATS=1", "DO_NOT_TRACK=1")


@pytest.fixture
def docker(tmp_path, monkeypatch) -> FakeDocker:
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: {"id": "a-node"}))
    return FakeDocker.install(tmp_path / "docker", monkeypatch)


def _machine(docker: FakeDocker, status: str | None, *options: str) -> None:
    """A machine with the image service and, unless `status` is None, a SigLIP container."""
    subprocess.run(["docker", "network", "create", SIDECAR_NETWORK], check=True)
    run = ["docker", "run", "-d", "--network", SIDECAR_NETWORK, "--name"]
    subprocess.run([*run, IMAGE_SEARCH_CONTAINER_NAME, "python"], check=True)
    if status is not None:
        subprocess.run([*run, SIGLIP_CONTAINER_NAME, *options, SIGLIP_IMAGE], check=True)
        file = docker.root / "state.json"
        state = json.loads(file.read_text())
        state["containers"][SIGLIP_CONTAINER_NAME]["status"] = status
        state["images"] = {SIGLIP_CONTAINER_NAME: IMAGE_ID}
        file.write_text(json.dumps(state))
    (docker.root / "argv.log").unlink()


def _server_start() -> bool | None:
    return ImageSearchSidecar.ensure_on_node("http://localhost:8000", "m")


def _changes(docker: FakeDocker) -> list[list[str]]:
    """The commands that were more than a look."""
    looks = (["inspect"], ["network"])
    return [argv for argv in docker.argv() if argv[:1] not in looks]


@pytest.mark.parametrize(
    ("status", "verb"), [("running", "run"), ("restarting", "run"), ("exited", "create")]
)
def test_server_start_replaces_the_old_container_and_keeps_a_stopped_one_down(
    docker, status, verb
) -> None:
    _machine(docker, status)
    assert _server_start() is None

    removed, made = _changes(docker)
    assert removed == ["rm", "-f", SIGLIP_CONTAINER_NAME]
    assert made[0] == verb
    options = list(pairwise(made[: made.index(IMAGE_ID)]))
    assert {("-e", value) for value in OPT_OUT} <= set(options)
    assert ("--pull", "never") in options, "a server start may not download the image"

    assert _server_start() is None
    assert len(_changes(docker)) == 2, "replaced again"


def test_server_start_replaces_it_on_a_machine_that_is_not_a_node(docker, monkeypatch) -> None:
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: None))
    _machine(docker, "running")
    assert _server_start() is None
    assert [argv[0] for argv in _changes(docker)] == ["rm", "run"]


def test_without_the_container_nothing_is_made_or_pulled(docker) -> None:
    _machine(docker, None)
    assert _server_start() is None
    assert ImageSearchSidecar.renew_siglip() is None
    assert _changes(docker) == []


def test_a_container_with_the_opt_out_is_left_alone(docker) -> None:
    _machine(docker, "running", "-e", OPT_OUT[0], "-e", OPT_OUT[1])
    assert _server_start() is None
    assert _changes(docker) == []


def test_when_it_cannot_be_made_anew_the_old_one_is_gone_and_never_started(
    docker, monkeypatch
) -> None:
    """An air-gapped node whose image is gone: no pull, no statistics, and a warning."""
    _machine(docker, "running")
    monkeypatch.setenv("FAKE_DOCKER_RUN_FAILS", "No such image")
    assert _server_start() is False
    assert "No such image" in ImageSearchSidecar.problem
    assert SIGLIP_CONTAINER_NAME not in docker.containers()
    assert "start" not in [argv[0] for argv in docker.argv()]


@pytest.mark.parametrize("way", [_server_start, ImageSearchSidecar.start_siglip])
def test_an_old_container_that_cannot_be_removed_is_not_started(docker, monkeypatch, way) -> None:
    _machine(docker, "exited")
    monkeypatch.setenv("FAKE_DOCKER_RM_FAILS", "permission denied")
    assert way() is False
    assert "permission denied" in ImageSearchSidecar.problem
    assert [argv[0] for argv in _changes(docker)] == ["rm"]


def test_the_image_service_is_still_started_when_siglip_fails(docker, monkeypatch) -> None:
    _machine(docker, "exited")
    subprocess.run(["docker", "rm", "-f", IMAGE_SEARCH_CONTAINER_NAME], check=True)
    monkeypatch.setenv("FAKE_DOCKER_RM_FAILS", "permission denied")
    started = []
    monkeypatch.setattr(
        ImageSearchSidecar, "start", classmethod(lambda cls, *a, **k: started.append(k) is None)
    )
    assert _server_start() is False
    assert started == [{"siglip": False, "wait": False}]
    assert "permission denied" in ImageSearchSidecar.problem


def test_docker_that_does_not_answer_is_not_taken_for_no_container(monkeypatch) -> None:
    def refused(argv, **_):
        return subprocess.CompletedProcess(argv, 1, "", "permission denied ... docker.sock")

    monkeypatch.setattr(subprocess, "run", refused)
    assert ImageSearchSidecar.renew_siglip() is False
    assert "docker.sock" in ImageSearchSidecar.problem


@pytest.mark.parametrize(("breaks", "code"), [(None, 0), ("permission denied", 1)])
def test_images_renew_replaces_it_and_says_so(docker, monkeypatch, capsys, breaks, code) -> None:
    _machine(docker, "running")
    if breaks:
        monkeypatch.setenv("FAKE_DOCKER_RM_FAILS", breaks)
    monkeypatch.setattr(sys, "argv", ["ragon-admin", "images", "renew"])
    with pytest.raises(SystemExit) as ended:
        cli.DreamferenceCLIController.run_cli(["images", "renew"])
    assert ended.value.code == code
    said = capsys.readouterr().out
    assert (breaks or "usage statistics") in said


@pytest.mark.skipif(sys.platform == "win32", reason="runs the container's command on this machine")
@pytest.mark.parametrize("status", ["running", "exited"])
def test_the_replaced_container_starts_offline_with_cached_weights(
    docker, tmp_path, status
) -> None:
    _machine(docker, status)
    assert _server_start() is None
    made = _changes(docker)[1]
    _siglip_cache(tmp_path / "hf")

    assert _siglip_start(tmp_path, tmp_path / "hf", made, IMAGE_ID)["offline"] == "1"
