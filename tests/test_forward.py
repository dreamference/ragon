"""Unit tests for askevals/forward.py (mocked I/O only)."""

from __future__ import annotations

import asyncio
import importlib.util
import sys
from pathlib import Path

import pytest

PATH = Path(__file__).resolve().parents[1] / "scripts" / "ask_evals" / "askevals" / "forward.py"
_spec = importlib.util.spec_from_file_location("ask_evals_forward", PATH)
forward = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(forward)


class FakeReader:
    def __init__(self, chunks: list[bytes], error: Exception | None = None) -> None:
        self.chunks, self.error = list(chunks), error

    async def read(self, _size: int) -> bytes:
        if self.error:
            raise self.error
        return self.chunks.pop(0) if self.chunks else b""


class FakeWriter:
    def __init__(self) -> None:
        self.data, self.closed = b"", False

    def write(self, data: bytes) -> None:
        self.data += data

    async def drain(self) -> None: ...

    def close(self) -> None:
        self.closed = True


def test_pipe_copies_all_chunks_then_closes() -> None:
    writer = FakeWriter()
    asyncio.run(forward._pipe(FakeReader([b"ab", b"cd"]), writer))
    assert (writer.data, writer.closed) == (b"abcd", True)


@pytest.mark.parametrize("error", [ConnectionResetError(), OSError()])
def test_pipe_swallows_read_errors_and_closes(error: Exception) -> None:
    writer = FakeWriter()
    asyncio.run(forward._pipe(FakeReader([], error), writer))
    assert (writer.data, writer.closed) == (b"", True)


def test_join_closes_client_when_opener_fails() -> None:
    client = FakeWriter()

    async def opener():
        raise ConnectionRefusedError

    asyncio.run(forward._join(FakeReader([b"x"]), client, opener))
    assert client.closed


def test_join_pipes_both_directions() -> None:
    client, upstream = FakeWriter(), FakeWriter()

    async def opener():
        return FakeReader([b"reply"]), upstream

    asyncio.run(forward._join(FakeReader([b"request"]), client, opener))
    assert (upstream.data, client.data) == (b"request", b"reply")
    assert client.closed and upstream.closed


class StopServingError(Exception): ...


class FakeServer:
    async def __aenter__(self) -> FakeServer:
        return self

    async def __aexit__(self, *_exc: object) -> None: ...

    async def serve_forever(self) -> None:
        raise StopServingError


@pytest.mark.skipif(sys.platform == "win32", reason="Windows has no unix-socket server in asyncio")
def test_serve_unix_replaces_stale_socket_and_sets_ready(monkeypatch, tmp_path) -> None:
    sock = tmp_path / "s.sock"
    sock.write_text("stale")

    async def fake_start(handler, path):
        Path(path).write_text("new")
        return FakeServer()

    monkeypatch.setattr(forward.asyncio, "start_unix_server", fake_start)

    ready = asyncio.Event()
    with pytest.raises(StopServingError):
        asyncio.run(forward.serve_unix(str(sock), "example.invalid", 80, ready))
    assert ready.is_set()
    assert sock.stat().st_mode & 0o777 == 0o600


def test_serve_tcp_listens_on_loopback(monkeypatch) -> None:
    seen = {}

    async def fake_start(handler, host, port):
        seen.update(host=host, port=port)
        return FakeServer()

    monkeypatch.setattr(forward.asyncio, "start_server", fake_start)
    with pytest.raises(StopServingError):
        asyncio.run(forward.serve_tcp(9000, "/tmp/node-a.sock"))
    assert seen == {"host": "127.0.0.1", "port": 9000}


def test_main_dispatches_modes(monkeypatch) -> None:
    calls = []
    monkeypatch.setattr(forward.asyncio, "run", lambda coro: coro.close() or calls.append(1))
    assert forward.main(["unix", "/tmp/node-a.sock", "example.invalid", "80"]) == 0
    assert forward.main(["tcp", "9000", "/tmp/node-a.sock"]) == 0
    assert calls == [1, 1]


@pytest.mark.parametrize("argv", [[], ["unix", "a"], ["tcp", "1"], ["bogus", "1", "2"]])
def test_main_usage_on_bad_args(argv, capsys) -> None:
    assert forward.main(argv) == 2
    assert "forward.py" in capsys.readouterr().err
