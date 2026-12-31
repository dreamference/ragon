"""Tests for the Admin mode fleet: tags and `fleet.run` (row A25), with a mocked transport."""

from __future__ import annotations

import contextlib
import http.client
import json
import os
import stat
from collections.abc import Iterator, Mapping
from pathlib import Path
from typing import Any

import pytest

from dreamference.admin.accounts import AdminAccounts
from dreamference.admin.cluster_index_actions import AdminClusterIndexActions
from dreamference.admin.fleet import Fleet
from dreamference.admin.fleet_busy_error import FleetBusyError
from dreamference.admin.jobs import AdminJobs
from dreamference.admin.runner import AdminRunner
from dreamference.admin.update_power_actions import AdminUpdatePowerActions
from dreamference.node.node_api_route import NodeApiRoute
from dreamference.node.node_identity import NodeIdentity

NODES = [
    "11111111-1111-4111-8111-111111111111",
    "22222222-2222-4222-8222-222222222222",
    "33333333-3333-4333-8333-333333333333",
]
LISTS = {"node.list": NODES}


class FakeTransport:
    """Mocked wire: per-node behaviour, a record of calls and of lock use."""

    def __init__(self, behaviour: Mapping[str, Any] | None = None) -> None:
        self.behaviour = dict(behaviour or {})
        self.calls: list[tuple[str, str]] = []
        self.locks: list[tuple[str, str, str]] = []
        self.held: set[str] = set()

    @contextlib.contextmanager
    def lock(self, node: str, action: str) -> Iterator[None]:
        if self.behaviour.get(node) == "busy":
            raise FleetBusyError("another admin", "update.run", "10:00")
        self.locks.append(("take", node, action))
        self.held.add(node)
        try:
            yield
        finally:
            self.held.discard(node)
            self.locks.append(("release", node, action))

    def run(self, node: str, action: str, inputs: Mapping[str, Any]) -> Mapping[str, Any]:
        assert (node in self.held) == (action != "status")
        self.calls.append((node, action))
        what = self.behaviour.get(node, "ok")
        if what == "raise":
            raise ConnectionError("node unreachable")
        if what == "fail":
            return {"ok": False, "summary": "exit code 3"}
        return {"ok": True, "summary": "fine"}


def request(action: str = "night.resume", **extra: Any) -> dict[str, Any]:
    return {"action": action, "inputs": {}, "nodes": list(NODES), **extra}


def test_one_failing_node_does_not_hide_the_others() -> None:
    transport = FakeTransport({NODES[0]: "raise", NODES[1]: "fail"})
    result = Fleet.run(request(), transport, lists=LISTS)
    assert [line["node"] for line in result["nodes"]] == NODES
    assert [line["ok"] for line in result["nodes"]] == [False, False, True]
    assert result["nodes"][1]["summary"] == "exit code 3"
    assert result["nodes"][2]["summary"] == "fine"
    assert not result["ok"]
    assert result["summary"] == "1 of 3 nodes done, 2 failed."
    assert [c[0] for c in transport.calls] == NODES


def test_every_node_takes_its_own_lock_in_turn() -> None:
    transport = FakeTransport()
    result = Fleet.run(request(), transport, lists=LISTS)
    assert result["ok"]
    expected = []
    for node in NODES:
        expected += [("take", node, "night.resume"), ("release", node, "night.resume")]
    assert transport.locks == expected


def test_a_busy_node_is_a_line_with_the_holder_and_the_rest_run() -> None:
    transport = FakeTransport({NODES[1]: "busy"})
    result = Fleet.run(request(), transport, lists=LISTS)
    busy = result["nodes"][1]
    assert busy["busy"] and not busy["ok"]
    assert "another admin is running update.run" in busy["summary"]
    assert [line["ok"] for line in result["nodes"]] == [True, False, True]
    assert (NODES[1], "night.resume") not in transport.calls


def test_a_read_action_takes_no_lock() -> None:
    transport = FakeTransport()
    result = Fleet.run(request("status"), transport, lists=LISTS)
    assert result["ok"] and transport.locks == []


def test_the_run_takes_the_wrapped_actions_resolved_risk() -> None:
    assert Fleet.resolved(request("status"))["risk"] == "read"
    assert Fleet.resolved(request("night.resume"))["risk"] == "change"
    assert Fleet.resolved(request("update.run"))["risk"] == "risky"


def test_refusals_run_nothing() -> None:
    transport = FakeTransport()
    for bad in (
        request("fleet.run", inputs={"action": "status", "inputs": {}}),  # not itself
        request("backup.restore"),  # not marked for fleets
        {"action": "status", "inputs": {}},  # no selection
        {"action": "status", "inputs": {}, "nodes": NODES, "tag": "web"},  # both
        request("night.pause", inputs={}),  # a missing input
        request("status", inputs={"extra": 1}),  # an unknown input
        {"action": "status", "inputs": {}, "tag": "nobody"},  # a tag nobody carries
    ):
        result = Fleet.run(bad, transport, lists=LISTS)
        assert result["ok"] is False and result["nodes"] == []
    assert transport.calls == []


def test_a_tag_selects_its_nodes_sorted() -> None:
    for node in (NODES[2], NODES[0]):
        assert Fleet.tag_set(node, "edge")["ok"]
    Fleet.tag_set(NODES[1], "core")
    transport = FakeTransport()
    result = Fleet.run({"action": "status", "inputs": {}, "tag": "edge"}, transport, lists=LISTS)
    assert [line["node"] for line in result["nodes"]] == [NODES[0], NODES[2]]


def test_duplicate_nodes_are_refused_by_the_catalogue() -> None:
    transport = FakeTransport()
    result = Fleet.run(request(nodes=[NODES[0], NODES[0]]), transport, lists=LISTS)
    assert result["ok"] is False and transport.calls == []


def test_tags_set_remove_and_persist_privately() -> None:
    assert Fleet.tag_set(NODES[0], "web")["tags"] == ["web"]
    assert Fleet.tag_set(NODES[0], "web")["tags"] == ["web"]
    assert Fleet.tag_set(NODES[0], "alpha")["tags"] == ["alpha", "web"]
    assert Fleet.tags() == {NODES[0]: ["alpha", "web"]}
    expected_mode = 0o666 if os.name == "nt" else 0o600
    assert stat.S_IMODE(Fleet.tags_path().stat().st_mode) == expected_mode
    assert Fleet.tag_remove(NODES[0], "web")["tags"] == ["alpha"]
    assert Fleet.tag_remove(NODES[0], "web")["ok"] is False
    Fleet.forget_node(NODES[0])
    assert Fleet.tags() == {}


def test_an_unknown_node_cannot_be_tagged() -> None:
    assert Fleet.tag_set("44444444-4444-4444-8444-444444444444", "web", known=NODES)["ok"] is False
    assert Fleet.tags() == {}


def test_a_damaged_tags_file_reads_as_no_tags() -> None:
    Fleet.tag_set(NODES[0], "web")
    Fleet.tags_path().write_text("{not json", encoding="utf-8")
    assert Fleet.tags() == {}


def test_the_job_function_reports_one_log_line_per_node() -> None:
    lines: list[str] = []
    stages: list[tuple[int | None, str]] = []
    function = Fleet.job(FakeTransport({NODES[0]: "fail"}), LISTS)
    result = function(request(), progress=lambda p, s: stages.append((p, s)), log=lines.append)
    assert len(lines) == 3 and lines[0].startswith(f"{NODES[0]}: failed")
    assert stages[0][0] == 0 and "1 of 3" in stages[0][1]
    assert result["ok"] is False


@pytest.mark.parametrize("name", ["fleet.run", "fleet.tag.set", "fleet.tag.remove"])
def test_the_catalogue_knows_the_fleet_actions(name: str) -> None:
    from dreamference.admin import catalogue

    assert name in catalogue.load_catalogue()["actions"]


def test_member_202_operation_is_polled_and_failed_job_is_not_reported_done(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    primary, member = NODES[:2]
    monkeypatch.setattr(NodeIdentity, "read", lambda: primary)
    credential = tmp_path / "member.api.json"
    credential.write_text(
        json.dumps(
            {"node": member, "url": "https://member.invalid", "ca": "fixture", "key": "fixture"}
        ),
        encoding="utf-8",
    )
    credential.chmod(0o600)
    monkeypatch.setattr(NodeApiRoute, "key_path", lambda node: credential)

    operation = "0123456789abcdef"
    node_route = f"/api/admin/v1/nodes/{member}"
    submit = ("POST", f"{node_route}/models:download")
    poll = ("GET", f"{node_route}/operations/{operation}")
    failure = "The model download failed."
    calls: list[tuple[str, str]] = []

    def send(
        held: dict[str, str],
        method: str,
        path: str,
        body: bytes | None,
        extra: dict[str, str],
        timeout: float | None = None,
    ) -> tuple[int, bytes]:
        calls.append((method, path))
        if (method, path) == submit:
            assert held["node"] == member
            return http.client.ACCEPTED, json.dumps(
                {"id": operation, "node": member, "action": "model.download", "state": "queued"}
            ).encode()
        assert (method, path) == poll
        return http.client.OK, json.dumps(
            {
                "id": operation,
                "node": member,
                "action": "model.download",
                "state": "failed",
                "error": {"code": "operation_failed", "message": failure},
            }
        ).encode()

    monkeypatch.setattr(NodeApiRoute, "send", send)
    answer = Fleet.run(
        request("model.download", inputs={"all": True}, nodes=[member]),
        AdminClusterIndexActions._DefaultFleetTransport(),
        lists=LISTS,
    )

    assert calls and calls[0] == submit
    assert answer["ok"] is False, answer
    assert calls == [submit, poll]
    assert answer["nodes"][0]["summary"] == failure


@pytest.mark.xfail(strict=True, raises=AssertionError, reason="bug #6805: member step runs locally")
def test_fleet_sends_member_step_without_a_local_node_id(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    member = NODES[1]
    if NodeIdentity.read() is not None:
        pytest.fail("The test home must have no node identity.")
    monkeypatch.setattr(AdminRunner, "platform_name", lambda: "linux")
    monkeypatch.setattr(AdminClusterIndexActions, "STOP_INDEX_SCOPES", lambda: None)
    credential = tmp_path / "member.api.json"
    credential.write_text(
        json.dumps(
            {"node": member, "url": "https://member.invalid", "ca": "fixture", "key": "fixture"}
        ),
        encoding="utf-8",
    )
    credential.chmod(0o600)
    monkeypatch.setattr(NodeApiRoute, "key_path", lambda node: credential)

    calls: list[tuple[str, str, str]] = []

    def send(
        held: dict[str, str],
        method: str,
        path: str,
        body: bytes | None,
        extra: dict[str, str],
        timeout: float | None = None,
    ) -> tuple[int, bytes]:
        calls.append((held["node"], method, path))
        return http.client.OK, b'{"summary":"Member indexing paused."}'

    monkeypatch.setattr(NodeApiRoute, "send", send)
    answer = Fleet.run(
        request("index.pause", nodes=[member]),
        AdminClusterIndexActions._DefaultFleetTransport(),
        lists=LISTS,
    )

    assert calls == [(member, "POST", f"/api/admin/v1/nodes/{member}/index:pause")]
    assert not AdminClusterIndexActions._pause_marker().exists()
    assert answer["ok"] is True, answer


@pytest.mark.parametrize("queued", [False, True], ids=["inline", "queued"])
def test_changing_fleet_run_succeeds_on_primary_inline_and_as_queued_job(
    queued: bool, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    primary = NODES[0]
    monkeypatch.setattr(NodeIdentity, "read", lambda: primary)
    monkeypatch.setattr(AdminAccounts, "owns_primary", lambda self: True)
    monkeypatch.setattr(AdminRunner, "platform_name", lambda: "linux")
    replaced: list[dict[str, Any]] = []

    def restart_gate(fields: dict[str, Any]) -> dict[str, Any]:
        replaced.append(dict(fields))
        return {
            "ok": True,
            "summary": "Replaced the model gate.",
            "fields": {**fields, "changed": True},
        }

    # `server` replaces the gate's container; Docker itself has its own tests.
    monkeypatch.setattr(AdminUpdatePowerActions, "_restart_gate", restart_gate)
    inputs = request("update.restart", inputs={"which": "server"}, nodes=[primary])

    if queued:
        # Keep the fixture's private output in pytest capture for the failure message.
        monkeypatch.setattr(AdminJobs, "discard_output", contextlib.nullcontext)
        job = AdminJobs.create(primary, "fleet.run", inputs, {"id": "test", "username": "fixture"})
        status = AdminRunner.execute_job(job["id"])
        assert status == 0, (capsys.readouterr().out, AdminJobs.read(job["id"]))
    else:
        answer = AdminRunner.run(
            {"action": "fleet.run", "inputs": inputs}, platform="linux", airgapped=False
        )
        assert answer["ok"] is True, answer

    assert replaced == [{"which": "server"}]
