"""Which of `ragon-admin node`'s remote commands go over the Admin API, and which over SSH."""

import json
import subprocess
from pathlib import Path

import pytest

from dreamference.audit.admin_audit import AdminAudit
from dreamference.node.node_api_command import NodeApiCommand
from dreamference.node.node_api_fallback import NodeApiFallback
from dreamference.node.node_api_route import NodeApiRoute
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_remote import NodeRemote

NODE = "22222222-2222-4222-8222-222222222222"


@pytest.fixture
def wire(monkeypatch, tmp_path):
    """A paired node; records what goes over SSH and over the API."""
    seen = {"ssh": [], "api": []}
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr(AdminAudit, "_journal", staticmethod(lambda line: None))
    monkeypatch.setattr(
        NodePairing, "find", classmethod(lambda cls, name, **kwargs: {"node": NODE})
    )

    def ssh(cls, record, request, capture=True, input_text=None):
        seen["ssh"].append(request)
        return subprocess.CompletedProcess([], 0)

    monkeypatch.setattr(NodePairing, "run", classmethod(ssh))
    held = {"node": NODE, "url": "https://member.invalid", "ca": "pem", "key": "sample"}
    monkeypatch.setattr(NodeApiRoute, "credential", classmethod(lambda cls, node: held))

    def answer(*commands):
        def send(cls, held, method, path, body, extra, **_wait):
            seen["api"].append((method, path, body, extra))
            if method == "GET" and "/capabilities" in path:
                items = [{"id": "status"}]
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
    assert NodeRemote.status("member") == 0
    assert NodeRemote.start("member") == 0
    assert seen == {"ssh": ["status", "start"], "api": []}
    assert capsys.readouterr() == ("", "")


def test_status_goes_over_the_api(wire, capsys):
    seen, answer = wire
    answer((200, b'{"health": "ok", "port": 8000, "holders": []}'))
    assert NodeRemote.status("member") == 0
    assert seen["api"][-1][:2] == ("GET", f"/api/admin/v1/nodes/{NODE}/server")
    assert seen["ssh"] == []
    assert capsys.readouterr().out == "health: ok\nport: 8000\nholders: []\n"


@pytest.mark.parametrize(
    "result", [(403, b'{"error": {"message": "Forbidden"}}'), (404, b"Not found.\n"), OSError()]
)
def test_a_refusal_or_a_broken_connection_never_goes_to_ssh(wire, result, capsys):
    seen, answer = wire
    answer(result)
    assert NodeRemote.status("member") == 1
    assert seen["ssh"] == []
    assert capsys.readouterr().out.startswith("❌ member:")


@pytest.mark.parametrize("word", ["start", "stop", "set-model sample", "logs", "index", "info"])
def test_other_words_stay_on_ssh_and_say_so(wire, word, capsys):
    """A word that is also a catalogue id (`logs`, `index`) is still not sent."""
    seen, _answer = wire
    assert NodeRemote.request("member", word) == 0
    assert seen == {"ssh": [word], "api": []}
    assert "not sent over the API yet" in capsys.readouterr().err


def test_an_unreachable_api_says_it_used_ssh(wire, monkeypatch, capsys):
    seen, _answer = wire

    def refused(cls, held, *_request, **_wait):
        raise ConnectionRefusedError

    monkeypatch.setattr(NodeApiRoute, "send", classmethod(refused))
    assert NodeRemote.status("member") == 0
    assert seen["ssh"] == ["status"]
    assert "used SSH" in capsys.readouterr().err


def test_every_sent_command_is_the_registrys_get_without_inputs():
    root = Path(__file__).resolve().parents[1] / "ragon-rs/web"
    registry = {o["id"]: o for o in json.loads((root / "admin-rest.json").read_text("utf-8"))}
    policy = json.loads((root / "policy.json").read_text("utf-8"))["adminActions"]["actions"]
    for action, path in NodeApiCommand.COMMANDS.values():
        assert registry[action]["method"] == "GET"
        assert registry[action]["path"] == f"/nodes/{{nodeId}}/{path}"
        assert policy[action]["inputs"] == {}


@pytest.mark.parametrize("word", ["start", "stop", "set-model sample"])
def test_ssh_with_a_key_is_audited_with_its_reason(wire, word):
    assert NodeRemote.request("member", word) == 0
    (line,) = AdminAudit().search()
    assert (line["node"], line["client"], line["from"], line["result"]) == (
        NODE,
        "cli",
        "node",
        "ok",
    )
    assert line["action"] == NodeApiFallback.ACTIONS[word.split()[0]][0]
    model = {"modelName": "sample"} if " " in word else {}
    assert line["inputs"] == {**model, "transport": "ssh", "fallback": NodeApiCommand.NOT_SENT}


def test_a_failed_fallback_is_audited_as_failed(wire, monkeypatch):
    def failing(cls, record, request, capture=True, input_text=None):
        return subprocess.CompletedProcess([], 3)

    monkeypatch.setattr(NodePairing, "run", classmethod(failing))
    assert NodeRemote.stop("member") == 3
    assert [line["result"] for line in AdminAudit().search()] == ["failed"]


def test_no_key_or_an_api_answer_writes_no_fallback_line(wire, monkeypatch):
    _seen, answer = wire
    answer((200, b'{"health": "ok"}'))
    assert NodeRemote.status("member") == 0
    monkeypatch.setattr(NodeApiRoute, "credential", classmethod(lambda cls, node: None))
    assert NodeRemote.stop("member") == 0
    assert list(AdminAudit().search()) == []


@pytest.mark.parametrize("failure", [OSError("no space"), ImportError("fcntl")])
def test_an_audit_that_cannot_be_written_keeps_the_exit_code(wire, monkeypatch, failure):
    def full(self, event):
        raise failure

    monkeypatch.setattr(AdminAudit, "record", full)
    assert NodeRemote.start("member") == 0


def test_each_audited_action_has_the_catalogues_risk():
    path = Path(__file__).resolve().parents[1] / "ragon-rs/web/policy.json"
    policy = json.loads(path.read_text("utf-8"))["adminActions"]["actions"]
    for action, risk in NodeApiFallback.ACTIONS.values():
        assert policy[action].get("risk") == risk


def test_a_status_reply_nested_too_deep_to_read_is_a_refusal_not_a_crash(wire, capsys):
    _seen, answer = wire
    answer((200, b"[" * 100_000))
    assert NodeRemote.status("member") == 1
    assert "it answered 200" in capsys.readouterr().out
