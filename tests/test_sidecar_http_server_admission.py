"""The admission lock of the sidecar HTTP server: one request at a time, the rest get a 503."""

import json
import socket
import struct
import sys
import threading
from http.server import BaseHTTPRequestHandler

import pytest

from dreamference.chat import sidecar_http_server
from dreamference.chat.sidecar_http_server import BUSY, BUSY_BODY, SidecarHTTPServer

REQUEST = b"GET / HTTP/1.0\r\n\r\n"


def _handler(entered: threading.Event, release: threading.Event) -> type[BaseHTTPRequestHandler]:
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            entered.set()
            release.wait(5)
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
    with socket.create_connection(address, timeout=3) as conn:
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
    server = SidecarHTTPServer(("127.0.0.1", 0), _handler(entered, release))
    serving = threading.Thread(target=server.serve_forever, daemon=True)
    serving.start()
    try:
        first: list[bytes] = []
        asker = threading.Thread(target=lambda: first.append(_ask(server.server_address)))
        asker.start()
        assert entered.wait(3)
        assert _ask(server.server_address) == BUSY
        release.set()
        asker.join(5)
        assert first and first[0].endswith(b"ok")
        # The admission lock was released: a later request is served, not refused.
        assert _ask(server.server_address).endswith(b"ok")
    finally:
        release.set()
        server.shutdown()
        server.server_close()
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
