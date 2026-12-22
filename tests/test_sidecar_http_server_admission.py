"""The admission lock of the sidecar HTTP server: one request at a time, the rest get a 503."""

import contextlib
import json
import socket
import threading
from http.server import BaseHTTPRequestHandler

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


def _ask(address: tuple[str, int]) -> bytes:
    with socket.create_connection(address, timeout=3) as conn:
        conn.sendall(REQUEST)
        chunks = []
        while chunk := conn.recv(4096):
            chunks.append(chunk)
    return b"".join(chunks)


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
    class Failing(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            raise RuntimeError("boom")

        def log_message(self, *args: object) -> None:
            pass

        def handle_one_request(self) -> None:
            raise RuntimeError("boom")

    monkeypatch.setattr(sidecar_http_server, "ADMISSION_SECONDS", 0.5)
    server = SidecarHTTPServer(("127.0.0.1", 0), Failing)
    server.handle_error = lambda *a: None  # type: ignore[method-assign]
    serving = threading.Thread(target=server.serve_forever, daemon=True)
    serving.start()
    try:
        for _ in range(3):
            # The handler never reads the request, so the close may reach the client as a reset
            # (Windows: ConnectionAbortedError). Only the lock is under test here.
            with contextlib.suppress(ConnectionError):
                _ask(server.server_address)
        assert server._active.acquire(timeout=1)
        server._active.release()
    finally:
        server.shutdown()
        server.server_close()
        serving.join(3)
