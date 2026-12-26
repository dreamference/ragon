"""Error paths of the macOS speech sidecar that test_speech_native.py leaves out."""

import json
import plistlib
import socket
import threading
from pathlib import Path
from unittest.mock import Mock

import pytest

from dreamference.chat import sidecar_http_server, speech_native
from dreamference.chat.sidecar_http_server import SidecarHTTPServer
from dreamference.chat.speech_native import launchd_plist, make_server, parse_multipart


@pytest.fixture
def base_port():
    started = []

    def start(transcriber):
        server = make_server(transcriber, port=0)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        started.append(server)
        return server.server_address[1]

    yield start
    for server in started:
        server.shutdown()
        server.server_close()


def raw(port: int, head: str, body: bytes = b"") -> tuple[int, dict]:
    """Sends a hand-written request and returns the status and JSON of the answer."""
    with socket.create_connection(("127.0.0.1", port), timeout=5) as sock:
        sock.sendall(head.encode() + b"\r\n\r\n" + body)
        sock.shutdown(socket.SHUT_WR)
        data = b""
        while chunk := sock.recv(65536):
            data += chunk
    header, _, payload = data.partition(b"\r\n\r\n")
    return int(header.split()[1]), json.loads(payload)


POST = "POST /v1/audio/transcriptions HTTP/1.1\r\nHost: x"


def test_a_missing_content_length_is_411_and_never_transcribes(base_port):
    model = Mock()
    status, answer = raw(base_port(model), POST)
    assert status == 411 and "Content-Length" in answer["error"]
    model.transcribe.assert_not_called()


def test_a_garbage_content_length_is_411(base_port):
    status, _ = raw(base_port(Mock()), POST + "\r\nContent-Length: abc")
    assert status == 411


def test_two_content_lengths_are_refused_as_ambiguous(base_port):
    model = Mock()
    status, answer = raw(
        base_port(model), POST + "\r\nContent-Length: 2\r\nContent-Length: 2", b"ab"
    )
    assert status == 400 and "ambiguous" in answer["error"]
    model.transcribe.assert_not_called()


def test_a_negative_length_is_413(base_port):
    status, _ = raw(base_port(Mock()), POST + "\r\nContent-Length: -1")
    assert status == 413


def test_a_body_shorter_than_its_length_is_400_incomplete(base_port):
    model = Mock()
    status, answer = raw(base_port(model), POST + "\r\nContent-Length: 50", b"short")
    assert status == 400 and answer["error"] == "incomplete upload"
    model.transcribe.assert_not_called()


def test_a_post_to_another_path_is_404_without_reading_the_model(base_port):
    model = Mock()
    status, _ = raw(base_port(model), "POST /v1/other HTTP/1.1\r\nHost: x\r\nContent-Length: 0")
    assert status == 404
    model.transcribe.assert_not_called()


def test_parts_without_a_name_are_skipped():
    body = (
        b"--b\r\nContent-Disposition: form-data\r\n\r\nanon\r\n"
        b'--b\r\nContent-Disposition: form-data; name="file"\r\nContent-Type: audio/ogg\r\n\r\nabc\r\n'
        b"--b--\r\n"
    )
    assert parse_multipart("multipart/form-data; boundary=b", body) == {
        "file": ("audio/ogg", b"abc")
    }


@pytest.mark.parametrize(
    "content_type", ["multipart/form-data", "text/plain; boundary=b", "application/json"]
)
def test_parse_multipart_needs_form_data_with_a_boundary(content_type):
    with pytest.raises(ValueError, match="multipart/form-data"):
        parse_multipart(content_type, b"x")


def test_the_plist_carries_a_custom_memory_cap_in_both_limits():
    plist = plistlib.loads(launchd_plist("/p/python", "/m", "/l", memory_limit_bytes=123456))
    assert plist["HardResourceLimits"] == plist["SoftResourceLimits"] == {"ResidentSetSize": 123456}
    assert plist["StandardOutPath"] == plist["StandardErrorPath"] == "/l/speech.log"


def test_main_refuses_a_relative_model_dir_before_binding(monkeypatch, capsys):
    made = Mock()
    monkeypatch.setattr(speech_native, "make_server", made)
    assert speech_native.main(["--model-dir", "relative/dir"]) == 2
    assert "absolute" in capsys.readouterr().err
    made.assert_not_called()


def test_main_serves_on_the_given_port_closes_and_survives_ctrl_c(monkeypatch, tmp_path: Path):
    model_dir = str(tmp_path / "models")
    server = Mock()
    server.serve_forever.side_effect = KeyboardInterrupt
    made = Mock(return_value=server)
    monkeypatch.setattr(speech_native, "make_server", made)
    monkeypatch.setattr(speech_native, "FasterWhisper", lambda model_dir: ("model", model_dir))
    assert speech_native.main(["--port", "9123", "--model-dir", model_dir]) == 0
    made.assert_called_once_with(("model", model_dir), port=9123)
    server.server_close.assert_called_once_with()


@pytest.mark.parametrize(
    "head",
    [
        "POST /nope HTTP/1.1\r\nHost: x\r\nContent-Length: 1000000",
        POST + "\r\nContent-Length: 2\r\nContent-Length: 1000000",
        POST + "\r\nTransfer-Encoding: chunked",
    ],
    ids=["larger-than-64k", "two-lengths", "chunked"],
)
def test_a_refused_body_is_read_before_the_close(monkeypatch, head):
    # bug #3810: a refusal closed on unread bytes resets the connection, and the answer is lost.
    unread: list[bytes] = []
    closed = threading.Event()
    close = SidecarHTTPServer.shutdown_request

    def recording_close(server, request):
        try:
            request.setblocking(False)
            unread.append(request.recv(1, socket.MSG_PEEK))
        except OSError:
            unread.append(b"")
        close(server, request)
        closed.set()

    monkeypatch.setattr(SidecarHTTPServer, "shutdown_request", recording_close)
    server = make_server(Mock(), port=0)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with socket.create_connection(server.server_address, timeout=5) as sock:
            sock.sendall(head.encode() + b"\r\n\r\n" + b"x" * 1000000)
            sock.shutdown(socket.SHUT_WR)
            data = b""
            while chunk := sock.recv(65536):
                data += chunk
        assert data.startswith((b"HTTP/1.1 400", b"HTTP/1.1 404"))
        assert closed.wait(3)
        assert unread == [b""], "the refused request was closed with bytes unread"
    finally:
        server.shutdown()
        server.server_close()


def test_a_refused_upload_still_in_flight_does_not_hold_the_sidecar(base_port, monkeypatch):
    # bug #3810: the next request is admitted while a refused one's rest is still being dropped.
    monkeypatch.setattr(sidecar_http_server, "DRAIN_SECONDS", 3.0)
    port = base_port(Mock())
    with socket.create_connection(("127.0.0.1", port), timeout=5) as slow:
        slow.sendall(b"POST /nope HTTP/1.1\r\nHost: x\r\nContent-Length: 1000000\r\n\r\n")
        data = b""
        while chunk := slow.recv(65536):
            data += chunk
        assert data.startswith(b"HTTP/1.1 404")
        status, _ = raw(port, "GET /health HTTP/1.1\r\nHost: x")
        assert status == 200
