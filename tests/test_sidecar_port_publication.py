"""Check node startup when Docker creates the container but cannot publish its host port."""

import errno
import socket
import subprocess
import sys
from dataclasses import replace

import pytest

from dreamference.chat import (
    api_sidecars,
    google_service,
    image_search_sidecar,
    searxng_sidecar,
    speech_sidecar,
)
from dreamference.chat.sidecar_network import SidecarNetwork
from dreamference.cli.searxng_command import SearxngCommand
from dreamference.runner import docs_index_setup
from tests.conftest import REAL_GOOGLE_SERVICE_START
from tests.test_cli_sidecar_real_commands import docker, image_dirs  # noqa: F401 - fixtures
from tests.test_service_port_conflicts import DEADLINE, LOCAL, REMEDY, MissingAdviceError


class ContainerLeftError(AssertionError):
    """The manager did not remove the container after publication failed."""


def fail_publication(monkeypatch, occupied, replaced=False):
    """Exercise the emitted mapping in a child, with the daemon's create-before-bind ordering."""
    run = subprocess.run
    attempts = []
    bind = """
import socket, sys
with socket.socket() as sock:
    try:
        sock.bind((sys.argv[1], int(sys.argv[2])))
    except OSError as error:
        print(error.errno)
"""

    def docker_run(argv, **kwargs):
        if argv[:2] != ["docker", "run"] or "-p" not in argv:
            return run(argv, **kwargs)
        mappings = [argv[i + 1] for i, arg in enumerate(argv) if arg == "-p"]
        for mapping in mappings:
            host, port, _ = mapping.rsplit(":", 2)
            if int(port) != occupied:
                continue
            assert host == LOCAL
            probe = run(
                [sys.executable, "-c", bind, host, port],
                capture_output=True,
                text=True,
                timeout=DEADLINE,
                check=True,
            )
            assert probe.stdout.strip() == str(errno.EADDRINUSE), (mapping, probe.stdout)
            name = argv[argv.index("--name") + 1]
            attempts.append(name)
            made = ""
            if "--rm" not in argv:
                create = ["docker", "create", *argv[2:]]
                made = run(create, **{**kwargs, "check": True}).stdout
            if replaced:  # another start wins the name before this one cleans up
                run(["docker", "rm", "-f", name], check=True, capture_output=True)
                run(create, **{**kwargs, "check": True})
            return subprocess.CompletedProcess(
                argv, 125, made, f"Bind for {host}:{port} failed: port is already allocated"
            )
        return run(argv, **kwargs)

    monkeypatch.setattr(subprocess, "run", docker_run)
    return attempts


def api_start(service, port, tmp_path, monkeypatch):
    key = "EMBEDDINGS" if service == "embeddings" else "SPEECH"
    sidecar = replace(getattr(api_sidecars, key), port=port)
    monkeypatch.setattr(api_sidecars, key, sidecar)
    monkeypatch.setattr(docs_index_setup, "DOCS_MODEL_DIR", str(tmp_path))
    for name in api_sidecars.MODEL_FILES:
        (tmp_path / name).touch()
    reason = api_sidecars.ApiSidecars.start(sidecar, pull=False)
    return not reason, reason


def start(service, port, tmp_path, monkeypatch):
    if service in {"embeddings", "tts"}:
        return api_start(service, port, tmp_path, monkeypatch)
    if service == "searxng":
        monkeypatch.setattr(searxng_sidecar, "SEARXNG_HOST_PORT", port)
        return SearxngCommand.run("start") == 0, ""
    if service == "google":
        from dreamference.chat import gmail_credentials

        monkeypatch.setattr(gmail_credentials, "CREDENTIALS_DIR", str(tmp_path / "google"))
        monkeypatch.setattr(google_service, "GOOGLE_HOST_PORT", port)
        return REAL_GOOGLE_SERVICE_START(), google_service.GoogleService.problem
    if service == "speech":
        monkeypatch.setattr(speech_sidecar, "STT_HOST_PORT", port)
        return speech_sidecar.SpeechSidecar.start(
            wait_for_model=False
        ), speech_sidecar.SpeechSidecar.problem
    if service == "siglip":
        assert SidecarNetwork.ensure()
        monkeypatch.setattr(image_search_sidecar, "SIGLIP_PORT", port)
        return (
            image_search_sidecar.ImageSearchSidecar.start_siglip(),
            image_search_sidecar.ImageSearchSidecar.problem,
        )
    assert service == "images"
    monkeypatch.setattr(image_search_sidecar, "IMAGE_SEARCH_HOST_PORT", port)
    ok = image_search_sidecar.ImageSearchSidecar.start(
        f"http://{LOCAL}:1", "fixture", siglip=False, wait=False
    )
    return ok, image_search_sidecar.ImageSearchSidecar.problem


SERVICES = ["searxng", "google", "speech", "images", "siglip", "embeddings", "tts"]


@pytest.mark.parametrize("service", SERVICES)
def test_failed_port_publication(service, tmp_path, monkeypatch, capsys, request, image_dirs):  # noqa: F811 - fixture
    daemon = request.getfixturevalue("docker")
    with socket.socket() as holder:
        holder.bind((LOCAL, 0))
        holder.listen()
        port = holder.getsockname()[1]
        attempts = fail_publication(monkeypatch, port)
        success, reason = start(service, port, tmp_path, monkeypatch)
        assert len(attempts) == 1, (attempts, reason)
        assert not success, (service, reason)
        containers = daemon.containers()
        if attempts[0] in containers:
            raise ContainerLeftError(
                f"{attempts[0]} left {containers[attempts[0]]} after port {port} conflicted"
            )
        out = capsys.readouterr()
        diagnostic = "\n".join((out.out, out.err, reason))
        if str(port) not in diagnostic or not REMEDY.search(diagnostic):
            raise MissingAdviceError(diagnostic)


@pytest.mark.parametrize("service", SERVICES)
def test_the_container_that_took_the_name_since_stays(
    service,
    tmp_path,
    monkeypatch,
    request,
    image_dirs,  # noqa: F811 - fixture
):
    daemon = request.getfixturevalue("docker")
    with socket.create_server((LOCAL, 0)) as holder:
        port = holder.getsockname()[1]
        attempts = fail_publication(monkeypatch, port, replaced=True)
        assert not start(service, port, tmp_path, monkeypatch)[0]
    assert len(attempts) == 1 and attempts[0] in daemon.containers()
