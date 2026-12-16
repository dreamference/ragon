"""The sender's choice between a node's Admin API and SSH (docs/dev/admin-api-remote.md)."""

import json
import ssl

import pytest

from dreamference.node.node_api_route import NodeApiRoute
from dreamference.node.node_pairing import NodePairing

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

    return write


def answering(monkeypatch, result):
    def get(cls, held, path):
        assert path == f"/api/admin/v1/nodes/{NODE}/capabilities"
        if isinstance(result, Exception):
            raise result
        return result

    monkeypatch.setattr(NodeApiRoute, "_get", classmethod(get))


def test_without_a_key_it_is_ssh(held):
    assert NodeApiRoute.settle(NODE, "server.start") == ("ssh", "no node key")


@pytest.mark.parametrize(
    "changes",
    [{"mode": 0o640}, {"url": "http://member.invalid"}, {"node": "another"}, {"key": ""}],
)
def test_a_key_file_that_cannot_be_trusted_is_no_key(held, changes):
    held(**changes)
    assert NodeApiRoute.credential(NODE) is None


def test_the_api_is_used_when_it_offers_the_operation(held, monkeypatch):
    held()
    items = [{"id": "server.start", "available": True}, {"id": "server.stop", "available": False}]
    answering(monkeypatch, (200, json.dumps({"items": items}).encode()))
    assert NodeApiRoute.settle(NODE, "server.start") == ("api", "")
    assert NodeApiRoute.settle(NODE, "server.stop") == ("ssh", "it does not offer server.stop")


@pytest.mark.parametrize(
    ("result", "choice"),
    [
        (ConnectionRefusedError(), "ssh"),
        (TimeoutError(), "ssh"),
        (ssl.SSLCertVerificationError(), "stop"),
        ((401, b""), "stop"),
        ((404, b""), "stop"),
        ((429, b""), "stop"),
        ((200, b"not json"), "stop"),
    ],
)
def test_only_an_unreachable_target_falls_back(held, monkeypatch, result, choice):
    held()
    answering(monkeypatch, result)
    assert NodeApiRoute.settle(NODE, "server.start")[0] == choice


def test_the_fallback_is_said():
    assert NodeApiRoute.fallback_line("member", "not reachable") == (
        "member: no Admin API (not reachable); used SSH."
    )
