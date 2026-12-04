"""T33: rolling update (primary last, stop on a failed check) and roll back in reverse, on mocked nodes."""

from __future__ import annotations

import contextlib
from collections.abc import Iterator, Mapping
from typing import Any

from dreamference.admin.fleet_busy_error import FleetBusyError
from dreamference.admin.rolling import RollingUpdate

NODES = ["primary", "n1", "n2", "n3"]


class MockWire:
    """A fleet wire over mocked nodes that keep a version and the release they replaced."""

    def __init__(self, bad_check: set[str] | None = None, bad_run: set[str] | None = None) -> None:
        self.version = dict.fromkeys(NODES, "0.9.8")
        self.kept: dict[str, str] = {}
        self.calls: list[tuple[str, str]] = []
        self.bad_check = bad_check or set()
        self.bad_run = bad_run or set()
        self.busy: set[str] = set()
        self.locked: list[str] = []

    @contextlib.contextmanager
    def lock(self, node: str, action: str) -> Iterator[None]:
        if node in self.busy:
            raise FleetBusyError("ana", "update.run", "10:00")
        self.locked.append(node)
        yield

    def run(self, node: str, action: str, inputs: Mapping[str, Any]) -> Mapping[str, Any]:
        self.calls.append((node, action if not inputs.get("rollback") else "rollback"))
        if action == "update.check":
            if node in self.bad_check:
                return {"ok": False}
            return {"ok": True, "installed": self.version[node]}
        if node in self.bad_run:
            return {"ok": False, "summary": "download failed"}
        old = self.version[node]
        if inputs.get("rollback"):
            if node not in self.kept:
                return {"ok": False, "summary": "no previous release is kept"}
            self.version[node] = self.kept.pop(node)
            return {"ok": True, "old": old, "new": self.version[node]}
        self.kept[node] = old
        self.version[node] = "0.9.9"
        return {"ok": True, "old": old, "new": "0.9.9"}


def updates(wire: MockWire) -> list[str]:
    return [node for node, action in wire.calls if action == "update.run"]


def test_nodes_update_one_at_a_time_each_checked_before_the_next_with_the_primary_last() -> None:
    wire = MockWire()
    result = RollingUpdate.roll({}, wire, nodes=NODES, primary="primary")
    assert result["ok"] and result["summary"] == "Updated 4 of 4 nodes"
    order = ["n1", "n2", "n3", "primary"]
    assert [line["node"] for line in result["nodes"]] == order
    assert result["changed"] == order
    expected = [(node, action) for node in order for action in ("update.run", "update.check")]
    assert wire.calls == expected


def test_a_selection_keeps_its_order_but_the_primary_still_goes_last() -> None:
    wire = MockWire()
    result = RollingUpdate.roll(
        {"nodes": ["primary", "n3", "n1"]}, wire, nodes=NODES, primary="primary"
    )
    assert [line["node"] for line in result["nodes"]] == ["n3", "n1", "primary"]


def test_the_first_failed_check_stops_the_roll_and_leaves_later_nodes_alone() -> None:
    wire = MockWire(bad_check={"n2"})
    result = RollingUpdate.roll({}, wire, nodes=NODES, primary="primary")
    assert not result["ok"] and result["stopped_at"] == "n2"
    assert result["left"] == ["n3", "primary"]
    assert updates(wire) == ["n1", "n2"]
    # n2 was updated before its check failed, so it is listed for the roll back.
    assert result["changed"] == ["n1", "n2"]
    assert wire.version["n3"] == wire.version["primary"] == "0.9.8"


def test_a_failed_update_stops_the_roll_and_is_not_listed_as_changed() -> None:
    wire = MockWire(bad_run={"n1"})
    result = RollingUpdate.roll({}, wire, nodes=NODES, primary="primary")
    assert result["stopped_at"] == "n1" and result["changed"] == []
    assert result["nodes"][0]["summary"] == "download failed"
    assert updates(wire) == ["n1"]


def test_a_node_held_by_another_admin_stops_the_roll() -> None:
    wire = MockWire()
    wire.busy.add("n1")
    result = RollingUpdate.roll({}, wire, nodes=NODES, primary="primary")
    assert result["stopped_at"] == "n1" and result["nodes"][0]["busy"]
    assert "ana is running update.run" in result["nodes"][0]["summary"]


def test_roll_back_goes_in_reverse_order_and_restores_the_old_release() -> None:
    wire = MockWire()
    rolled = RollingUpdate.roll({}, wire, nodes=NODES, primary="primary")
    wire.calls.clear()
    was = {line["node"]: line["old"] for line in rolled["nodes"]}
    back = RollingUpdate.rollback(
        {}, wire, last_changed=rolled["changed"], was=was, primary="primary"
    )
    assert back["ok"] and back["summary"] == "Rolled back 4 of 4 nodes"
    assert [node for node, action in wire.calls if action == "rollback"] == [
        "primary",
        "n3",
        "n2",
        "n1",
    ]
    assert set(wire.version.values()) == {"0.9.8"}


def test_roll_back_after_a_stopped_roll_returns_only_the_changed_nodes() -> None:
    wire = MockWire(bad_check={"n2"})
    rolled = RollingUpdate.roll({}, wire, nodes=NODES, primary="primary")
    wire.bad_check.clear()
    back = RollingUpdate.rollback({}, wire, last_changed=rolled["changed"], primary="primary")
    assert [line["node"] for line in back["nodes"]] == ["n2", "n1"] and back["ok"]
    assert wire.version == dict.fromkeys(NODES, "0.9.8")


def test_roll_back_goes_on_past_a_node_with_no_kept_release() -> None:
    wire = MockWire()
    RollingUpdate.roll({}, wire, nodes=NODES, primary="primary")
    del wire.kept["n2"]
    back = RollingUpdate.rollback({}, wire, last_changed=["n1", "n2", "n3"])
    assert not back["ok"] and back["summary"].startswith("Rolled back 2 of 3")
    assert back["nodes"][1]["summary"] == "no previous release is kept"


def test_roll_back_checks_the_version_the_node_reports() -> None:
    wire = MockWire()
    RollingUpdate.roll({}, wire, nodes=["n1"], primary=None)
    back = RollingUpdate.rollback({}, wire, last_changed=["n1"], was={"n1": "0.9.7"})
    assert not back["ok"] and "not 0.9.7" in back["nodes"][0]["summary"]


def test_nothing_selected_is_a_refusal_not_a_run() -> None:
    wire = MockWire()
    assert not RollingUpdate.roll({}, wire, nodes=[])["ok"]
    assert not RollingUpdate.rollback({}, wire)["ok"]
    assert wire.calls == []


def test_progress_and_log_report_each_node() -> None:
    wire, stages, lines = MockWire(), [], []
    RollingUpdate.roll(
        {},
        wire,
        nodes=["n1", "primary"],
        primary="primary",
        progress=lambda pct, text: stages.append((pct, text)),
        log=lines.append,
    )
    assert stages == [(0, "Updating n1 (1 of 2)"), (50, "Updating primary (2 of 2)")]
    assert lines[0].startswith("n1: ok")
