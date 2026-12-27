"""0.9.11 changes in `dreamference.vllm_server` that no other test pins down."""

import asyncio
import socket
from pathlib import Path

import pytest
from test_flash_next_recipe import FLASH_NEXT, start  # noqa: F401  (the fixture)

from dreamference.vllm_server import VLLMServerManager
from dreamference.vllm_server.model_gate_tls import ModelGateTls
from dreamference.vllm_server.psi_watchdog import MemoryPressureWatchdog

DOCKER_CACHE = "/root/.cache/dreamference"
IMAGE = "vllm/vllm-openai:latest"


@pytest.fixture
def tensorized(monkeypatch, tmp_path):
    """A manager whose image has tensorizer and whose host cache lives under `tmp_path`."""
    import dreamference.hardware as hardware

    cache = tmp_path / ".cache" / "dreamference"
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("USERPROFILE", str(tmp_path))
    mgr = VLLMServerManager()
    monkeypatch.setattr(mgr, "image_has_tensorizer", lambda image: True)

    def point(path: Path):
        monkeypatch.setattr(hardware, "get_tensorized_path", lambda model: path)

    return mgr, cache, point


def test_a_tensorized_file_in_the_host_cache_is_addressed_by_its_path_in_the_container(tensorized):
    mgr, cache, point = tensorized
    point(cache / "tensorizer" / "m" / "model.tensors")
    assert mgr._tensorizer_uri("m", IMAGE, True) == f"{DOCKER_CACHE}/tensorizer/m/model.tensors"
    point(cache)
    assert mgr._tensorizer_uri("m", IMAGE, True) == DOCKER_CACHE


def test_a_sibling_directory_sharing_the_cache_prefix_is_not_remapped(tensorized):
    mgr, cache, point = tensorized
    lookalike = cache.parent / "dreamference-other" / "model.tensors"
    point(lookalike)
    assert mgr._tensorizer_uri("m", IMAGE, True) == str(lookalike)


def test_outside_docker_the_host_path_is_kept(tensorized):
    mgr, cache, point = tensorized
    inside = cache / "tensorizer" / "m" / "model.tensors"
    point(inside)
    assert mgr._tensorizer_uri("m", IMAGE, False) == str(inside)


def test_start_server_checks_the_disk_rule_before_the_memory_gate(start, monkeypatch):  # noqa: F811
    import dreamference.hardware.model_disk_check as model_disk_check

    asked = []

    def refuse(model):
        asked.append(model)
        raise SystemExit("weights do not fit the disk rule")

    monkeypatch.setattr(model_disk_check, "check_model_disk", refuse)
    with pytest.raises(SystemExit, match="disk rule"):
        start(113.5)
    assert asked == [FLASH_NEXT]


def test_the_tls_sniff_still_peeks_when_the_loop_cannot_watch_a_socket(monkeypatch):
    """Windows' proactor loop has no add_reader: the peek waits in select on a thread instead."""

    async def scenario() -> bytes:
        loop = asyncio.get_running_loop()

        def no_reader(*args):
            raise NotImplementedError

        monkeypatch.setattr(loop, "add_reader", no_reader)
        server, client = socket.socketpair()
        server.setblocking(False)
        try:
            task = asyncio.ensure_future(ModelGateTls.peek(server))
            await asyncio.sleep(0.05)
            assert not task.done()
            client.sendall(b"\x16\x03")
            return await asyncio.wait_for(task, 5)
        finally:
            server.close()
            client.close()

    first = asyncio.run(scenario())
    assert ModelGateTls.is_tls(first)


def test_the_docker_kill_gives_up_quietly_on_a_platform_without_unix_sockets(monkeypatch):
    from dreamference.vllm_server import psi_watchdog

    monkeypatch.delenv("DOCKER_HOST", raising=False)
    monkeypatch.delattr(psi_watchdog.socket, "AF_UNIX", raising=False)

    def never(*args, **kwargs):
        raise AssertionError("opened a socket")

    monkeypatch.setattr(psi_watchdog.socket, "socket", never)
    watchdog = MemoryPressureWatchdog("c")
    watchdog._container_id = "abc123"
    assert watchdog._kill_via_docker_socket() is False
