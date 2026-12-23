"""Admin's drain and node settings are saved once, where the gate reads them (tracker #1098)."""

from __future__ import annotations

import json
from pathlib import Path

import pytest

from dreamference.admin.local_reads import AdminLocalReads
from dreamference.admin.runner import AdminRunner
from dreamference.node.node_identity import NodeIdentity
from dreamference.vllm_server import model_gate
from dreamference.vllm_server.model_gate_placement import GatePlacement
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


def old_values(home: Path) -> Path:
    old = (home / GATE_DIR_REL).parent
    old.mkdir(parents=True, exist_ok=True)
    (old / "maintenance.json").write_text(
        json.dumps({"active": True, "message": "old drain", "expiresAt": None})
    )
    rule = {"accepts": False, "reservedUser": None, "reservedGroup": None}
    (old / "placement.json").write_text(json.dumps({"rules": {NODE: rule}}))
    return old


def test_old_values_are_taken_over_once_at_the_gates_first_start(
    home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    old = old_values(home)
    monkeypatch.setattr(model_gate, "GATE_DIR", home / GATE_DIR_REL)

    def stop(*_: object, **__: object) -> None:
        raise RuntimeError("stop after the takeover")

    monkeypatch.setattr(model_gate.shutil, "copyfile", stop)
    with pytest.raises(RuntimeError):
        model_gate.ModelGate.start(8000, "image")
    assert gate(home).check_maintenance().message == "old drain"
    assert gate(home).node_settings()["nodes"][NODE]["accepts"] is False
    assert (old / "maintenance.json.moved").is_file()
    assert not (old / "maintenance.json").exists() and not (old / "placement.json").exists()
    # A rule that never had an effect does not start placement by itself at an upgrade.
    assert gate(home).config() is None
    assert admin("maintenance.off", {})["ok"] is True
    GateSettings().adopt_legacy()
    assert gate(home).check_maintenance() is None


def test_admin_takes_old_values_over_before_it_writes(home: Path) -> None:
    old_values(home)
    assert admin("placement.set", {"node": OTHER, "accepts": True})["ok"] is True
    assert set(GateSettings().rules()) == {NODE, OTHER}


def test_what_the_gate_already_holds_wins_over_the_old_values(home: Path) -> None:
    old_values(home)
    GateSettings().set_rule(NODE, True, "carol", None)
    GateSettings().set_maintenance({"active": True, "message": "new drain"})
    GateSettings().adopt_legacy()
    assert GateSettings().rules()[NODE]["reservedUser"] == "carol"
    assert gate(home).check_maintenance().message == "new drain"


def test_an_old_file_that_cannot_be_read_is_set_aside(
    home: Path, caplog: pytest.LogCaptureFixture
) -> None:
    old = old_values(home)
    (old / "maintenance.json").write_text("{broken")
    GateSettings().adopt_legacy()
    assert (old / "maintenance.json.unreadable").read_text() == "{broken"
    assert gate(home).check_maintenance() is None
    assert GateSettings().rules()[NODE]["accepts"] is False
    assert "cannot be read" in caplog.text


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
