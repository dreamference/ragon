"""Unit tests for X14 batch 4 Admin handlers (`index.*`, `alerts.set`, `placement.set`, `maintenance.*`, `fleet.*`)."""

from __future__ import annotations

import base64
import contextlib
import json
import os
import sqlite3
import tempfile
import threading
from collections.abc import Callable, Iterator, Mapping
from hashlib import sha256
from pathlib import Path
from typing import Any

import pytest

from dreamference.accounts.accounts_enterprise_secret_box import SECRET_KEY_BYTES, SECRET_KEY_FILE
from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore
from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.admin.accounts import AdminAccounts
from dreamference.admin.availability import READY, AdminAvailability
from dreamference.admin.cluster_index_actions import AdminClusterIndexActions
from dreamference.admin.fleet_file import FleetFile
from dreamference.admin.local_reads import AdminLocalReads
from dreamference.admin.runner import AdminRunner
from dreamference.config.admin_settings import AdminSettings
from dreamference.config.config_file_storage_manager import USER_LOCK_FILE
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.config.file_lock import FileLock
from dreamference.night_shift.background_quiet_hours import BackgroundQuietHours
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.vllm_server.model_gate_placement import LOCAL, REFUSE, GatePlacement
from dreamference.vllm_server.model_gate_settings import GateSettings
from tests.test_accounts_enterprise import Node

LOCAL_NODE = "11111111-1111-4111-8111-111111111111"
MEMBER_NODE = "22222222-2222-4222-8222-222222222222"
PASSPHRASE = "correct-horse-battery-staple"
FLEET_TEST_PASSWORD = "synthetic-fleet-passphrase-42"
TEST_BUDGET_MB = 4096

BATCH4_ACTIONS = (
    "index.status",
    "index.pause",
    "index.resume",
    "index.budget",
    "alerts.set",
    "fleet.run",
    "placement.set",
    "maintenance.on",
    "maintenance.off",
    "fleet.export",
    "fleet.import",
)


def _run(action: str, inputs: dict[str, Any]) -> dict[str, Any]:
    return AdminRunner.run({"action": action, "inputs": inputs}, platform="linux", airgapped=False)


@pytest.fixture
def cluster_home(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """Isolated HOME, config path and primary role for batch 4 tests."""
    home = tmp_path / "home"
    codex = home / ".ragon"
    cfg = home / ".config" / "dreamference" / "config.toml"
    codex.mkdir(parents=True)
    cfg.parent.mkdir(parents=True)
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("USERPROFILE", str(home))
    monkeypatch.setenv("CODEX_HOME", str(codex))
    if not hasattr(os, "fchmod"):
        monkeypatch.setattr(os, "fchmod", lambda _fd, _mode: None, raising=False)
    monkeypatch.setattr(
        "dreamference.config.config_path_resolver.ConfigPathResolver.user_path",
        classmethod(lambda _cls: cfg),
    )
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda _cls: LOCAL_NODE))
    monkeypatch.setattr(AdminAccounts, "owns_primary", lambda _self: True)
    monkeypatch.setattr(
        AdminLocalReads,
        "known_node_ids",
        staticmethod(lambda: [LOCAL_NODE, MEMBER_NODE]),
    )
    monkeypatch.setattr(AdminClusterIndexActions, "FLEET_TRANSPORT", None)
    monkeypatch.setattr(AdminClusterIndexActions, "STOP_INDEX_SCOPES", lambda: None)
    return home


def test_batch4_actions_are_ready(cluster_home: Path) -> None:
    del cluster_home
    inv = AdminAvailability.inventory(
        AdminAvailability.NodeFacts(platform="linux", has_source=True, airgapped=False)
    )["actions"]
    for action_id in BATCH4_ACTIONS:
        assert inv[action_id]["state"] == READY, action_id
        assert inv[action_id]["handler"] is True


def test_index_controls_pause_resume_budget_and_quiet_hours_enforcement(
    cluster_home: Path,
) -> None:
    ws = cluster_home / "project"
    (ws / ".dreamference").mkdir(parents=True)
    (ws / ".dreamference" / "context_index.json").write_text('{"symbols":[]}')
    reg = cluster_home / ".config" / "dreamference" / "context-workspaces"
    reg.mkdir(parents=True)
    ws_hash = sha256(str(ws).encode("utf-8")).hexdigest()
    (reg / ws_hash).write_bytes(str(ws).encode("utf-8"))

    assert AdminLocalReads.choices("index.dirs") == [ws_hash]
    st0 = _run("index.status", {})
    assert st0["ok"] is True
    assert st0["fields"]["paused"] is False
    assert len(st0["fields"]["items"]) == 1

    assert _run("index.pause", {})["ok"] is True
    assert BackgroundQuietHours.refusal("index") == "Indexing is paused on this node."
    assert _run("index.status", {})["fields"]["paused"] is True

    assert _run("index.resume", {})["ok"] is True
    assert BackgroundQuietHours.refusal("index") is None

    b_res = _run("index.budget", {"memory": TEST_BUDGET_MB})
    assert b_res["ok"] is True
    assert _run("index.status", {})["fields"]["memoryMb"] == TEST_BUDGET_MB


def test_alerts_set_and_placement_maintenance_live_gate_enforcement(
    cluster_home: Path,
) -> None:
    bad_alerts = _run("alerts.set", {"quietFrom": "22:00"})
    assert bad_alerts["ok"] is False

    ok_alerts = _run(
        "alerts.set",
        {"nodeDown": "dashboardAndPhone", "quietFrom": "22:00", "quietTo": "07:00"},
    )
    assert ok_alerts["ok"] is True
    listed = _run("alerts.list", {})
    assert listed["fields"]["channels"]["node-down"] == "dashboardAndPhone"
    assert listed["fields"]["quietFrom"] == "22:00"

    assert (
        _run(
            "placement.set",
            {"node": LOCAL_NODE, "accepts": True, "reservedUser": "alice"},
        )["ok"]
        is True
    )
    state_dir = str(cluster_home / ".local" / "state" / "dreamference" / "model-gate")
    gate = GatePlacement(state_dir)
    cfg = gate.config()
    assert cfg is not None
    assert gate.place(cfg, "alice", None).kind == LOCAL
    assert gate.place(cfg, "bob", None).kind == REFUSE

    assert _run("maintenance.on", {"message": "Upgrading GPUs", "countdown": "30m"})["ok"] is True
    maint_dec = gate.place(cfg, "alice", None)
    assert maint_dec.kind == REFUSE
    assert maint_dec.code == "maintenance"
    assert "Upgrading GPUs" in maint_dec.message

    assert _run("maintenance.off", {})["ok"] is True
    assert gate.place(cfg, "alice", None).kind == LOCAL


def test_fleet_run_export_and_import_round_trip(
    cluster_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    class _StubTransport:
        @contextlib.contextmanager
        def lock(self, _node: str, _action: str) -> Iterator[None]:
            yield

        def run(self, node: str, action: str, _inputs: Mapping[str, Any]) -> Mapping[str, Any]:
            return {"ok": True, "summary": f"{action}@{node}"}

    monkeypatch.setattr(AdminClusterIndexActions, "FLEET_TRANSPORT", _StubTransport())
    fr = _run(
        "fleet.run",
        {"action": "host.check", "inputs": {}, "nodes": [LOCAL_NODE, MEMBER_NODE]},
    )
    assert fr["ok"] is True
    assert len(fr["fields"]["items"]) == len((LOCAL_NODE, MEMBER_NODE))

    _run("placement.set", {"node": LOCAL_NODE, "accepts": False})
    nodes_dir = NodePairing.nodes_dir()
    nodes_dir.mkdir(parents=True, exist_ok=True)
    (nodes_dir / f"{MEMBER_NODE}.json").write_text(
        f'{{"node": "{MEMBER_NODE}", "name": "worker-2", "address": "10.0.0.2"}}'
    )

    exp = _run("fleet.export", {"passphrase": PASSPHRASE, "accounts": False})
    assert exp["ok"] is True
    upload = exp["fields"]["file"]

    (cluster_home / ".local/state/dreamference/model-gate/node-settings.json").unlink()
    (nodes_dir / f"{MEMBER_NODE}.json").unlink()

    wrong = _run("fleet.import", {"file": upload, "passphrase": "wrong-passphrase-123"})
    assert wrong["ok"] is False

    imp = _run("fleet.import", {"file": upload, "passphrase": PASSPHRASE})
    assert imp["ok"] is True
    assert imp["fields"]["sections"] == ["settings", "nodes", "placement"]
    shown = _run("placement.show", {})
    by_id = {row["id"]: row for row in shown["fields"]["nodes"]}
    assert by_id[LOCAL_NODE]["accepts"] is False
    # An imported node is on record, and paired only once it answered through its key (#5790).
    assert any(r["node"] == MEMBER_NODE for r in NodePairing.on_record())
    assert not any(r["node"] == MEMBER_NODE for r in NodePairing.paired())

    # Also verify `fleet.import` opens a v0.9.9.2 fleet file explicitly sealed with `n = 2**15`.
    import json
    import os
    from datetime import UTC, datetime

    from cryptography.hazmat.primitives.ciphers.aead import AESGCM
    from cryptography.hazmat.primitives.kdf.scrypt import Scrypt

    salt, nonce = os.urandom(16), os.urandom(12)
    header = {
        "format": "ragon-fleet",
        "version": 1,
        "kdf": "scrypt",
        "n": 2**15,
        "r": 8,
        "p": 1,
        "salt": base64.b64encode(salt).decode("ascii"),
        "nonce": base64.b64encode(nonce).decode("ascii"),
    }
    aad = json.dumps(header, sort_keys=True, separators=(",", ":")).encode("ascii")
    plain = json.dumps(
        {
            "createdAt": datetime.now(UTC).isoformat(),
            "sections": {
                "settings": {},
                "nodes": [{"node": MEMBER_NODE, "name": "worker-2"}],
                "placement": {"rules": {LOCAL_NODE: {"accepts": True}}},
            },
        },
        sort_keys=True,
    ).encode("utf-8")
    key = Scrypt(salt=salt, length=32, n=2**15, r=8, p=1).derive(PASSPHRASE.encode("utf-8"))
    body = AESGCM(key).encrypt(nonce, plain, aad)
    legacy_blob = json.dumps({**header, "data": base64.b64encode(body).decode("ascii")}).encode(
        "ascii"
    )
    legacy_upload = {
        "name": "ragon-fleet-v0992.json",
        "type": "json",
        "size": len(legacy_blob),
        "data": base64.b64encode(legacy_blob).decode("ascii"),
    }
    legacy_imp = _run("fleet.import", {"file": legacy_upload, "passphrase": PASSPHRASE})
    assert legacy_imp["ok"] is True
    shown_after = _run("placement.show", {})
    by_id_after = {row["id"]: row for row in shown_after["fields"]["nodes"]}
    assert by_id_after[LOCAL_NODE]["accepts"] is True


def test_fleet_round_trip_uses_default_for_invalid_stored_setting(cluster_home: Path) -> None:
    config = ConfigPathResolver.user_path()
    config.write_text("[sidecars.search]\ncache_seconds = 300\ngeneral = false\n", encoding="utf-8")
    exported = _run("fleet.export", {"passphrase": PASSPHRASE, "accounts": False})
    if not exported["ok"]:
        pytest.fail(str(exported))

    config.unlink()
    imported = _run("fleet.import", {"file": exported["fields"]["file"], "passphrase": PASSPHRASE})
    assert imported["ok"] is True, imported["summary"]
    assert AdminSettings.value("sidecars", "searchCacheSeconds", config) == 30
    assert AdminSettings.value("sidecars", "searchGeneral", config) is False


@pytest.mark.parametrize(("local", "kept"), [("", None), ("num_speculative_tokens = 5\n", 5)])
def test_fleet_round_trip_leaves_an_unset_draft_depth_alone(
    cluster_home: Path, local: str, kept: int | None
) -> None:
    exported = _run("fleet.export", {"passphrase": PASSPHRASE, "accounts": False})
    assert exported["ok"] is True, exported["summary"]
    config = ConfigPathResolver.user_path()
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text(local, encoding="utf-8")
    imported = _run("fleet.import", {"file": exported["fields"]["file"], "passphrase": PASSPHRASE})
    assert imported["ok"] is True, imported["summary"]
    assert AdminSettings.value("server", "numSpeculativeTokens", config) == kept


@pytest.fixture
def fleet_accounts_backup(cluster_home: Path) -> tuple[dict[str, Any], str]:
    """Export a synthetic primary account through the Admin runner."""
    store = AccountsStore(primary_name="fleet-fixture", audit_sink=lambda _line: None)
    with contextlib.closing(store.db):
        user = store.create_user("backup-account", FLEET_TEST_PASSWORD)
    exported = _run("fleet.export", {"passphrase": PASSPHRASE, "accounts": True})
    assert exported["ok"] is True
    return exported["fields"]["file"], user["user_id"]


@pytest.fixture
def fleet_restore_home(
    fleet_accounts_backup: tuple[dict[str, Any], str],
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> Path:
    """Switch to an empty home after exporting the backup from the primary."""
    home = tmp_path / "restore-home"
    home.mkdir()
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.setenv("USERPROFILE", str(home))
    monkeypatch.setenv("CODEX_HOME", str(home / ".ragon"))
    monkeypatch.setattr(
        "dreamference.config.config_path_resolver.ConfigPathResolver.user_path",
        classmethod(lambda _cls: home / ".config" / "dreamference" / "config.toml"),
    )
    return home


def test_fleet_import_restores_account_sign_in(
    fleet_accounts_backup: tuple[dict[str, Any], str], fleet_restore_home: Path
) -> None:
    upload, user_id = fleet_accounts_backup
    path = AdminAccounts(fleet_restore_home).store_path
    assert not path.exists()

    restored = _run("fleet.import", {"file": upload, "passphrase": PASSPHRASE})
    assert restored["ok"] is True
    assert "accounts" in restored["fields"]["sections"]
    assert path.is_file()

    store = AccountsStore(path, primary_name="fleet-fixture", audit_sink=lambda _line: None)
    with contextlib.closing(store.db):
        oauth = AccountsService.build(store)
        status, _, tokens = oauth.password_grant(
            {
                "username": "backup-account",
                "password": FLEET_TEST_PASSWORD,
                "client_id": "fleet-restore-test",
            }
        )
        assert status == 200
        status, _, identity = oauth.userinfo({"authorization": f"Bearer {tokens['access_token']}"})
        assert status == 200
        assert identity["sub"] == user_id


@pytest.mark.parametrize("configured_export", [True, False], ids=["configured", "plain"])
def test_fleet_import_preserves_the_local_company_key(
    cluster_home: Path, fleet_accounts_backup: tuple[dict[str, Any], str], configured_export: bool
) -> None:
    upload, _ = fleet_accounts_backup
    path = AdminAccounts(cluster_home).store_path
    node = Node(path)
    with contextlib.closing(node.store.db):
        node.pass_test()
    key_path = path.with_name(SECRET_KEY_FILE)
    before = sha256(key_path.read_bytes()).digest()

    if configured_export:
        exported = _run("fleet.export", {"passphrase": PASSPHRASE, "accounts": True})
        assert exported["ok"] is True
        upload = exported["fields"]["file"]
    restored = _run("fleet.import", {"file": upload, "passphrase": PASSPHRASE})
    assert restored["ok"] is True, restored["summary"]
    assert "accounts" in restored["fields"]["sections"]
    assert key_path.is_file()
    assert sha256(key_path.read_bytes()).digest() == before


def test_fleet_import_damaged_accounts_preserves_existing_store(
    fleet_accounts_backup: tuple[dict[str, Any], str], fleet_restore_home: Path
) -> None:
    upload, _ = fleet_accounts_backup
    sections = FleetFile.open(base64.b64decode(upload["data"]), PASSPHRASE)
    database = base64.b64decode(sections["accounts"])
    sqlite_header = b"SQLite format 3\x00"
    assert database.startswith(sqlite_header)
    damaged_database = sqlite_header + bytes(len(database) - len(sqlite_header))
    sections["accounts"] = base64.b64encode(damaged_database).decode("ascii")
    damaged = FleetFile.seal(sections, PASSPHRASE)
    damaged_upload = {
        **upload,
        "size": len(damaged),
        "data": base64.b64encode(damaged).decode("ascii"),
    }

    path = AdminAccounts(fleet_restore_home).store_path
    existing = AccountsStore(path, primary_name="fleet-fixture", audit_sink=lambda _line: None)
    with contextlib.closing(existing.db):
        existing.create_user("existing-account", FLEET_TEST_PASSWORD)
    before = path.read_bytes()

    restored = _run("fleet.import", {"file": damaged_upload, "passphrase": PASSPHRASE})
    assert (restored["ok"], restored["summary"]) == (False, "accounts")
    assert path.read_bytes() == before


def test_an_unreadable_workspace_entry_does_not_hide_the_others(
    cluster_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    reg = cluster_home / ".config" / "dreamference" / "context-workspaces"
    reg.mkdir(parents=True)
    first, second = cluster_home / "a-work", cluster_home / "b-work"
    for name, root in (("a", first), ("b", second)):
        root.mkdir()
        (reg / name).write_bytes(os.fsencode(root))
    real = Path.read_bytes

    def broken(self: Path) -> bytes:
        if self == reg / "a":
            raise PermissionError(13, "denied")
        return real(self)

    monkeypatch.setattr(Path, "read_bytes", broken)
    assert AdminClusterIndexActions._registered_context_roots() == [second]


@pytest.mark.parametrize("broken", ["accounts", "settings", "placement"])
def test_refused_fleet_import_leaves_settings_nodes_and_placement_unchanged(
    fleet_accounts_backup: tuple[dict[str, Any], str], fleet_restore_home: Path, broken: str
) -> None:
    upload, _ = fleet_accounts_backup
    sections = FleetFile.open(base64.b64decode(upload["data"]), PASSPHRASE)
    good = {"nightShift": {"bestOf": 3}}
    sections["settings"] = good
    sections["nodes"] = [{"node": "a" * 32, "name": "house-9"}]
    sections["placement"] = {"rules": {"a" * 32: {"accepts": False}}}
    if broken == "accounts":
        sections["accounts"] = base64.b64encode(b"SQLite format 3\x00" + bytes(4096)).decode()
    elif broken == "placement":
        # This node's saved gate settings cannot be read, so the rules are refused.
        saved = GateSettings().gate_dir
        saved.mkdir(parents=True)
        (saved / "node-settings.json").write_text("{", encoding="utf-8")
    else:
        sections["settings"] = {**good, "server": {"numSpeculativeTokens": 999}}
    sealed = FleetFile.seal(sections, PASSPHRASE)
    bad = {**upload, "size": len(sealed), "data": base64.b64encode(sealed).decode("ascii")}

    def on_disk() -> dict[str, bytes]:
        return {
            str(p): p.read_bytes()
            for p in fleet_restore_home.rglob("*")
            if p.is_file() and p.suffix in {".toml", ".json", ".db"}
        }

    before = on_disk()
    restored = _run("fleet.import", {"file": bad, "passphrase": PASSPHRASE})
    assert restored["ok"] is False
    assert on_disk() == before
    if broken == "settings":
        assert "server.numSpeculativeTokens" in restored["summary"]


@pytest.mark.parametrize("error", [ValueError, OSError])
@pytest.mark.parametrize("failing", ["placement", "accounts"])
def test_a_fleet_import_that_fails_after_its_checks_is_put_back(
    fleet_accounts_backup: tuple[dict[str, Any], str],
    fleet_restore_home: Path,
    monkeypatch: pytest.MonkeyPatch,
    failing: str,
    error: type[Exception],
) -> None:
    upload, _ = fleet_accounts_backup
    sections = FleetFile.open(base64.b64decode(upload["data"]), PASSPHRASE)
    sections["settings"] = {"nightShift": {"bestOf": 3}}
    sections["nodes"] = [{"node": "a" * 32, "name": "house-9"}]
    sections["placement"] = {"rules": {"a" * 32: {"accepts": False}}}
    sealed = FleetFile.seal(sections, PASSPHRASE)
    changed = {**upload, "size": len(sealed), "data": base64.b64encode(sealed).decode("ascii")}

    def on_disk() -> dict[str, bytes]:
        return {
            str(p): p.read_bytes()
            for p in fleet_restore_home.rglob("*")
            if p.is_file() and p.suffix in {".toml", ".json", ".db"}
        }

    name = f"_apply_{failing}"
    real = getattr(AdminClusterIndexActions, name).__func__
    wrote: list[dict[str, bytes]] = []

    def fails_on_the_live_files(cls, payload, target=None):
        if failing == "placement" and target is not None:
            return real(cls, payload, target)  # the check, on copies
        if failing == "placement":
            real(cls, payload)
        wrote.append(on_disk())
        raise error("the disk went away")

    monkeypatch.setattr(AdminClusterIndexActions, name, classmethod(fails_on_the_live_files))
    before = on_disk()
    restored = _run("fleet.import", {"file": changed, "passphrase": PASSPHRASE})
    assert restored["ok"] is False
    assert wrote and wrote[0] != before  # something had been written when it failed
    assert on_disk() == before


def test_putting_a_saved_file_back_on_a_full_disk_does_not_cut_it_short(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    saved = tmp_path / "config.toml"
    saved.write_bytes(b"before")
    put_back = AdminClusterIndexActions._save_files([saved])
    saved.write_bytes(b"imported")

    def full(source: Path, target: Path) -> Path:
        raise OSError(28, "No space left on device")

    monkeypatch.setattr(Path, "replace", full)
    with pytest.raises(OSError):
        put_back()
    assert saved.read_bytes() == b"imported"
    (kept,) = set(tmp_path.iterdir()) - {saved}
    assert kept.read_bytes() == b"before"
    monkeypatch.undo()
    put_back()
    assert saved.read_bytes() == b"before"
    assert list(tmp_path.iterdir()) == [saved]


def test_one_put_back_that_fails_does_not_stop_the_others(
    fleet_accounts_backup: tuple[dict[str, Any], str], fleet_restore_home: Path
) -> None:
    del fleet_accounts_backup, fleet_restore_home
    undone: list[str] = []

    def saver(name: str):
        def put_back() -> None:
            undone.append(name)
            if name == "nodes":
                raise OSError(28, "No space left on device")

        return lambda: put_back

    def refuse(_payload: object) -> None:
        raise ValueError("refused at apply")

    sealed = FleetFile.seal({"settings": {}, "nodes": [], "placement": {}}, PASSPHRASE)
    with pytest.raises(ValueError, match="refused at apply"):
        FleetFile.restore(
            sealed,
            PASSPHRASE,
            {"settings": lambda _p: None, "nodes": lambda _p: None, "placement": refuse},
            savers={name: saver(name) for name in ("settings", "nodes", "placement")},
        )
    assert undone == ["placement", "nodes", "settings"]


def test_a_refused_import_keeps_a_node_paired_meanwhile(
    fleet_accounts_backup: tuple[dict[str, Any], str],
    fleet_restore_home: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    upload, _ = fleet_accounts_backup
    sections = FleetFile.open(base64.b64decode(upload["data"]), PASSPHRASE)
    sections["nodes"] = [{"node": "a" * 32, "name": "house-9"}]
    sealed = FleetFile.seal(sections, PASSPHRASE)
    changed = {**upload, "size": len(sealed), "data": base64.b64encode(sealed).decode("ascii")}
    paired = NodePairing.record_path("b" * 32)

    def pairs_then_fails(cls, payload, target=None):
        if target is None:
            paired.write_text(json.dumps({"node": "b" * 32, "name": "house-8"}), encoding="utf-8")
            raise OSError("the disk went away")

    monkeypatch.setattr(AdminClusterIndexActions, "_apply_placement", classmethod(pairs_then_fails))
    sections["placement"] = {"rules": {}}
    restored = _run("fleet.import", {"file": changed, "passphrase": PASSPHRASE})
    assert restored["ok"] is False
    assert not NodePairing.record_path("a" * 32).exists()
    assert paired.is_file()


def test_a_failed_accounts_copy_leaves_no_empty_database(
    fleet_accounts_backup: tuple[dict[str, Any], str],
    fleet_restore_home: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from dreamference.node.move_primary import MovePrimary

    upload, _ = fleet_accounts_backup
    store = MovePrimary.paths()["accounts"]
    store.unlink(missing_ok=True)
    real = MovePrimary.sqlite_copy

    def breaks_on_the_live_database(source, target, mode, **kwargs):
        if target.parent != store.parent:
            return real(source, target, mode, **kwargs)
        target.parent.mkdir(parents=True, exist_ok=True)
        target.touch()
        raise OSError(28, "No space left on device")

    monkeypatch.setattr(MovePrimary, "sqlite_copy", staticmethod(breaks_on_the_live_database))
    restored = _run("fleet.import", {"file": upload, "passphrase": PASSPHRASE})
    assert restored["ok"] is False
    assert list(store.parent.iterdir()) == []


@pytest.mark.parametrize("fails", [True, False], ids=["refused", "imported"])
def test_an_accounts_database_opened_during_the_import_is_never_removed(
    fleet_accounts_backup: tuple[dict[str, Any], str],
    fleet_restore_home: Path,
    monkeypatch: pytest.MonkeyPatch,
    fails: bool,
) -> None:
    # The accounts service has just opened its new database: the file is there and still empty.
    from dreamference.node.move_primary import MovePrimary

    upload, _ = fleet_accounts_backup
    store = MovePrimary.paths()["accounts"]
    store.unlink(missing_ok=True)
    real = MovePrimary.sqlite_copy
    opened: list[sqlite3.Connection] = []

    def another_opens_it(source, target, mode, **kwargs):
        live = target.parent == store.parent
        if live and not opened:
            store.parent.mkdir(parents=True, exist_ok=True)
            opened.append(sqlite3.connect(store))
            opened[0].execute("SELECT * FROM sqlite_master").fetchall()
            store.touch()
        if live and fails:
            raise OSError(28, "No space left on device")
        real(source, target, mode, **kwargs)

    monkeypatch.setattr(MovePrimary, "sqlite_copy", staticmethod(another_opens_it))
    restored = _run("fleet.import", {"file": upload, "passphrase": PASSPHRASE})
    assert restored["ok"] is not fails
    with contextlib.closing(opened[0]) as service:
        # What the service writes through its open file is what the next reader finds.
        service.execute("CREATE TABLE written_by_the_service (x)")
        service.commit()
        with contextlib.closing(sqlite3.connect(store)) as reader:
            tables = {name for (name,) in reader.execute("SELECT name FROM sqlite_master")}
    assert "written_by_the_service" in tables
    assert ("users" in tables) is not fails


def _sealed_upload(upload: dict[str, Any], sections: dict[str, Any]) -> dict[str, Any]:
    sealed = FleetFile.seal(sections, PASSPHRASE)
    return {**upload, "size": len(sealed), "data": base64.b64encode(sealed).decode("ascii")}


def test_a_second_import_cannot_start_while_one_applies(
    fleet_accounts_backup: tuple[dict[str, Any], str],
    fleet_restore_home: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    # So putting a refused import back can never remove the records of another import: the
    # runner holds the node's change lock for the whole of an import.
    upload, _ = fleet_accounts_backup
    one = _sealed_upload(
        upload, {"nodes": [{"node": "a" * 32, "name": "house-9"}], "placement": {"rules": {}}}
    )
    two = _sealed_upload(upload, {"nodes": [{"node": "c" * 32, "name": "house-7"}]})
    answers: list[dict[str, Any]] = []
    other = threading.Thread(
        target=lambda: answers.append(_run("fleet.import", {"file": two, "passphrase": PASSPHRASE}))
    )

    def fails_while_another_import_arrives(cls, payload, target=None):
        if target is None:
            other.start()
            other.join(timeout=30)
            raise OSError("the disk went away")

    monkeypatch.setattr(
        AdminClusterIndexActions,
        "_apply_placement",
        classmethod(fails_while_another_import_arrives),
    )
    assert _run("fleet.import", {"file": one, "passphrase": PASSPHRASE})["ok"] is False
    assert [answer.get("refused") for answer in answers] == ["busy_now"]
    assert not NodePairing.record_path("c" * 32).exists()


def test_a_refused_import_keeps_a_setting_another_writer_saved_meanwhile(
    fleet_accounts_backup: tuple[dict[str, Any], str],
    fleet_restore_home: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    upload, _ = fleet_accounts_backup
    changed = _sealed_upload(
        upload, {"settings": {"nightShift": {"bestOf": 3}}, "placement": {"rules": {}}}
    )
    config = ConfigPathResolver.user_path()

    def another_writer_then_fails(cls, payload, target=None):
        if target is None:
            config.write_text(config.read_text() + "\n# saved meanwhile\n", encoding="utf-8")
            raise OSError("the disk went away")

    monkeypatch.setattr(
        AdminClusterIndexActions, "_apply_placement", classmethod(another_writer_then_fails)
    )
    assert _run("fleet.import", {"file": changed, "passphrase": PASSPHRASE})["ok"] is False
    assert "# saved meanwhile" in config.read_text()


def _write_during_a_refused_import(
    monkeypatch: pytest.MonkeyPatch,
    upload: dict[str, Any],
    section: str,
    moment: str,
    write: Callable[[], object],
) -> None:
    """Imports a file refused at its accounts while `write` runs on another thread.

    `write` starts right after `section` was written, while a later section is applied, or when
    the put-back has compared the file and is about to replace it. It gets a second to finish.
    """
    other = threading.Thread(target=write)

    def start() -> None:
        if other.ident is None:
            other.start()
            other.join(timeout=1)

    real_apply = getattr(AdminClusterIndexActions, f"_apply_{section}").__func__
    real_put_back = AdminClusterIndexActions._put_file_back

    def applies(cls, payload, target=None):
        real_apply(cls, payload, target)
        if target is None and moment == "after-the-write":
            start()

    def refuses(cls, payload):
        if moment == "while-applying":
            start()
        raise OSError("the disk went away")

    def puts_back(path, data, kept):
        if moment == "before-the-put-back":
            start()
        real_put_back(path, data, kept)

    monkeypatch.setattr(AdminClusterIndexActions, f"_apply_{section}", classmethod(applies))
    monkeypatch.setattr(AdminClusterIndexActions, "_apply_accounts", classmethod(refuses))
    monkeypatch.setattr(AdminClusterIndexActions, "_put_file_back", puts_back)
    assert _run("fleet.import", {"file": upload, "passphrase": PASSPHRASE})["ok"] is False
    assert other.ident is not None
    other.join(timeout=30)
    assert not other.is_alive()


def test_the_launcher_holds_the_same_lock_for_the_settings_file() -> None:
    # `/airgapped default` and three more launcher commands, and `ragon sync exclude`, write that file from Rust.
    root = Path(__file__).parents[1]
    source = root / "ragon-rs/airgapped/src/lib.rs"
    assert f'const USER_LOCK_FILE: &str = "{USER_LOCK_FILE}";' in source.read_text(encoding="utf-8")
    for writer in (
        "ragon-rs/src/airgapped.rs",
        "ragon-rs/src/chat.rs",
        "ragon-rs/src/compat.rs",
        "ragon-rs/src/prompt.rs",
        "ragon-rs/sync/src/config.rs",
    ):
        assert "ragon_airgapped::hold_user_config(" in (root / writer).read_text(
            encoding="utf-8"
        ), writer


MOMENTS = ("after-the-write", "while-applying", "before-the-put-back")


@pytest.mark.parametrize("moment", MOMENTS)
def test_a_setting_saved_during_a_refused_import_stays_and_the_imported_one_goes(
    fleet_accounts_backup: tuple[dict[str, Any], str],
    fleet_restore_home: Path,
    monkeypatch: pytest.MonkeyPatch,
    moment: str,
) -> None:
    upload, _ = fleet_accounts_backup
    sections = FleetFile.open(base64.b64decode(upload["data"]), PASSPHRASE)
    sections["settings"] = {"nightShift": {"bestOf": 5}}
    config = ConfigPathResolver.user_path()
    AdminSettings.set("nightShift", {"bestOf": 2}, config)
    _write_during_a_refused_import(
        monkeypatch,
        _sealed_upload(upload, sections),
        "settings",
        moment,
        lambda: AdminSettings.set("server", {"maxAgentRuns": 7}, config),
    )
    assert AdminSettings.value("server", "maxAgentRuns", config) == 7
    assert AdminSettings.value("nightShift", "bestOf", config) == 2


@pytest.mark.parametrize("moment", MOMENTS)
def test_a_drain_set_during_a_refused_import_stays_and_the_imported_rules_go(
    fleet_accounts_backup: tuple[dict[str, Any], str],
    fleet_restore_home: Path,
    monkeypatch: pytest.MonkeyPatch,
    moment: str,
) -> None:
    upload, _ = fleet_accounts_backup
    sections = FleetFile.open(base64.b64decode(upload["data"]), PASSPHRASE)
    sections["placement"] = {"rules": {"a" * 32: {"accepts": False}}}
    gate = GateSettings()
    gate.set_drain("b" * 32, True)
    _write_during_a_refused_import(
        monkeypatch,
        _sealed_upload(upload, sections),
        "placement",
        moment,
        lambda: gate.set_drain("d" * 32, True),
    )
    assert sorted(gate.read()["nodes"]) == ["b" * 32, "d" * 32]
    assert not (gate.gate_dir / "placement.json").exists()


def test_one_file_that_cannot_be_put_back_does_not_stop_the_rest_of_its_section(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    first, second = tmp_path / "node-settings.json", tmp_path / "placement.json"
    for path in (first, second):
        path.write_bytes(b"before")
    put_back = AdminClusterIndexActions._save_files([first, second])
    for path in (first, second):
        path.write_bytes(b"imported")
    real = Path.replace

    def full_for_the_first(source: Path, target: Path) -> Path:
        if Path(target).name == first.name:
            raise OSError(28, "No space left on device")
        return real(source, target)

    monkeypatch.setattr(Path, "replace", full_for_the_first)
    with pytest.raises(OSError):
        put_back()
    assert second.read_bytes() == b"before"


def test_a_failed_accounts_copy_keeps_a_database_another_writer_made(
    fleet_accounts_backup: tuple[dict[str, Any], str],
    fleet_restore_home: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    from dreamference.node.move_primary import MovePrimary

    upload, _ = fleet_accounts_backup
    store = MovePrimary.paths()["accounts"]
    store.unlink(missing_ok=True)

    def another_writer_then_fails(cls, payload):
        store.parent.mkdir(parents=True, exist_ok=True)
        store.write_bytes(b"made by the accounts service")
        raise OSError("the disk went away")

    monkeypatch.setattr(
        AdminClusterIndexActions, "_apply_accounts", classmethod(another_writer_then_fails)
    )
    assert _run("fleet.import", {"file": upload, "passphrase": PASSPHRASE})["ok"] is False
    assert store.read_bytes() == b"made by the accounts service"


def _company_fleet_file() -> tuple[dict[str, Any], str]:
    """A real company client secret in the accounts, and the fleet file exported with them."""
    path = AccountsStore.default_path()
    path.parent.mkdir(parents=True, exist_ok=True)
    node = Node(path)
    secret = node.secret
    node.store.db.close()
    exported = _run("fleet.export", {"passphrase": PASSPHRASE, "accounts": True})
    assert exported["ok"] is True, exported
    return exported["fields"]["file"], secret


def _opened_client_secret() -> str:
    store = AccountsStore(AccountsStore.default_path(), "primary")
    with contextlib.closing(store.db):
        state = AccountsEnterpriseStore(store)
        config = state.staged_or_active()
        assert config is not None
        return state.client_secret(config)


@pytest.mark.parametrize(
    "new_primary_key", [None, os.urandom(SECRET_KEY_BYTES)], ids=["none", "other"]
)
def test_fleet_import_carries_the_company_sign_in_key(
    cluster_home: Path, new_primary_key: bytes | None
) -> None:
    del cluster_home
    upload, secret = _company_fleet_file()
    path = AccountsStore.default_path()
    for left in path.parent.glob(f"{path.name}*"):
        left.unlink()
    key = path.with_name(SECRET_KEY_FILE)
    key.unlink()
    if new_primary_key is not None:
        key.write_bytes(new_primary_key)

    imported = _run("fleet.import", {"file": upload, "passphrase": PASSPHRASE})

    assert imported["ok"] is True, imported
    assert _opened_client_secret() == secret
    assert "Company sign-in setup was carried over." in imported["summary"]


def test_fleet_import_of_a_file_without_the_key_says_to_set_company_sign_in_up_again(
    cluster_home: Path,
) -> None:
    del cluster_home
    upload, _secret = _company_fleet_file()
    sections = FleetFile.open(base64.b64decode(upload["data"]), PASSPHRASE)
    section = sections["accounts"]
    # The shape of a file made before the key travelled: the database alone.
    sections["accounts"] = section if isinstance(section, str) else section["accounts"]
    blob = FleetFile.seal(sections, PASSPHRASE)
    old = {**upload, "size": len(blob), "data": base64.b64encode(blob).decode("ascii")}

    imported = _run("fleet.import", {"file": old, "passphrase": PASSPHRASE})

    assert imported["ok"] is True, imported
    assert "Set up company sign-in again." in imported["summary"]


def _primary_with_another_company_key() -> tuple[dict[str, Any], str, Path]:
    """A fleet file from one company set-up, and this primary with another one of its own."""
    upload, _secret = _company_fleet_file()
    path = AccountsStore.default_path()
    for left in path.parent.glob(f"{path.name}*"):
        left.unlink()
    path.with_name(SECRET_KEY_FILE).unlink()
    node = Node(path)
    node.store.db.close()
    return upload, node.secret, path.with_name(SECRET_KEY_FILE)


def _break_the_copy(monkeypatch: pytest.MonkeyPatch, folder: Path, error: Exception) -> None:
    """Every copy into the live database, or one built beside it, fails; the checker's works."""
    from dreamference.node.move_primary import MovePrimary

    real = MovePrimary.sqlite_copy

    def breaks(source: Path, target: Path, mode: int, **kwargs: Any) -> None:
        if target.parent != folder:
            return real(source, target, mode, **kwargs)
        target.parent.mkdir(parents=True, exist_ok=True)
        target.touch()
        raise error

    monkeypatch.setattr(MovePrimary, "sqlite_copy", staticmethod(breaks))


COPY_ERRORS = [sqlite3.OperationalError("disk I/O error"), OSError(28, "No space left on device")]


@pytest.mark.parametrize("error", COPY_ERRORS, ids=["database", "disk"])
def test_a_failed_accounts_copy_keeps_the_company_key(
    cluster_home: Path, monkeypatch: pytest.MonkeyPatch, error: Exception
) -> None:
    del cluster_home
    upload, secret, key = _primary_with_another_company_key()
    before = key.read_bytes()
    _break_the_copy(monkeypatch, key.parent, error)

    imported = _run("fleet.import", {"file": upload, "passphrase": PASSPHRASE})

    assert imported["ok"] is False, imported
    assert key.read_bytes() == before
    assert _opened_client_secret() == secret


def test_a_failed_accounts_copy_puts_the_company_key_back_on_a_full_disk(
    cluster_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    # The incoming key still fits; the copy of the database fills the disk, and nothing new fits then.
    del cluster_home
    from dreamference.node.move_primary import MovePrimary

    upload, secret, key = _primary_with_another_company_key()
    before, names = key.read_bytes(), sorted(path.name for path in key.parent.iterdir())
    replaced: list[bool] = []

    def fills_the_disk(source: Path, target: Path, mode: int, **kwargs: Any) -> None:
        if target.parent != key.parent:
            return real_copy(source, target, mode, **kwargs)
        replaced.append(key.read_bytes() != before)
        raise OSError(28, "No space left on device")

    def no_room(make: Callable[..., Any]) -> Callable[..., Any]:
        def makes(*args: Any, **kwargs: Any) -> Any:
            if replaced and Path(kwargs.get("dir") or tempfile.gettempdir()) == key.parent:
                raise OSError(28, "No space left on device")
            return make(*args, **kwargs)

        return makes

    real_copy = MovePrimary.sqlite_copy
    monkeypatch.setattr(MovePrimary, "sqlite_copy", staticmethod(fills_the_disk))
    monkeypatch.setattr(tempfile, "mkstemp", no_room(tempfile.mkstemp))
    monkeypatch.setattr(tempfile, "mkdtemp", no_room(tempfile.mkdtemp))

    imported = _run("fleet.import", {"file": upload, "passphrase": PASSPHRASE})

    assert replaced == [True]
    assert imported["ok"] is False, imported
    kept = key.is_file() and key.read_bytes() == before  # a failure prints no key
    assert kept, "the old company key is gone"
    assert _opened_client_secret() == secret
    assert sorted(path.name for path in key.parent.iterdir()) == names


@pytest.mark.parametrize(
    "old_key", [None, os.urandom(SECRET_KEY_BYTES)], ids=["no-key", "another-key"]
)
def test_a_failed_first_accounts_copy_leaves_the_key_as_it_was(
    cluster_home: Path, monkeypatch: pytest.MonkeyPatch, old_key: bytes | None
) -> None:
    del cluster_home
    upload, _secret = _company_fleet_file()
    path = AccountsStore.default_path()
    for left in path.parent.glob(f"{path.name}*"):
        left.unlink()
    key = path.with_name(SECRET_KEY_FILE)
    key.unlink()
    if old_key is not None:
        key.write_bytes(old_key)
    _break_the_copy(monkeypatch, path.parent, OSError(28, "No space left on device"))

    imported = _run("fleet.import", {"file": upload, "passphrase": PASSPHRASE})

    assert imported["ok"] is False, imported
    assert (key.read_bytes() if key.is_file() else None) == old_key
    assert not path.exists()


def test_accounts_built_aside_leave_the_live_company_key_alone(cluster_home: Path) -> None:
    from dreamference.node.move_primary import MovePrimary

    upload, _secret, key = _primary_with_another_company_key()
    before = key.read_bytes()
    section = FleetFile.open(base64.b64decode(upload["data"]), PASSPHRASE)["accounts"]

    MovePrimary.node_accounts_take(section, cluster_home / "aside" / "accounts.db")

    assert key.read_bytes() == before


@pytest.mark.parametrize("error", COPY_ERRORS, ids=["database", "disk"])
def test_a_failed_accounts_take_puts_the_key_back_and_leaves_no_new_database(
    cluster_home: Path, monkeypatch: pytest.MonkeyPatch, error: Exception
) -> None:
    del cluster_home
    from dreamference.node.move_primary import MovePrimary

    upload, _secret = _company_fleet_file()
    section = FleetFile.open(base64.b64decode(upload["data"]), PASSPHRASE)["accounts"]
    path = AccountsStore.default_path()
    for left in path.parent.glob(f"{path.name}*"):
        left.unlink()
    key = path.with_name(SECRET_KEY_FILE)
    before = os.urandom(SECRET_KEY_BYTES)
    key.write_bytes(before)
    _break_the_copy(monkeypatch, path.parent, error)

    with pytest.raises((ValueError, OSError)):
        MovePrimary.node_accounts_take(section)

    assert key.read_bytes() == before
    assert not path.exists()


def test_a_failed_import_on_a_disk_without_links_leaves_the_key_as_it_was(
    cluster_home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    # The database built aside cannot be linked into place, and the copy made instead fails.
    del cluster_home
    from dreamference.node.move_primary import MovePrimary

    upload, _secret = _company_fleet_file()
    path = AccountsStore.default_path()
    for left in path.parent.glob(f"{path.name}*"):
        left.unlink()
    key = path.with_name(SECRET_KEY_FILE)
    before = os.urandom(SECRET_KEY_BYTES)
    key.write_bytes(before)
    real = MovePrimary.sqlite_copy

    def breaks(source: Path, target: Path, mode: int, **kwargs: Any) -> None:
        if target != path:
            return real(source, target, mode, **kwargs)
        raise OSError(28, "No space left on device")

    def no_links(_self: Path, _target: Path) -> None:
        raise OSError(95, "Operation not supported")

    monkeypatch.setattr(MovePrimary, "sqlite_copy", staticmethod(breaks))
    monkeypatch.setattr(Path, "hardlink_to", no_links)

    imported = _run("fleet.import", {"file": upload, "passphrase": PASSPHRASE})

    assert imported["ok"] is False, imported
    assert key.read_bytes() == before
    assert not path.exists()


def test_empty_accounts_built_aside_leave_the_live_company_key_alone(cluster_home: Path) -> None:
    from dreamference.node.move_primary import MovePrimary

    key = AccountsStore.default_path().with_name(SECRET_KEY_FILE)
    key.parent.mkdir(parents=True, exist_ok=True)
    before = os.urandom(SECRET_KEY_BYTES)
    key.write_bytes(before)

    MovePrimary.node_accounts_take(
        {"accounts": "", "enterpriseKey": ""}, cluster_home / "aside" / "accounts.db"
    )

    assert key.is_file() and key.read_bytes() == before


def test_alerts_set_keeps_the_field_another_writer_saves_meanwhile(cluster_home: Path) -> None:
    """`admin-alerts.json` has two writers: each holds `admin-alerts.lock` from read to write."""
    state = cluster_home / ".local" / "state" / "dreamference"
    state.mkdir(parents=True, exist_ok=True)
    path = state / "admin-alerts.json"
    path.write_text('{"channels": {}}', encoding="utf-8")
    results: list[dict[str, Any]] = []
    second = threading.Thread(
        target=lambda: results.append(
            AdminClusterIndexActions.alerts_set({"diskFull": "dashboardAndPhone"})
        )
    )
    with FileLock.holding(state / "admin-alerts.lock"):
        stored = json.loads(path.read_text(encoding="utf-8"))
        second.start()
        second.join(0.5)  # an unlocked writer finishes here, and is then written over
        stored["channels"]["node-down"] = "dashboardAndPhone"
        path.write_text(json.dumps(stored), encoding="utf-8")
    second.join(30)
    assert results[0]["ok"] is True
    channels = json.loads(path.read_text(encoding="utf-8"))["channels"]
    assert channels["node-down"] == "dashboardAndPhone"
    assert channels.get("disk-full") == "dashboardAndPhone"
