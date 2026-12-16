"""`ragon-admin node status|start|stop|set-model` choosing the Admin API or SSH."""

import json
import subprocess

import pytest

from dreamference.node.node_api_route import NodeApiRoute
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_remote import NodeRemote

NODE = "22222222-2222-4222-8222-222222222222"


@pytest.fixture
def wire(monkeypatch):
    """A paired node; records what goes over SSH and over the API."""
    seen = {"ssh": [], "api": []}
    monkeypatch.setattr(NodePairing, "find", classmethod(lambda cls, name: {"node": NODE}))

    def ssh(cls, record, request, capture=True, input_text=None):
        seen["ssh"].append(request)
        return subprocess.CompletedProcess([], 0)

    monkeypatch.setattr(NodePairing, "run", classmethod(ssh))
    held = {"node": NODE, "url": "https://member.invalid", "ca": "pem", "key": "sample"}
    monkeypatch.setattr(NodeApiRoute, "credential", classmethod(lambda cls, node: held))

    def answer(*commands):
        def send(cls, held, method, path, body, extra):
            seen["api"].append((method, path, body, extra))
            if method == "GET" and "/capabilities" in path:
                items = [{"id": name} for name in ("status", "server.start", "main-model.set")]
                return 200, json.dumps({"items": items}).encode()
            result = commands[0]
            if isinstance(result, Exception):
                raise result
            return result

        monkeypatch.setattr(NodeApiRoute, "send", classmethod(send))

    return seen, answer


def test_without_a_node_key_nothing_changes(wire, monkeypatch, capsys):
    seen, _answer = wire
    monkeypatch.setattr(NodeApiRoute, "credential", classmethod(lambda cls, node: None))
    assert NodeRemote.start("member") == 0
    assert seen == {"ssh": ["start"], "api": []}
    assert capsys.readouterr() == ("", "")


def test_a_command_goes_over_the_api_once(wire, capsys):
    seen, answer = wire
    answer((202, b'{"id": "0123456789abcdef"}'))
    assert NodeRemote.start("member") == 0
    method, path, _body, headers = seen["api"][-1]
    assert (method, path) == ("POST", f"/api/admin/v1/nodes/{NODE}/server:start")
    assert headers["Idempotency-Key"]
    assert seen["ssh"] == []
    assert "operation 0123456789abcdef" in capsys.readouterr().out


def test_set_model_sends_the_key(wire):
    seen, answer = wire
    answer((200, b'{"summary": "set", "changed": true}'))
    assert NodeRemote.set_model("member", "sample-model") == 0
    assert json.loads(seen["api"][-1][2]) == {"model": "sample-model"}


@pytest.mark.parametrize(
    "result", [(403, b'{"error": {"message": "Forbidden"}}'), (404, b"Not found.\n"), OSError()]
)
def test_a_refusal_or_a_broken_connection_never_goes_to_ssh(wire, result, capsys):
    seen, answer = wire
    answer(result)
    assert NodeRemote.start("member") == 1
    assert seen["ssh"] == []
    assert capsys.readouterr().out.startswith("❌ member:")


def test_an_operation_the_key_may_not_do_stops(wire):
    seen, answer = wire
    answer((200, b"{}"))
    assert NodeRemote.stop("member") == 1
    assert seen["ssh"] == []


def test_an_unreachable_api_says_it_used_ssh(wire, monkeypatch, capsys):
    seen, _answer = wire

    def refused(cls, held, method, path, body, extra):
        raise ConnectionRefusedError

    monkeypatch.setattr(NodeApiRoute, "send", classmethod(refused))
    assert NodeRemote.status("member") == 0
    assert seen["ssh"] == ["status"]
    assert "used SSH" in capsys.readouterr().err
