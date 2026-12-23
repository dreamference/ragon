"""Admin's drain and node settings are saved once, where the gate reads them (tracker #1098)."""

from __future__ import annotations

import asyncio
import json
import os
from pathlib import Path

import pytest

from dreamference.admin.local_reads import AdminLocalReads
from dreamference.admin.runner import AdminRunner
from dreamference.node.node_identity import NodeIdentity
from dreamference.vllm_server import model_gate
from dreamference.vllm_server import model_gate_placement as gate_placement
from dreamference.vllm_server.model_gate_placement import GatePlacement
from dreamference.vllm_server.model_gate_service import ModelGateService
from dreamference.vllm_server.model_gate_settings import GATE_DIR_REL, GateSettings

NODE = "11111111-1111-4111-8111-111111111111"
OTHER = "22222222-2222-4222-8222-222222222222"


@pytest.fixture
def home(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda _cls: NODE))
    monkeypatch.setattr(AdminLocalReads, "known_node_ids", staticmethod(lambda: [NODE, OTHER]))
    return tmp_path


def gate(home: Path) -> GatePlacement:
    """A gate as a fresh start has it: only its state folder."""
    return GatePlacement(str(home / GATE_DIR_REL))


def topology(home: Path, rules: dict | None = None) -> None:
    folder = home / GATE_DIR_REL
    folder.mkdir(parents=True, exist_ok=True)
    doc = {"node_id": NODE, "role": "primary", "capacity": 12, "rules": rules or {}}
    (folder / "placement.json").write_text(json.dumps(doc))


def admin(action: str, inputs: dict) -> dict:
    return AdminRunner.run({"action": action, "inputs": inputs}, platform="linux")


def test_the_writer_and_the_gate_use_one_folder(home: Path) -> None:
    assert GateSettings().gate_dir == home / GATE_DIR_REL
    assert model_gate.GATE_DIR.as_posix().endswith("/" + GATE_DIR_REL)


def test_a_drain_set_by_admin_is_read_by_the_gate_and_survives_a_restart(home: Path) -> None:
    running = gate(home)
    assert running.check_maintenance() is None
    done = admin("maintenance.on", {"message": "drain for work", "countdown": "1h"})
    assert done["ok"] is True, done
    seen = running.check_maintenance()
    assert seen is not None and seen.message == "drain for work"
    again = gate(home).check_maintenance()
    assert again is not None and again.message == "drain for work"
    assert admin("maintenance.off", {})["fields"]["changed"] is True
    assert running.check_maintenance() is None


def test_admins_node_rule_reaches_a_running_gate(home: Path) -> None:
    topology(home, {NODE: {"accepts": True, "reservedUser": "bob"}})
    running = gate(home)
    assert running.config().rules[NODE]["reservedUser"] == "bob"
    assert admin("placement.set", {"node": NODE, "accepts": False})["ok"] is True
    assert running.config().rules[NODE] == {
        "accepts": False,
        "reservedUser": None,
        "reservedGroup": None,
    }
    assert gate(home).config().rules[NODE]["accepts"] is False


def test_a_rule_that_restricts_nothing_leaves_a_single_box_without_placement(home: Path) -> None:
    assert admin("placement.set", {"node": NODE, "accepts": True})["ok"] is True
    assert gate(home).config() is None
    assert gate(home).unusable is False


def test_a_restriction_on_a_box_without_placement_is_read_by_the_gate(
    home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda _cls: None))
    assert admin("placement.set", {"node": NODE, "accepts": False})["ok"] is True
    config = gate(home).config()
    assert config is not None and config.node_id == NODE
    assert config.rules[NODE]["accepts"] is False


def test_drain_and_caps_are_stored_for_the_gate(home: Path) -> None:
    settings = GateSettings()
    settings.set_drain(NODE, True)
    settings.set_node_cap(NODE, 3)
    settings.set_user_cap(4)
    stored = gate(home).node_settings()
    assert stored is not None
    assert stored["user_cap"] == 4
    assert stored["nodes"][NODE] == {"drain": True, "cap": 3}
    with pytest.raises(ValueError):
        settings.set_user_cap(0)
    assert gate(home).node_settings() == stored
    topology(home, {NODE: {"reservedUser": "bob"}})
    assert gate(home).config().rules[NODE]["reservedUser"] == "bob"


def test_an_unusable_settings_file_refuses_and_is_not_overwritten(home: Path) -> None:
    topology(home)
    path = home / GATE_DIR_REL / "node-settings.json"
    path.write_text("{broken")
    running = gate(home)
    assert running.config() is None and running.unusable is True
    assert admin("placement.set", {"node": NODE, "accepts": False})["ok"] is False
    assert admin("placement.show", {})["ok"] is False
    assert path.read_text() == "{broken"


def old_values(home: Path, expires: float | None = None) -> Path:
    old = (home / GATE_DIR_REL).parent
    old.mkdir(parents=True, exist_ok=True)
    (old / "maintenance.json").write_text(
        json.dumps({"active": True, "message": "old drain", "expiresAt": expires})
    )
    rule = {"accepts": False, "reservedUser": None, "reservedGroup": None}
    (old / "placement.json").write_text(json.dumps({"rules": {NODE: rule}}))
    return old


@pytest.mark.parametrize("expires", [None, 4_000_000_000])
def test_the_gates_start_sets_old_files_aside_and_applies_nothing(
    home: Path, monkeypatch: pytest.MonkeyPatch, expires: float | None
) -> None:
    old = old_values(home, expires)
    topology(home, {NODE: {"reservedUser": "bob"}})
    monkeypatch.setattr(model_gate, "GATE_DIR", home / GATE_DIR_REL)

    def stop(*_: object, **__: object) -> None:
        raise RuntimeError("stop after the takeover")

    monkeypatch.setattr(model_gate.shutil, "copyfile", stop)
    with pytest.raises(RuntimeError):
        model_gate.ModelGate.start(8000, "image")
    assert gate(home).check_maintenance() is None
    # The gate's own live policy wins: the old rule neither closes nor replaces it.
    assert gate(home).config().rules[NODE] == {
        "accepts": True,
        "reservedUser": "bob",
        "reservedGroup": None,
    }
    assert (old / "maintenance.json.set-aside").is_file()
    assert (old / "placement.json.set-aside").is_file()
    assert not (old / "maintenance.json").exists() and not (old / "placement.json").exists()


def test_an_old_rule_alone_is_not_shown_as_active(home: Path) -> None:
    old_values(home)
    shown = admin("placement.show", {})
    assert shown["ok"] is True, shown
    assert all(n["accepts"] for n in shown["fields"]["nodes"])
    assert f"{NODE} closed" in shown["fields"]["setAside"]
    assert gate(home).config() is None


def test_admin_says_once_what_was_set_aside(home: Path) -> None:
    old_values(home)
    first = admin("maintenance.off", {})
    assert "old drain" in first["fields"]["setAside"] and "old drain" in first["summary"]
    assert "setAside" not in admin("maintenance.off", {})["fields"]
    done = admin("placement.set", {"node": OTHER, "accepts": True})
    assert f"{NODE} closed" in done["fields"]["setAside"]
    assert "setAside" not in admin("placement.show", {})["fields"]
    assert set(GateSettings().rules()) == {OTHER}


@pytest.mark.parametrize("expires", [1, None])
def test_an_old_file_that_says_nothing_is_put_away_quietly(
    home: Path, expires: float | None
) -> None:
    old = old_values(home)
    (old / "maintenance.json").write_text(
        json.dumps({"active": expires is not None, "expiresAt": expires})
    )
    (old / "placement.json").write_text(json.dumps({"rules": {NODE: {"accepts": True}}}))
    GateSettings().set_aside_legacy()
    assert (old / "maintenance.json.moved").is_file()
    assert (old / "placement.json.moved").is_file()


def test_an_old_file_that_cannot_be_read_is_set_aside(
    home: Path, caplog: pytest.LogCaptureFixture
) -> None:
    old = old_values(home)
    (old / "maintenance.json").write_text("{broken")
    GateSettings().set_aside_legacy()
    assert (old / "maintenance.json.unreadable").read_text() == "{broken"
    assert gate(home).check_maintenance() is None
    assert (old / "placement.json.set-aside").is_file()
    assert "cannot be read" in caplog.text


@pytest.mark.parametrize("cleared", ["accepts", "reservedUser", "fleet"])
def test_clearing_a_restriction_leaves_no_session_limit(home: Path, cleared: str) -> None:
    closing = {"node": NODE, "accepts": False}
    if cleared == "reservedUser":
        closing = {"node": NODE, "accepts": True, "reservedUser": "bob"}
    assert admin("placement.set", closing)["ok"] is True
    if cleared == "fleet":
        from dreamference.admin.cluster_index_actions import AdminClusterIndexActions

        AdminClusterIndexActions._apply_placement({"rules": {}})
    else:
        assert admin("placement.set", {"node": NODE, "accepts": True})["ok"] is True
    assert gate(home).config() is None and gate(home).unusable is False


@pytest.mark.parametrize("rule", ["group", "user"])
def test_a_restriction_on_a_single_box_brings_no_session_limit(
    home: Path, monkeypatch: pytest.MonkeyPatch, rule: str
) -> None:
    user, group = (None, "lab") if rule == "group" else ("alice", None)
    GateSettings().set_rule(NODE, True, user, group, NODE)
    service = ModelGateService(("127.0.0.1", 0), ("127.0.0.1", 1), str(home / GATE_DIR_REL))
    service.placement.note_group("alice", "lab")

    async def thirteen() -> list[str]:
        kinds = []
        for _ in range(13):
            # A first attach each time: no last node carries it past a full box.
            service.placement.last_table().clear()
            decision = await service.decide_placement(service.placement.config(), "alice", [])
            kinds.append(decision.kind)
            service.count_session(decision.target, 1)
        return kinds

    assert asyncio.run(thirteen()) == [gate_placement.LOCAL] * 13


def test_an_owners_capacity_stays_under_a_restriction(home: Path) -> None:
    topology(home)
    assert admin("placement.set", {"node": NODE, "accepts": False})["ok"] is True
    assert gate(home).config().capacity == 12


@pytest.mark.parametrize(("payload", "kept"), [({"userCap": None}, None), ({}, 5)])
def test_a_fleet_restore_removes_a_cap_only_when_it_says_null(
    home: Path, payload: dict, kept: int | None
) -> None:
    from dreamference.admin.cluster_index_actions import AdminClusterIndexActions

    GateSettings().set_user_cap(5)
    AdminClusterIndexActions._apply_placement({"rules": {}, **payload})
    assert GateSettings().read()["user_cap"] == kept


def test_clearing_keeps_a_placement_the_owner_set_and_its_rules(home: Path) -> None:
    topology(home, {NODE: {"reservedUser": "bob"}})
    path = home / GATE_DIR_REL / "placement.json"
    before = path.read_text()
    assert admin("placement.set", {"node": NODE, "accepts": False})["ok"] is True
    done = admin("placement.set", {"node": NODE, "accepts": True})
    assert done["fields"]["reservedUser"] == "bob"
    assert path.read_text() == before
    assert gate(home).config().rules[NODE]["reservedUser"] == "bob"
    # Asked again, with no rule of Admin's left to clear: Admin's rule opens the node.
    again = admin("placement.set", {"node": NODE, "accepts": True})
    assert again["fields"]["reservedUser"] is None
    assert gate(home).config().rules[NODE]["reservedUser"] is None


def test_a_save_between_a_readers_look_and_open_is_not_a_fault(
    home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    topology(home)
    GateSettings().set_rule(NODE, True, None, None)
    real_open = os.open

    def saved_meanwhile(path: object, flags: int, *args: object, **kwargs: object) -> int:
        target = Path(str(path))
        if target.name in ("node-settings.json", "placement.json") and not flags & os.O_CREAT:
            fresh = target.with_name(target.name + ".new")
            fresh.write_bytes(target.read_bytes())
            fresh.replace(target)
        return real_open(path, flags, *args, **kwargs)

    running = gate(home)
    monkeypatch.setattr(os, "open", saved_meanwhile)
    assert running.config() is not None
    assert running.unusable is False


@pytest.mark.parametrize(("group", "admitted"), [("lab", True), ("other", False), (None, False)])
def test_a_group_reservation_admits_the_groups_members(
    home: Path, monkeypatch: pytest.MonkeyPatch, group: str | None, admitted: bool
) -> None:
    GateSettings().set_rule(NODE, True, None, "lab", NODE)
    service = ModelGateService(("127.0.0.1", 0), ("127.0.0.1", 1), str(home / GATE_DIR_REL))

    async def accounts(path: str, _bearer: str) -> tuple[int, dict]:
        body = {"sub": "u1", "preferred_username": "alice"}
        if "include=placement_group" in path:
            body["placement_group"] = group
        return 200, body

    async def let_in(*_: object) -> bool:
        return True

    monkeypatch.setattr(service.auth, "fetch", accounts)
    monkeypatch.setattr(service, "precheck_session", let_in)
    headers = [(b"authorization", b"Bearer sk-ragon-fixture")]

    async def attach() -> str:
        admitted = await service.admit_session(None, headers, ("127.0.0.1", b"GET / HTTP/1.1"))
        assert admitted == ("alice", {})
        user, _managed = admitted
        decision = await service.decide_placement(service.placement.config(), user, headers)
        return decision.kind

    assert (asyncio.run(attach()) != gate_placement.REFUSE) is admitted
    config = service.placement.config()
    status, _ = service.placement.set_choice(config, "alice", NODE)
    assert (status == gate_placement.HTTP_OK) is admitted


def test_a_fleet_restore_keeps_caps_with_the_rules(home: Path) -> None:
    source = GateSettings()
    source.set_rule(NODE, False, None, None)
    source.set_node_cap(NODE, 2)
    source.set_user_cap(5)
    from dreamference.admin.cluster_index_actions import AdminClusterIndexActions

    payload = AdminClusterIndexActions._collect_placement()
    (home / GATE_DIR_REL / "node-settings.json").unlink()
    AdminClusterIndexActions._apply_placement(payload)
    stored = source.read()
    assert stored["user_cap"] == 5
    assert stored["nodes"][NODE]["cap"] == 2
    assert stored["nodes"][NODE]["accepts"] is False


def test_placement_shows_which_node_is_drained(home: Path) -> None:
    topology(home)
    GateSettings().set_drain(OTHER, True)
    shown = admin("placement.show", {})["fields"]["nodes"]
    assert {row["id"]: row["drained"] for row in shown} == {NODE: False, OTHER: True}
