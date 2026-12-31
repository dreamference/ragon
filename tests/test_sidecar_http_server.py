"""Unit tests for SidecarHTTPServer connection admission and read deadlines."""

import socket
from collections.abc import Callable
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Final
from unittest.mock import MagicMock, call

import pytest

from dreamference.chat import sidecar_http_server as mod
from dreamference.chat.sidecar_http_server import SidecarHTTPServer

LISTEN_ADDR: Final[tuple[str, int]] = ("node-a.example.invalid", 8080)
CLIENT_ADDR: Final[tuple[str, int]] = ("client-a.example.invalid", 50000)


def _server(monkeypatch: pytest.MonkeyPatch) -> SidecarHTTPServer:
    monkeypatch.setattr(ThreadingHTTPServer, "__init__", lambda self, address, handler: None)
    return SidecarHTTPServer(LISTEN_ADDR, BaseHTTPRequestHandler)


def test_constants_and_queue_size() -> None:
    assert mod.ADMISSION_SECONDS == 0.05
    assert mod.READ_SECONDS == 15.0
    assert mod.BUSY_BODY == b'{"error":"sidecar busy"}'
    assert mod.BUSY == (
        b"HTTP/1.0 503 Service Unavailable\r\nConnection: close\r\n"
        b"Content-Type: application/json\r\nContent-Length: 24\r\n\r\n" + mod.BUSY_BODY
    )
    assert SidecarHTTPServer.request_queue_size == 128
    assert issubclass(SidecarHTTPServer, ThreadingHTTPServer)


def test_init_installs_lock_before_binding(monkeypatch: pytest.MonkeyPatch) -> None:
    seen: list[tuple[bool, tuple[str, int], Callable[..., BaseHTTPRequestHandler]]] = []
    monkeypatch.setattr(
        ThreadingHTTPServer,
        "__init__",
        lambda self, a, h: seen.append(
            (hasattr(self, "_active") and not self._active.locked(), a, h)
        ),
    )
    srv = SidecarHTTPServer(LISTEN_ADDR, BaseHTTPRequestHandler)
    assert seen == [(True, LISTEN_ADDR, BaseHTTPRequestHandler)]
    assert not srv._active.locked()


def test_process_request_admits_and_hands_off_lock(monkeypatch: pytest.MonkeyPatch) -> None:
    srv = _server(monkeypatch)
    super_proc = MagicMock()
    monkeypatch.setattr(ThreadingHTTPServer, "process_request", super_proc)
    conn = MagicMock(spec=socket.socket)
    srv.process_request(conn, CLIENT_ADDR)
    conn.settimeout.assert_called_once_with(mod.READ_SECONDS)
    super_proc.assert_called_once_with(conn, CLIENT_ADDR)
    assert srv._active.locked()
    srv._active.release()


class _InlineThread:
    """Runs the refusal's drain on the caller's thread."""

    def __init__(self, target, args=(), daemon=None) -> None:
        self.run = lambda: target(*args)

    def start(self) -> None:
        self.run()


@pytest.mark.parametrize("failure", [None, BrokenPipeError("closed")])
def test_process_request_busy_and_oserror(
    monkeypatch: pytest.MonkeyPatch, failure: OSError | None
) -> None:
    srv = _server(monkeypatch)
    lock, shutdown, super_proc = MagicMock(), MagicMock(), MagicMock()
    lock.acquire.return_value = False
    monkeypatch.setattr(srv, "_active", lock)
    monkeypatch.setattr(srv, "shutdown_request", shutdown)
    monkeypatch.setattr(ThreadingHTTPServer, "process_request", super_proc)
    monkeypatch.setattr(mod.threading, "Thread", _InlineThread)

    conn = MagicMock(spec=socket.socket)
    conn.sendall.side_effect = failure
    conn.makefile.return_value.__enter__.return_value.read1.return_value = b""
    srv.process_request(conn, CLIENT_ADDR)
    lock.acquire.assert_called_once_with(timeout=mod.ADMISSION_SECONDS)
    conn.sendall.assert_called_once_with(mod.BUSY)
    assert call(mod.READ_SECONDS) not in conn.settimeout.call_args_list
    super_proc.assert_not_called()
    shutdown.assert_called_once_with(conn)
    # The place among the refusals is free again, whether the answer went out or not.
    assert srv._refusals._value == mod.MAX_REFUSALS


@pytest.mark.parametrize("failure", [None, BrokenPipeError("closed")])
def test_process_request_without_a_free_place_never_waits_for_the_client(
    monkeypatch: pytest.MonkeyPatch, failure: OSError | None
) -> None:
    monkeypatch.setattr(mod, "MAX_REFUSALS", 0)
    monkeypatch.setattr(mod, "PLACE_SECONDS", 0.05)
    srv = _server(monkeypatch)
    lock, shutdown, super_proc, thread = MagicMock(), MagicMock(), MagicMock(), MagicMock()
    lock.acquire.return_value = False
    monkeypatch.setattr(srv, "_active", lock)
    monkeypatch.setattr(srv, "shutdown_request", shutdown)
    monkeypatch.setattr(ThreadingHTTPServer, "process_request", super_proc)
    monkeypatch.setattr(mod.threading, "Thread", thread)

    conn = MagicMock(spec=socket.socket)
    conn.send.side_effect = failure
    srv.process_request(conn, CLIENT_ADDR)
    conn.setblocking.assert_called_once_with(False)
    conn.send.assert_called_once_with(mod.BUSY)
    conn.settimeout.assert_not_called()
    thread.assert_not_called()
    super_proc.assert_not_called()
    shutdown.assert_called_once_with(conn)


def test_process_request_releases_lock_on_base_exception(monkeypatch: pytest.MonkeyPatch) -> None:
    srv = _server(monkeypatch)
    monkeypatch.setattr(
        ThreadingHTTPServer, "process_request", MagicMock(side_effect=KeyboardInterrupt("abort"))
    )
    with pytest.raises(KeyboardInterrupt, match="abort"):
        srv.process_request(MagicMock(spec=socket.socket), CLIENT_ADDR)
    assert not srv._active.locked()


def test_process_request_thread_deadline_and_cleanup(monkeypatch: pytest.MonkeyPatch) -> None:
    srv = _server(monkeypatch)
    timer = MagicMock()
    timer_cls = MagicMock(return_value=timer)
    monkeypatch.setattr(mod.threading, "Timer", timer_cls)
    monkeypatch.setattr(ThreadingHTTPServer, "process_request_thread", MagicMock())

    conn = MagicMock(spec=socket.socket)
    assert srv._active.acquire(blocking=False)
    srv.process_request_thread(conn, CLIENT_ADDR)
    assert timer_cls.call_args[0][0] == mod.READ_SECONDS
    timer.start.assert_called_once_with()
    timer.cancel.assert_called_once_with()
    assert not srv._active.locked()

    end_read = timer_cls.call_args[0][1]
    end_read()
    conn.shutdown.assert_called_once_with(socket.SHUT_RD)
    conn.shutdown.side_effect = OSError("closed")
    end_read()


def test_process_request_thread_releases_on_error(monkeypatch: pytest.MonkeyPatch) -> None:
    srv = _server(monkeypatch)
    timer = MagicMock()
    monkeypatch.setattr(mod.threading, "Timer", MagicMock(return_value=timer))
    monkeypatch.setattr(
        ThreadingHTTPServer, "process_request_thread", MagicMock(side_effect=RuntimeError("boom"))
    )
    assert srv._active.acquire(blocking=False)
    with pytest.raises(RuntimeError, match="boom"):
        srv.process_request_thread(MagicMock(spec=socket.socket), CLIENT_ADDR)
    timer.cancel.assert_called_once_with()
    assert not srv._active.locked()
