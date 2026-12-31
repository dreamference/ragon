"""Every side service answers an upload it refuses, and its caller sees the answer.

Closing a socket with unread bytes resets the connection, and the caller loses the answer. Each body here is
larger than the socket's buffers, so a server that leaves it unread resets the caller while it still sends.
"""

import json
import socket
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest

from dreamference.chat import image_search_service, sidecar_http_server, speech_native
from dreamference.chat.embedding import EmbeddingService
from dreamference.chat.gmail_search_service import GmailSearchService
from dreamference.chat.sidecar_http_server import SidecarHTTPServer
from dreamference.chat.sidecar_request_handler import SidecarRequestHandler

BODY = b"x" * (24 << 20)
LOCAL = "Host: 127.0.0.1"


class _Silent:
    def tokens(self, text: str) -> list[int]:
        return [1]

    def vector(self, tokens: list[int]) -> list[float]:
        return [1.0]


def _embedding() -> ThreadingHTTPServer:
    return EmbeddingService(_Silent()).server("127.0.0.1", 0)


def _gmail() -> ThreadingHTTPServer:
    return GmailSearchService._http_server(("127.0.0.1", 0), "s3cret")


def _images() -> ThreadingHTTPServer:
    handler = type("Handler", (image_search_service._Handler,), {"service": None, "expected": "s"})
    return ThreadingHTTPServer(("127.0.0.1", 0), handler)


def _speech() -> ThreadingHTTPServer:
    return speech_native.make_server(speech_native.StandInTranscriber(), port=0)


@pytest.fixture
def running():
    """Serve a server until the test ends."""
    servers = []

    def start(server: ThreadingHTTPServer) -> tuple[str, int]:
        servers.append(server)
        threading.Thread(target=server.serve_forever, args=(0.01,), daemon=True).start()
        return server.server_address[:2]

    yield start
    for server in servers:
        server.shutdown()
        server.server_close()


def _request(method: str, path: str, *headers: str, length: int = len(BODY)) -> bytes:
    lines = [f"{method} {path} HTTP/1.1", *headers, f"Content-Length: {length}", "", ""]
    return "\r\n".join(lines).encode()


def _all(caller: socket.socket) -> bytes:
    said = b""
    while piece := caller.recv(65536):
        said += piece
    return said


def _answer(said: bytes) -> tuple[int, dict]:
    head, _, body = said.partition(b"\r\n\r\n")
    return int(head.split(b" ")[1]), json.loads(body)


@pytest.mark.parametrize(
    ("make", "path", "headers", "status"),
    [
        (_embedding, "/nowhere", (LOCAL,), 404),
        (_embedding, "/v1/embeddings", (LOCAL,), 413),
        (_gmail, "/nowhere", (LOCAL,), 404),
        (_gmail, "/disconnect", ("Host: other.example.invalid",), 403),
        (_gmail, "/disconnect", (LOCAL, "Origin: http://other.example.invalid"), 403),
        (_gmail, "/disconnect", (LOCAL,), 400),
        (_gmail, "/gmail/send", (LOCAL,), 401),
        (_images, "/nowhere", (LOCAL,), 404),
        (_images, "/search", (LOCAL,), 403),
        (_images, "/search", (LOCAL, "X-Ragon-Image-Token: s"), 400),
        (_speech, "/nowhere", (LOCAL,), 404),
    ],
)
def test_a_refused_upload_gets_its_whole_answer(running, make, path, headers, status):
    with socket.create_connection(running(make()), timeout=20) as caller:
        caller.sendall(_request("POST", path, *headers) + BODY)
        code, body = _answer(_all(caller))
    assert code == status and body["error"]


def test_a_busy_embedding_service_answers_the_upload_that_it_refuses(running, monkeypatch):
    from dreamference.chat.embedding import limits

    monkeypatch.setattr(limits, "WAIT_SECONDS", 0.05)
    service = EmbeddingService(_Silent())
    for _ in range(limits.MAX_REQUESTS):
        service.places.acquire()
    with socket.create_connection(running(service.server("127.0.0.1", 0)), timeout=20) as caller:
        caller.sendall(_request("POST", limits.ROUTE, LOCAL) + BODY)
        assert _answer(_all(caller))[0] == limits.BUSY


@pytest.mark.parametrize("make", [_embedding, _gmail, _images])
def test_a_refused_sender_that_never_finishes_is_let_go(running, make):
    with socket.create_connection(running(make()), timeout=20) as caller:
        started = time.monotonic()
        caller.sendall(_request("POST", "/nowhere", LOCAL) + b"x")
        assert _answer(_all(caller))[0] == 404
        assert time.monotonic() - started < 5


@pytest.mark.parametrize("make", [_gmail, _images])
def test_a_request_without_a_body_is_closed_at_once(running, make):
    with socket.create_connection(running(make()), timeout=20) as caller:
        started = time.monotonic()
        caller.sendall(f"GET /nowhere HTTP/1.1\r\n{LOCAL}\r\n\r\n".encode())
        assert _answer(_all(caller))[0] in (401, 404)
        assert time.monotonic() - started < 0.8, "there was nothing to drain"


def test_an_image_search_that_never_sends_its_body_is_given_up(running, monkeypatch):
    limit = image_search_service._Handler.timeout
    assert limit is not None and 0 < limit <= 60
    monkeypatch.setattr(image_search_service._Handler, "timeout", 0.3)
    head = _request("POST", "/search", LOCAL, "X-Ragon-Image-Token: s", length=100)
    with socket.create_connection(running(_images()), timeout=20) as caller:
        started = time.monotonic()
        caller.sendall(head)
        _all(caller)
        assert time.monotonic() - started < 5


def test_the_speech_server_serves_the_next_caller_while_it_drops_a_refused_upload(running):
    address = running(_speech())
    with socket.create_connection(address, timeout=20) as refused:
        # Refused on its headers, and still sending: its rest is being dropped meanwhile.
        refused.sendall(_request("POST", "/v1/audio/transcriptions", LOCAL, length=1 << 40) + b"x")
        said = refused.recv(12)
        with socket.create_connection(address, timeout=20) as following:
            following.sendall(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            code, body = _answer(_all(following))
        assert (code, body.get("status")) == (200, "ok"), "the next caller was told that it is busy"
        refused.sendall(BODY)
        assert _answer(said + _all(refused))[0] == 413


def test_a_sidecar_admits_one_request_for_each_connection(running):
    served: list[str] = []

    class KeepsOpen(SidecarRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args: object) -> None:
            """Stays quiet."""

        def do_GET(self) -> None:  # noqa: N802 - the server calls it by this name
            served.append(self.path)
            self.server.answering()
            self.send_response(200)
            self.send_header("Content-Length", "2")
            self.end_headers()
            self.wfile.write(b"ok")

    ask = "GET /{} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
    with socket.create_connection(
        running(SidecarHTTPServer(("127.0.0.1", 0), KeepsOpen)), timeout=5
    ) as caller:
        caller.sendall(ask.format("one").encode())
        said = _all(caller)  # ends: the server closes, though nothing asked it to
    assert said.endswith(b"ok") and served == ["/one"]


def test_callers_are_held_while_a_sidecar_is_late_to_accept():
    class Quick(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            self.server.answering()
            self.send_response(200)
            self.send_header("Content-Length", "2")
            self.end_headers()
            self.wfile.write(b"ok")

        def log_message(self, *args: object) -> None:
            """Stays quiet."""

    server = SidecarHTTPServer(("127.0.0.1", 0), Quick)
    callers: list[socket.socket] = []
    try:
        # Nothing accepts yet. Linux leaves a caller over the queue unconnected; macOS resets it.
        for _ in range(16):
            caller = socket.create_connection(server.server_address, timeout=3)
            callers.append(caller)
            caller.sendall(b"GET / HTTP/1.0\r\n\r\n")
        threading.Thread(target=server.serve_forever, args=(0.01,), daemon=True).start()
        try:
            for caller in callers:
                caller.settimeout(20)
                assert _all(caller).split(b" ")[1] in (b"200", b"503")
        finally:
            server.shutdown()
    finally:
        for caller in callers:
            caller.close()
        server.server_close()


class _Never(BaseHTTPRequestHandler):
    """Would answer a request that these tests never admit."""


def test_every_upload_past_the_drain_places_gets_its_whole_answer(running, monkeypatch):
    """More refused callers than places: each reads the 503, though it still sends when it comes."""
    monkeypatch.setattr(sidecar_http_server, "MAX_REFUSALS", 1)
    server = SidecarHTTPServer(("127.0.0.1", 0), _Never)
    assert server._active.acquire(blocking=False)  # a request is at work all the time
    address = running(server)
    with socket.create_connection(address, timeout=20) as slow:
        # It holds the only place until the drain's own limit.
        slow.sendall(_request("POST", "/", LOCAL) + b"x")
        assert slow.recv(12) == b"HTTP/1.0 503"
        answers: list[object] = []

        def upload() -> None:
            try:
                with socket.create_connection(address, timeout=20) as caller:
                    caller.sendall(_request("POST", "/", LOCAL) + BODY)
                    answers.append(_answer(_all(caller)))
            except OSError as error:
                answers.append(error)

        callers = [threading.Thread(target=upload) for _ in range(3)]
        for caller in callers:
            caller.start()
        for caller in callers:
            caller.join(30)
    assert answers == [(503, {"error": "sidecar busy"})] * 3


def test_the_wait_for_a_drain_place_has_an_end(running, monkeypatch):
    """Whatever holds the places, the accept thread goes on after `PLACE_SECONDS`."""
    monkeypatch.setattr(sidecar_http_server, "MAX_REFUSALS", 1)
    monkeypatch.setattr(sidecar_http_server, "PLACE_SECONDS", 0.2, raising=False)
    server = SidecarHTTPServer(("127.0.0.1", 0), _Never)
    assert server._active.acquire(blocking=False)
    assert server._refusals.acquire(blocking=False)  # held for good
    address = running(server)
    started = time.monotonic()
    for _ in range(3):
        with socket.create_connection(address, timeout=20) as caller:
            assert _answer(_all(caller))[0] == 503
    assert time.monotonic() - started < 10
