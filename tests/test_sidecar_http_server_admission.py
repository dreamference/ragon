"""The admission lock of the sidecar HTTP server: one request at a time, the rest get a 503."""

import json
import socket
import struct
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler

import pytest

from dreamference.chat import sidecar_http_server
from dreamference.chat.sidecar_http_server import BUSY, BUSY_BODY, SidecarHTTPServer

REQUEST = b"GET / HTTP/1.0\r\n\r\n"
WAIT_SECONDS = 60


def _handler(entered: threading.Event, release: threading.Event) -> type[BaseHTTPRequestHandler]:
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            entered.set()
            assert release.wait(WAIT_SECONDS), "the test never released the admitted handler"
            self.send_response(200)
            self.send_header("Content-Length", "2")
            self.end_headers()
            self.wfile.write(b"ok")

        def log_message(self, *args: object) -> None:
            pass

    return Handler


def _has_full_reply(raw: bytes) -> bool:
    head, sep, body = raw.partition(b"\r\n\r\n")
    if not sep:
        return False
    for line in head.split(b"\r\n")[1:]:
        key, colon, value = line.partition(b":")
        if colon and key.strip().lower() == b"content-length":
            return len(body) >= int(value.strip())
    return False


def _read_reply(conn: socket.socket, got_data: threading.Event | None = None) -> bytes:
    chunks: list[bytes] = []
    try:
        while chunk := conn.recv(4096):
            chunks.append(chunk)
            if got_data is not None:
                got_data.set()
            if _has_full_reply(b"".join(chunks)):
                break
    except ConnectionResetError:
        if not _has_full_reply(b"".join(chunks)):
            raise
    return b"".join(chunks)


def _ask(address: tuple[str, int], got_data: threading.Event | None = None) -> bytes:
    with socket.create_connection(address, timeout=WAIT_SECONDS) as conn:
        conn.sendall(REQUEST)
        return _read_reply(conn, got_data)


def test_busy_reply_is_a_well_formed_503_with_matching_length():
    head, _, body = BUSY.partition(b"\r\n\r\n")
    assert head.startswith(b"HTTP/1.0 503")
    assert body == BUSY_BODY
    assert f"Content-Length: {len(BUSY_BODY)}".encode() in head
    assert json.loads(body) == {"error": "sidecar busy"}


def test_second_connection_is_refused_while_one_is_running_then_slot_is_freed(monkeypatch):
    monkeypatch.setattr(sidecar_http_server, "ADMISSION_SECONDS", 0.05)
    entered, release = threading.Event(), threading.Event()
    finished = threading.Event()

    class Recording(SidecarHTTPServer):
        def process_request_thread(self, request, client_address):
            super().process_request_thread(request, client_address)
            finished.set()

    server = Recording(("127.0.0.1", 0), _handler(entered, release))
    serving = threading.Thread(target=server.serve_forever, daemon=True)
    serving.start()
    first: list[bytes] = []
    asker = threading.Thread(target=lambda: first.append(_ask(server.server_address)))
    asker.start()
    try:
        assert entered.wait(WAIT_SECONDS)
        assert _ask(server.server_address) == BUSY
        release.set()
        asker.join(WAIT_SECONDS)
        assert first and first[0].endswith(b"ok")
        # A complete reply can arrive before worker cleanup releases the admission slot.
        assert finished.wait(WAIT_SECONDS)
        # The admission lock was released: a later request is served, not refused.
        assert _ask(server.server_address).endswith(b"ok")
    finally:
        release.set()
        server.shutdown()
        server.server_close()
        asker.join(WAIT_SECONDS)
        serving.join(3)


def test_lock_is_released_when_the_handler_fails(monkeypatch):
    failed: list[str] = []

    class Failing(BaseHTTPRequestHandler):
        def log_message(self, *args: object) -> None:
            pass

        def handle_one_request(self) -> None:
            # Read the whole request first: closing with unread bytes can reset the connection.
            while self.rfile.readline() not in (b"\r\n", b""):
                pass
            failed.append("")
            raise RuntimeError("boom")

    monkeypatch.setattr(sidecar_http_server, "ADMISSION_SECONDS", 0.5)
    server = SidecarHTTPServer(("127.0.0.1", 0), Failing)
    server.handle_error = lambda *a: None  # type: ignore[method-assign]
    serving = threading.Thread(target=server.serve_forever, daemon=True)
    serving.start()
    try:
        for _ in range(3):
            assert _ask(server.server_address) == b""
        assert len(failed) == 3
        assert server._active.acquire(timeout=1)
        server._active.release()
    finally:
        server.shutdown()
        server.server_close()
        serving.join(3)


def _serve_and_reset(
    listener: socket.socket, payload: bytes, client_got_data: threading.Event
) -> None:
    conn, _ = listener.accept()
    with conn:
        conn.settimeout(3)
        conn.recv(1, socket.MSG_PEEK)
        if payload:
            conn.sendall(payload)
            if sys.platform == "win32":
                # Windows drops what a reset finds unread (WinError 10054 at the first read, #3642):
                # the reset waits until the client holds the reply. Elsewhere it comes at once.
                assert client_got_data.wait(3), "the client never read the reply"
        conn.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))


def test_ask_reads_busy_reply_when_unread_request_resets_close():
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        got_data = threading.Event()
        peer = threading.Thread(
            target=_serve_and_reset, args=(listener, BUSY, got_data), daemon=True
        )
        peer.start()
        assert _ask(listener.getsockname(), got_data) == BUSY
        peer.join(3)

    truncated = BUSY[: len(BUSY) - 4]
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        got_data = threading.Event()
        peer = threading.Thread(
            target=_serve_and_reset, args=(listener, truncated, got_data), daemon=True
        )
        peer.start()
        with pytest.raises(ConnectionResetError):
            _ask(listener.getsockname(), got_data)
        peer.join(3)


def _busy_server(monkeypatch):
    monkeypatch.setattr(sidecar_http_server, "ADMISSION_SECONDS", 0.05)
    entered, release = threading.Event(), threading.Event()
    server = SidecarHTTPServer(("127.0.0.1", 0), _handler(entered, release))
    serving = threading.Thread(target=server.serve_forever, daemon=True)
    serving.start()
    first = threading.Thread(target=lambda: _ask(server.server_address), daemon=True)
    first.start()
    assert entered.wait(3)
    return server, release, serving


def _stop(server, release, serving):
    release.set()
    server.shutdown()
    server.server_close()
    serving.join(3)


def _unread(request: socket.socket) -> bytes:
    """The first byte the server has not read, or nothing. Portable: Windows has no MSG_DONTWAIT."""
    try:
        request.setblocking(False)
        return request.recv(1, socket.MSG_PEEK)
    except OSError:
        return b""


def test_a_refused_client_that_reads_late_still_gets_the_503_and_a_clean_close(monkeypatch):
    # bug #3764: the refusal was closed with the request unread, which resets the connection; a
    # Windows client then loses the 503 (WinError 10054). A Linux client keeps the data it was
    # sent before the reset, so the test also looks at what the server left unread when it closed.
    # bug #3807: the look must work without the POSIX-only flag, as on Windows.
    monkeypatch.delattr(socket, "MSG_DONTWAIT", raising=False)
    unread: list[bytes] = []
    closed = threading.Event()

    class Recording(SidecarHTTPServer):
        def shutdown_request(self, request):
            unread.append(_unread(request))
            super().shutdown_request(request)
            closed.set()

    monkeypatch.setattr(sidecar_http_server, "ADMISSION_SECONDS", 0.05)
    entered, release = threading.Event(), threading.Event()
    server = Recording(("127.0.0.1", 0), _handler(entered, release))
    serving = threading.Thread(target=server.serve_forever, daemon=True)
    serving.start()
    threading.Thread(target=lambda: _ask(server.server_address), daemon=True).start()
    try:
        assert entered.wait(WAIT_SECONDS)
        unread.clear()
        closed.clear()
        with socket.create_connection(server.server_address, timeout=WAIT_SECONDS) as conn:
            conn.sendall(b"POST / HTTP/1.0\r\nContent-Length: 100000\r\n\r\n" + b"x" * 100000)
            conn.shutdown(socket.SHUT_WR)
            # Read late by construction: the refusing worker has already closed its socket.
            assert closed.wait(WAIT_SECONDS)
            raw = b""
            while chunk := conn.recv(65536):
                raw += chunk
        assert raw == BUSY
        assert unread == [b""], "the refused request was closed with bytes unread"
    finally:
        _stop(server, release, serving)


def test_a_refused_endless_sender_neither_blocks_the_accept_loop_nor_is_kept(monkeypatch):
    monkeypatch.setattr(sidecar_http_server, "DRAIN_SECONDS", 0.5)
    server, release, serving = _busy_server(monkeypatch)
    try:
        with socket.create_connection(server.server_address, timeout=3) as slow:
            slow.sendall(b"POST / HTTP/1.0\r\n")
            started = time.monotonic()
            assert _ask(server.server_address) == BUSY  # the loop still answers at once
            assert time.monotonic() - started < 0.4
            slow.settimeout(3)
            # the slow sender is let go after the drain limit, its 503 already read
            assert slow.recv(4096) == BUSY
            assert slow.recv(4096) == b""
            assert time.monotonic() - started < 2.5
    finally:
        _stop(server, release, serving)


def _read_all(conn: socket.socket) -> bytes:
    raw = b""
    while chunk := conn.recv(65536):
        raw += chunk
    return raw


def test_refusals_in_flight_are_bounded(monkeypatch):
    # Long enough that only the client's close can end a drain within this test.
    monkeypatch.setattr(sidecar_http_server, "DRAIN_SECONDS", 30.0)
    monkeypatch.setattr(sidecar_http_server, "MAX_REFUSALS", 2)
    monkeypatch.setattr(sidecar_http_server, "PLACE_SECONDS", 0.05)
    server, release, serving = _busy_server(monkeypatch)
    drain = server._drain_refusal
    close = server.shutdown_request
    draining: list[int] = []
    closed: list[int] = []
    drained = threading.Semaphore(0)

    def recording_drain(request):
        draining.append(request.getpeername()[1])
        drain(request)
        drained.release()

    def recording_close(request):
        try:
            port = request.getpeername()[1]
        except OSError:
            port = 0  # a drain ends after the client has left
        close(request)
        closed.append(port)

    monkeypatch.setattr(server, "_drain_refusal", recording_drain)
    monkeypatch.setattr(server, "shutdown_request", recording_close)
    held: list[socket.socket] = []

    def refused() -> int:
        # One at a time, each answer read before the next connects: the backlog holds only 5.
        conn = socket.create_connection(server.server_address, timeout=3)
        held.append(conn)
        assert _read_all(conn) == BUSY
        return conn.getsockname()[1]

    try:
        ports = [refused() for _ in range(6)]
        # the accept thread handles one connection at a time: a seventh answer means the sixth is done
        ports.append(refused())
        assert draining == ports[:2]
        assert closed[:4] == ports[2:6], "a refusal that found no place in time is closed at once"
        for conn in held:
            conn.close()
        assert drained.acquire(timeout=3)
        assert drained.acquire(timeout=3)
        # the places are free again: the next refusal is drained, not closed at once
        later = refused()
        assert draining == [*ports[:2], later]
    finally:
        for conn in held:
            conn.close()
        _stop(server, release, serving)
