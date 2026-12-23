"""`NodeApiCommand.run` and `_report`: the answer shapes and the failure paths of a remote `status`."""

from __future__ import annotations

import http.client
import json

import pytest

from dreamference.node.node_api_command import NodeApiCommand
from dreamference.node.node_api_route import NodeApiRoute


def test_success_prints_every_field_and_returns_zero(capsys):
    body = json.dumps({"state": "running", "sessions": 3, "models": ["a", "b"]}).encode()
    assert NodeApiCommand._report("box", 200, body) == 0
    assert capsys.readouterr().out.splitlines() == [
        "state: running",
        "sessions: 3",
        'models: ["a", "b"]',
    ]


@pytest.mark.parametrize(
    ("status", "body", "shown"),
    [
        (500, json.dumps({"error": {"message": "engine down"}}), "❌ box: engine down.\n"),
        (503, "not json", "❌ box: it answered 503.\n"),
        (200, "{}", "❌ box: it answered 200.\n"),
        (200, "[1, 2]", "❌ box: it answered 200.\n"),
        (404, json.dumps({"error": "gone"}), "❌ box: it answered 404.\n"),
    ],
)
def test_failures_say_what_the_target_answered(capsys, status, body, shown):
    assert NodeApiCommand._report("box", status, body.encode()) == 1
    assert capsys.readouterr().out == shown


def test_unreadable_node_key_stops_before_sending(monkeypatch, capsys):
    monkeypatch.setattr(NodeApiRoute, "credential", classmethod(lambda cls, node_id: None))
    monkeypatch.setattr(
        NodeApiRoute, "send", classmethod(lambda cls, *a, **k: pytest.fail("must not send"))
    )
    assert NodeApiCommand.run("n1", "box", "status") == 1
    assert "no longer readable" in capsys.readouterr().out


@pytest.mark.parametrize("error", [OSError("refused"), http.client.BadStatusLine("x")])
def test_a_broken_connection_is_reported_not_raised(monkeypatch, capsys, error):
    monkeypatch.setattr(NodeApiRoute, "credential", classmethod(lambda cls, node_id: object()))

    def broken(cls, *args, **kwargs):
        raise error

    monkeypatch.setattr(NodeApiRoute, "send", classmethod(broken))
    assert NodeApiCommand.run("n1", "box", "status") == 1
    assert capsys.readouterr().out == "❌ box: the connection to it broke.\n"


def test_the_node_id_is_quoted_into_the_path(monkeypatch, capsys):
    sent: dict[str, object] = {}
    monkeypatch.setattr(NodeApiRoute, "credential", classmethod(lambda cls, node_id: "held"))

    def send(cls, held, method, path, payload, headers, timeout):  # noqa: PLR0913 -- mirrors NodeApiRoute.send
        sent.update(held=held, method=method, path=path, timeout=timeout)
        return 200, b'{"ok": "yes"}'

    monkeypatch.setattr(NodeApiRoute, "send", classmethod(send))
    assert NodeApiCommand.run("a/b c", "box", "status") == 0
    assert sent == {
        "held": "held",
        "method": "GET",
        "path": "/api/admin/v1/nodes/a%2Fb%20c/server",
        "timeout": NodeApiCommand.COMMAND_TIMEOUT_S,
    }
