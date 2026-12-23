"""The Gmail service's POST body: a bad encoding is a 400, and a huge declared length is never read."""

import io
import socket
import threading
from http.server import ThreadingHTTPServer

import pytest

from dreamference.chat import gmail_search_service as gmail
from dreamference.chat.gmail_search_service import GmailSearchService


@pytest.fixture
def port():
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), GmailSearchService._make_handler("s3cret"))
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()
    yield httpd.server_address[1]
    httpd.shutdown()
    httpd.server_close()


@pytest.mark.parametrize("route", ["/disconnect", "/api/google/oauth/complete"])
def test_a_body_that_is_not_utf8_is_answered_with_400(port, route):
    body = b"\xff\xfe\x00"
    with socket.create_connection(("127.0.0.1", port), timeout=5) as sock:
        sock.sendall(
            f"POST {route} HTTP/1.0\r\nHost: 127.0.0.1\r\nContent-Length: {len(body)}\r\n\r\n".encode()
            + body
        )
        raw = b""
        while chunk := sock.recv(4096):
            raw += chunk
    assert raw.startswith(b"HTTP/1.0 400")


def test_a_declared_length_above_the_limit_is_not_read():
    asked: list[int] = []

    class Stream(io.BytesIO):
        def read(self, size=-1):
            asked.append(size)
            return b""

    handler = object.__new__(gmail._RequestHandler)
    handler.headers = {"Content-Length": "500000000"}
    handler.rfile = Stream()
    assert handler._body() == ""
    assert all(0 <= size <= 1024 * 1024 for size in asked)
