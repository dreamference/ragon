"""The Google service's file routes over a real socket: what the launcher's `parse_download` reads."""

import email
import json
import queue
import socket
import threading
import urllib.parse
from http.server import ThreadingHTTPServer

import pytest

from dreamference.chat import gmail_search_service
from dreamference.chat.gmail_search_service import GmailSearchService

SECRET = "test-secret"
NAME = "Übersicht 漢字 100%.pdf"
# Reached only when the service's thread never runs or its bind fails: the wait ends as soon as the
# service listens.
START_TIMEOUT_S = 30.0


@pytest.fixture
def service(monkeypatch):
    answers = {}
    monkeypatch.setattr(
        GmailSearchService, "workspace", classmethod(lambda cls, path, query: answers["drive"])
    )
    monkeypatch.setattr(
        GmailSearchService, "message", classmethod(lambda cls, ident, number=None: answers["mail"])
    )
    # The service binds port 0 itself, so the port is held from the moment the kernel chooses it
    # for as long as the service runs. A port chosen here and released was anyone's to take while
    # the service's thread was still starting: the bind then failed inside that thread, and the
    # test only saw a refused connection.
    made = queue.Queue()

    class Held(ThreadingHTTPServer):
        """The service's server, put on ``made`` as soon as it listens."""

        def __init__(self, *args, **kwargs):
            super().__init__(*args, **kwargs)
            made.put(self)

    def serve():
        try:
            GmailSearchService.serve(port=0, secret=SECRET)
        except OSError as error:
            made.put(error)

    monkeypatch.setattr(gmail_search_service, "ThreadingHTTPServer", Held)
    threading.Thread(target=serve, daemon=True).start()
    try:
        outcome = made.get(timeout=START_TIMEOUT_S)
    except queue.Empty:
        pytest.fail(f"the Google service did not listen within {START_TIMEOUT_S} s")
    assert isinstance(outcome, ThreadingHTTPServer), f"the service could not listen: {outcome}"
    return outcome.server_address[1], answers


def raw_get(port, path):
    with socket.create_connection(("127.0.0.1", port), timeout=5) as sock:
        sock.sendall(
            f"GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n"
            f"X-Ragon-Gmail-Token: {SECRET}\r\n\r\n".encode()
        )
        chunks = []
        while chunk := sock.recv(65536):
            chunks.append(chunk)
    head, _, body = b"".join(chunks).partition(b"\r\n\r\n")
    lines = head.decode().split("\r\n")
    headers = {k.lower(): v for k, _, v in (line.partition(": ") for line in lines[1:])}
    return int(lines[0].split()[1]), headers, body


def test_a_drive_file_carries_its_name_type_and_length_in_headers(service):
    port, answers = service
    data = b"%PDF\x00\xff bytes"
    answers["drive"] = {"name": NAME, "type": "application/pdf", "data": data}
    status, headers, body = raw_get(port, "/drive/save/a%40x%7Cf1")
    assert status == 200 and body == data
    assert headers["content-length"] == str(len(data))
    assert urllib.parse.unquote(headers["x-ragon-file-name"]) == NAME
    assert "%" in headers["x-ragon-file-name"] and headers["x-ragon-file-name"].isascii()
    assert headers["x-ragon-file-type"] == "application/pdf"


def test_an_attachment_comes_the_same_way_and_a_bad_number_is_a_json_error(service):
    port, answers = service
    answers["mail"] = {"name": "a.txt", "type": "text/plain", "data": b"hi"}
    status, headers, body = raw_get(port, "/message/a%40x%7C1/attachment/2")
    assert (status, body, headers["x-ragon-file-name"]) == (200, b"hi", "a.txt")
    status, headers, body = raw_get(port, "/message/a%40x%7C1/attachment/x")
    assert "x-ragon-file-type" not in headers
    assert "number" in json.loads(body)["error"]


@pytest.mark.parametrize(
    ("file_type", "expected"),
    [
        ("application/p\rdf", "application/pdf"),
        ("application/p\ndf", "application/pdf"),
        ("application/p\x7fdf", "application/octet-stream"),
        (
            email.message_from_bytes(
                b"Content-Type: application/p\xffdf\r\n\r\n"
            ).get_content_type(),
            "application/octet-stream",
        ),
    ],
)
def test_an_attachment_file_type_is_printable_ascii(service, file_type, expected):
    port, answers = service
    answers["mail"] = {"name": "a.pdf", "type": file_type, "data": b"pdf"}
    status, headers, body = raw_get(port, "/message/a%40x%7C1/attachment/2")
    assert (status, body, headers["x-ragon-file-type"]) == (200, b"pdf", expected)


def test_an_error_answer_has_no_file_headers(service):
    port, answers = service
    answers["drive"] = {"error": "File not found."}
    _status, headers, body = raw_get(port, "/drive/save/zzz")
    assert "x-ragon-file-type" not in headers and "x-ragon-file-name" not in headers
    assert json.loads(body) == {"error": "File not found."}
