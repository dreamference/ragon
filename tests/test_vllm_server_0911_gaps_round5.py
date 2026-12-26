"""0.9.11 changes in the vllm_server package that earlier test files left uncovered."""

import asyncio
import base64
import json
import pathlib
import signal

import pytest

from dreamference.vllm_server import psi_watchdog
from dreamference.vllm_server.adapter_serving import AdapterServing
from dreamference.vllm_server.model_gate_auth import UPDATE_PATH, ModelGateAuth
from dreamference.vllm_server.model_gate_compat import ModelGateCompat
from dreamference.vllm_server.psi_watchdog import MemoryPressureWatchdog


def b64(obj) -> str:
    return base64.urlsafe_b64encode(json.dumps(obj).encode()).decode().rstrip("=")


@pytest.mark.parametrize(
    ("header", "expected"),
    [
        ({"alg": "RS256", "kid": "k1"}, "k1"),
        ({"alg": "RS256"}, None),
        ({"kid": 7}, None),
        ({"kid": "k" * 65}, None),
        ({"kid": "k" * 64}, "k" * 64),
        ({"kid": "clé"}, None),
        (["kid"], None),
    ],
)
def test_token_kid_accepts_only_a_short_ascii_string(header, expected):
    assert ModelGateAuth.token_kid(f"{b64(header)}.e30.sig") == expected


@pytest.mark.parametrize("token", ["", "!!!.x.y", "bm90LWpzb24.x.y"])
def test_token_kid_of_a_malformed_header_is_none(token):
    assert ModelGateAuth.token_kid(token) is None


class Peer:
    """An accounts stand-in that answers one connection with the given bytes."""

    def __init__(self, answer: bytes):
        self.answer = answer
        self.server = None
        self.requests: list[bytes] = []

    async def handle(self, reader, writer):
        self.requests.append(await reader.readuntil(b"\r\n\r\n"))
        writer.write(self.answer)
        await writer.drain()
        writer.close()

    async def start(self):
        self.server = await asyncio.start_server(self.handle, "127.0.0.1", 0)
        return self.server.sockets[0].getsockname()[:2]


def fetch_update(answer: bytes):
    async def run():
        peer = Peer(answer)
        host, port = await peer.start()
        try:
            return await ModelGateAuth(".", (host, port)).fetch(UPDATE_PATH)
        finally:
            peer.server.close()
            await peer.server.wait_closed()

    return asyncio.run(run())


def test_the_update_policy_answer_is_read_to_its_end_when_small():
    body = b'{"allow": true}'
    answer = b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\n\r\n" % len(body) + body
    assert fetch_update(answer) == (200, {"allow": True})


def test_an_update_policy_answer_over_8_kib_is_refused():
    answer = b"HTTP/1.1 200 OK\r\n\r\n" + b"x" * 9000
    with pytest.raises(OSError, match="too large"):
        fetch_update(answer)


def test_no_plugin_list_stub_is_answered_by_the_gate(monkeypatch):
    user = {"id": "u1", "username": "alice", "role": "user"}
    for tail in ("plugins/list", "plugins/featured", "plugins/installed"):
        assert ModelGateCompat.stub(tail, user) is None
    assert ModelGateCompat.stub("plugins", user) is not None


def test_a_platform_without_sigkill_leaves_the_kill_to_docker(tmp_path, monkeypatch):
    """Such a platform has no cgroup.kill either; the container is stopped by its ID."""
    sent, asked = [], []
    monkeypatch.delattr(signal, "SIGKILL", raising=False)
    monkeypatch.setattr(psi_watchdog.os, "kill", lambda pid, sig: sent.append((pid, sig)))
    wd = MemoryPressureWatchdog("test-container")
    wd._cgroup = str(tmp_path)
    wd._probe_direct_kill()
    wd._container_id = "abc123"
    monkeypatch.setattr(wd, "_docker_api", lambda *a, **k: asked.append(a) or True)
    monkeypatch.setattr(psi_watchdog.subprocess, "run", lambda *a, **k: None)
    assert wd._kill() is True
    assert sent == [] and asked == [(psi_watchdog.DOCKER_KILL_ACTION,)]


def test_on_windows_the_adapter_link_is_made_to_a_directory(tmp_path, monkeypatch):
    hub = tmp_path / "hub"
    hub.mkdir()
    calls = []

    class Link:
        def symlink_to(self, target, target_is_directory=False):
            calls.append((target, target_is_directory))

    class Hub:
        def glob(self, pattern):
            return []

        def __truediv__(self, name):
            return Link()

    monkeypatch.setattr(
        "dreamference.vllm_server.adapter_serving.ModelDownloader.get_hf_cache_dir", lambda: Hub()
    )
    monkeypatch.setattr("dreamference.vllm_server.adapter_serving.os.name", "nt")
    monkeypatch.setattr("dreamference.vllm_server.adapter_serving.Path", pathlib.PureWindowsPath)
    AdapterServing.link_library([{"name": "rust", "snapshot": "models--x/snapshots/abc"}])
    assert calls == [("models--x\\snapshots\\abc", True)]


def test_a_posix_absolute_snapshot_is_outside_the_hub_whatever_the_platform(tmp_path, monkeypatch):
    monkeypatch.setattr(
        "dreamference.vllm_server.adapter_serving.ModelDownloader.get_hf_cache_dir",
        lambda: tmp_path,
    )
    monkeypatch.setattr("dreamference.vllm_server.adapter_serving.Path", pathlib.PureWindowsPath)
    with pytest.raises(OSError, match="outside the hub"):
        AdapterServing.link_library([{"name": "far", "snapshot": "/elsewhere/far"}])
