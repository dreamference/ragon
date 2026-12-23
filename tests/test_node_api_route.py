"""The sender's choice between a node's Admin API and SSH (docs/dev/admin-api-remote.md)."""

import errno
import http.client
import json
import socket
import ssl

import pytest

from dreamference.node.node_api_route import NodeApiRoute
from dreamference.node.node_pairing import NodePairing
from dreamference.node.service_key import set_windows_acl

NODE = "22222222-2222-4222-8222-222222222222"


@pytest.fixture
def held(tmp_path, monkeypatch):
    """A writer of the node key file in a temporary pairing folder."""
    monkeypatch.setattr(
        NodePairing, "record_path", classmethod(lambda cls, node: tmp_path / f"{node}.json")
    )

    def write(mode=0o600, **changes):
        fields = {"node": NODE, "url": "https://member.invalid:3100", "ca": "pem", "key": "sample"}
        path = NodeApiRoute.key_path(NODE)
        path.write_text(json.dumps(fields | changes), encoding="utf-8")
        path.chmod(mode)
        set_windows_acl(path, private=(mode & 0o077) == 0)

    return write


def answering(monkeypatch, result):
    def get(cls, held, path):
        assert path == f"/api/admin/v1/nodes/{NODE}/capabilities?pageSize=200"
        if isinstance(result, Exception):
            raise result
        return result

    monkeypatch.setattr(NodeApiRoute, "_get", classmethod(get))


def test_without_a_key_it_is_ssh(held):
    assert NodeApiRoute.settle(NODE, "server.start") == ("ssh", "no node key")


@pytest.mark.parametrize(
    "changes",
    [
        {"mode": 0o640},
        {"url": "http://member.invalid"},
        {"url": "https://"},
        {"url": "https://member.invalid:x"},
        {"node": "another"},
        {"key": ""},
    ],
)
def test_a_key_file_that_cannot_be_trusted_is_no_key(held, changes):
    held(**changes)
    assert NodeApiRoute.credential(NODE) is None


def test_every_page_of_the_list_is_read(held, monkeypatch):
    held()
    asked = []

    def get(cls, held, path):
        asked.append(path)
        if path.endswith("&pageToken=2.x"):
            return 200, json.dumps({"items": [{"id": "server.stop", "available": False}]}).encode()
        return 200, json.dumps({"items": [{"id": "server.start"}], "nextPageToken": "2.x"}).encode()

    monkeypatch.setattr(NodeApiRoute, "_get", classmethod(get))
    assert NodeApiRoute.settle(NODE, "server.stop") == ("api", "")
    assert len(asked) == 2
    assert NodeApiRoute.settle(NODE, "status") == (
        "stop",
        "it does not offer status to this node key",
    )


@pytest.mark.parametrize(
    ("result", "choice"),
    [
        (ConnectionRefusedError(), "ssh"),
        (TimeoutError(), "ssh"),
        (socket.gaierror(), "ssh"),
        (OSError(errno.EHOSTUNREACH, "no route"), "ssh"),
        (ConnectionResetError(), "stop"),
        (http.client.RemoteDisconnected("closed"), "stop"),
        (http.client.BadStatusLine("x"), "stop"),
        (ssl.SSLCertVerificationError(), "stop"),
        ((401, b""), "stop"),
        ((404, b""), "stop"),
        ((429, b""), "stop"),
        ((500, b""), "stop"),
        ((502, b""), "stop"),
        ((503, b""), "stop"),
        ((504, b""), "stop"),
        ((200, b"not json"), "stop"),
    ],
)
def test_only_a_target_with_nothing_listening_falls_back(held, monkeypatch, result, choice):
    held()
    answering(monkeypatch, result)
    assert NodeApiRoute.settle(NODE, "server.start")[0] == choice


def test_the_fallback_is_said():
    assert NodeApiRoute.fallback_line("member", "not reachable") == (
        "member: no Admin API (not reachable); used SSH."
    )


def test_a_reply_nested_too_deep_to_read_is_a_stop_not_a_crash(held, monkeypatch):
    held()
    answering(monkeypatch, (200, b"[" * 100_000))
    assert NodeApiRoute.settle(NODE, "server.start") == (
        "stop",
        "its list of operations is not readable",
    )
