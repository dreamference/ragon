"""The Gmail service reads a count in the URL or a header as plain ASCII digits, and never raises on one."""

import io
import json
import socket
import threading
from http.server import ThreadingHTTPServer

import pytest

from dreamference.chat import gmail_search_service as gmail
from dreamference.chat.gmail_search_service import GmailSearchService

SECRET = "s3cret"


@pytest.fixture
def server():
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), GmailSearchService._make_handler(SECRET))
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()
    yield httpd.server_address[1]
    httpd.shutdown()
    httpd.server_close()


@pytest.mark.parametrize("number", ["\u00b2", "\u0663", "\uff12", "1_0", "+1"])
def test_an_attachment_number_of_non_ascii_digits_is_not_a_number(server, number):
    # The request line is latin-1 on the wire: a client may send these bytes unescaped.
    path = (
        b"/message/abc"
        + gmail.ATTACHMENT_INFIX.encode()
        + number.encode("latin-1", "backslashreplace")
    )
    with socket.create_connection(("127.0.0.1", server), timeout=5) as sock:
        sock.sendall(
            b"GET "
            + path
            + b" HTTP/1.0\r\nHost: 127.0.0.1\r\n"
            + gmail.AUTH_HEADER.encode()
            + b": "
            + SECRET.encode()
            + b"\r\n\r\n"
        )
        raw = b""
        while chunk := sock.recv(4096):
            raw += chunk
    assert json.loads(raw.partition(b"\r\n\r\n")[2])["error"] == (
        "The attachment number must be a number."
    )


@pytest.mark.parametrize("length", ["-1", "+3", "\u00b2", "1_0", "9" * 5000])
def test_a_body_length_that_is_not_ascii_digits_reads_nothing(length):
    handler = object.__new__(gmail._RequestHandler)
    handler.headers = {"Content-Length": length}
    handler.rfile = io.BytesIO(b"abc")
    assert handler._body() == ""


def test_a_plain_body_length_reads_the_body():
    handler = object.__new__(gmail._RequestHandler)
    handler.headers = {"Content-Length": "3"}
    handler.rfile = io.BytesIO(b"abcdef")
    assert handler._body() == "abc"
