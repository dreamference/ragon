"""The Docker-free parts of scripts/qa/hooks_rehearsal.py.

The fake hooks server's request check, the docker wrapper's arguments, and cleanup when the
rehearsal fails part-way.
"""

import io
import pathlib
import subprocess
from types import SimpleNamespace
from unittest.mock import patch

import pytest

from scripts.qa import hooks_rehearsal as hr


def _handler(tmp_path, monkeypatch):
    """Run the embedded server source with the socket parts stubbed; return its Handler class."""
    seen = {}

    class FakeServer:
        def __init__(self, addr, handler):
            seen["addr"], seen["handler"] = addr, handler
            self.socket = object()

        def serve_forever(self):
            pass

    class FakeTls:
        def __init__(self, proto):
            pass

        def load_cert_chain(self, crt, key):
            seen["chain"] = (crt, key)

        def wrap_socket(self, sock, server_side):
            return sock

    import http.server
    import ssl
    import sys

    monkeypatch.setattr(http.server, "HTTPServer", FakeServer)
    monkeypatch.setattr(ssl, "SSLContext", FakeTls)
    monkeypatch.setattr(sys, "argv", ["s", "8443", "c.pem", "k.pem"])
    exec(compile(hr.SERVER, "server", "exec"), {"__name__": "server"})
    return seen


def _post(handler_cls, path, size, body, expected_path, monkeypatch):
    monkeypatch.setattr(
        pathlib.Path, "read_text", lambda self, *a, **k: expected_path, raising=True
    )
    h = handler_cls.__new__(handler_cls)
    h.path = path
    h.headers = {"Content-Length": size} if size is not None else {}
    h.rfile = io.BytesIO(body)
    h.wfile = io.BytesIO()
    out = {}
    h.send_error = lambda code: out.setdefault("error", code)
    h.send_response = lambda code: out.setdefault("ok", code)
    h.end_headers = lambda: None
    h.do_POST()
    return out, h.wfile.getvalue()


def test_server_listens_on_localhost_with_the_given_chain(tmp_path, monkeypatch):
    seen = _handler(tmp_path, monkeypatch)
    assert seen["addr"] == ("localhost", 8443)
    assert seen["chain"] == ("c.pem", "k.pem")


@pytest.mark.parametrize(
    "path,size,body",
    [
        ("/kakao/wrong", "2", b"{}"),  # wrong secret path
        ("/kakao/s", "3", b"{} "),  # wrong length
        ("/kakao/s", None, b"{}"),  # no Content-Length
        ("/kakao/s", "2", b"[]"),  # wrong body
    ],
)
def test_server_answers_404_unless_path_length_and_body_match(
    tmp_path, monkeypatch, path, size, body
):
    cls = _handler(tmp_path, monkeypatch)["handler"]
    out, written = _post(cls, path, size, body, "/kakao/s", monkeypatch)
    assert out == {"error": 404} and written == b""


def test_server_delivers_on_the_exact_request(tmp_path, monkeypatch):
    cls = _handler(tmp_path, monkeypatch)["handler"]
    out, written = _post(cls, "/kakao/s", "2", b"{}", "/kakao/s", monkeypatch)
    assert out == {"ok": 200} and written == b"delivered"


def test_docker_wrapper_passes_args_input_and_timeout():
    with patch.object(hr.subprocess, "run") as run:
        hr.docker("network", "ls", data=b"x", check=False)
    run.assert_called_once_with(
        ["docker", "network", "ls"], input=b"x", capture_output=True, check=False, timeout=600
    )


def test_a_failed_step_removes_what_was_created_and_publishes_nothing():
    calls = []

    def fake(*args, data=None, check=True):
        calls.append((args, check))
        if args[0] == "exec":  # fail after the containers were launched
            raise subprocess.CalledProcessError(1, "docker")
        return SimpleNamespace(stdout=b"", returncode=0)

    with patch.object(hr, "docker", fake), pytest.raises(subprocess.CalledProcessError):
        hr.main()
    built = next(a for a, _ in calls if a[0] == "build")
    tag = built[built.index("-t") + 1]
    runs = [a for a, _ in calls if a[0] == "run"]
    assert runs  # containers were actually launched
    assert not any(
        x == "-p" or x == "-P" or x == "--publish-all" or x.startswith(("--publish", "-p="))
        for a in runs
        for x in a
    )
    assert (("image", "rm", tag), False) in calls  # exactly the built tag, check=False
    names = {a[a.index("--name") + 1] for a in runs}
    removed = {a[2] for a, c in calls if a[:2] == ("rm", "-f") and not c}
    assert names == removed
    created = next(a for a, _ in calls if a[:2] == ("network", "create"))
    assert (("network", "rm", created[-1]), False) in calls  # that exact network, check=False
    assert [a for a, _ in calls if a[:2] == ("network", "rm")] == [("network", "rm", created[-1])]


def test_a_failed_network_create_is_not_cleaned_up():
    calls = []

    def fake(*args, data=None, check=True):
        calls.append((args, check))
        if args[:2] == ("network", "create"):
            raise subprocess.CalledProcessError(1, "docker")
        return SimpleNamespace(stdout=b"", returncode=0)

    with patch.object(hr, "docker", fake), pytest.raises(subprocess.CalledProcessError):
        hr.main()
    assert not any(a[:2] == ("network", "rm") for a, _ in calls)
