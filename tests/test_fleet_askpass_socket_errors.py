"""The askpass helper's socket reads: every failed or empty read is None, never an exception."""

import socket
import threading

import pytest

from dreamference.node import fleet_askpass as mod

pytestmark = pytest.mark.skipif(
    not hasattr(socket, "AF_UNIX"), reason="the helper talks over a Unix socket"
)


class _Client:
    """A connected socket stand-in that replays scripted behaviour."""

    def __init__(self, chunks=(), send_error=None, recv_error=None):
        self.chunks = list(chunks)
        self.send_error = send_error
        self.recv_error = recv_error
        self.sent = b""
        self.shut = False

    def sendall(self, data):
        if self.send_error:
            raise self.send_error
        self.sent += data

    def shutdown(self, how):
        self.shut = how == socket.SHUT_WR

    def recv(self, size):
        if self.recv_error:
            raise self.recv_error
        return self.chunks.pop(0) if self.chunks else b""


def test_request_sends_the_host_closes_the_write_half_and_joins_the_chunks():
    client = _Client([b"pass", b"word"])
    assert mod._request_password(client, "spark-1") == b"password"
    assert client.sent == b"spark-1" and client.shut


@pytest.mark.parametrize(
    "client",
    [
        _Client(send_error=BrokenPipeError()),
        _Client(recv_error=ConnectionResetError()),
        _Client([]),
    ],
    ids=["send fails", "recv fails", "empty reply"],
)
def test_request_is_none_on_a_failed_or_empty_read(client):
    assert mod._request_password(client, "spark-1") is None


def test_fetch_is_none_when_the_socket_cannot_be_created(monkeypatch, tmp_path):
    def refuse(*args, **kwargs):
        raise OSError("too many open files")

    monkeypatch.setattr(mod.socket, "socket", refuse)
    assert mod._fetch_password(str(tmp_path / "s.sock"), "spark-1") is None


def test_fetch_is_none_when_nothing_listens(tmp_path):
    assert mod._fetch_password(str(tmp_path / "gone.sock"), "spark-1") is None


def test_fetch_returns_the_decoded_password_the_run_sends(tmp_path, monkeypatch):
    path = str(tmp_path / "s.sock")
    server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    server.bind(path)
    server.listen(1)
    server.settimeout(5)
    asked = []

    def answer():
        conn, _ = server.accept()
        with conn:
            conn.settimeout(5)
            data = b""
            while chunk := conn.recv(64):
                data += chunk
            asked.append(data)
            conn.sendall("pässword".encode())

    thread = threading.Thread(target=answer, daemon=True)
    thread.start()
    # a client that never closes its write half would leave both ends waiting: fail in seconds
    real = socket.socket

    def bounded(*args, **kwargs):
        sock = real(*args, **kwargs)
        sock.settimeout(5)
        return sock

    monkeypatch.setattr(mod.socket, "socket", bounded)
    try:
        assert mod._fetch_password(path, "spark-1") == "pässword"
    finally:
        thread.join(5)
        server.close()
    assert asked == [b"spark-1"]
