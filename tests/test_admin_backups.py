"""T41: backups of a node (row A40): destinations, mount identity, encrypted file, key, schedule, restore."""

import contextlib
import io
import json
import os
import shutil
import sqlite3
from datetime import UTC, datetime, timedelta, timezone
from pathlib import Path

import pytest

from dreamference.admin import catalogue
from dreamference.admin.backup_error import BackupError
from dreamference.admin.backups import MAX_BYTES, SERVICE_UNIT, TIMER_UNIT, AdminBackups
from dreamference.admin.runner import AdminRunner

PASS = "correct horse battery"
NOW = datetime(2026, 12, 4, 10, 0, tzinfo=UTC)


@pytest.fixture
def world(tmp_path: Path, monkeypatch: pytest.MonkeyPatch):
    home = tmp_path / "home"
    roots = tmp_path / "shares"
    (roots / "nas").mkdir(parents=True)
    (home / ".config" / "dreamference").mkdir(parents=True)
    (home / ".config" / "dreamference" / "config.toml").write_text(
        f'[admin]\nbackup_roots = ["{roots}"]\nsecret_setting = "hunter2-setting"\n',
        encoding="utf-8",
    )
    db = home / ".local" / "share" / "dreamference" / "accounts" / "accounts.db"
    db.parent.mkdir(parents=True)
    conn = sqlite3.connect(db)
    conn.execute("create table users (name text, hash text)")
    conn.execute("insert into users values ('alice-the-admin', 'pbkdf2$hash-xyz')")
    conn.commit()
    conn.close()
    mounted = {str((roots / "nas").resolve())}
    sources = {str((roots / "nas").resolve()): "cifs://nas.lan/backups:/"}
    systemctl_calls: list[list[str]] = []
    monkeypatch.setattr(
        AdminBackups,
        "run_systemctl",
        classmethod(lambda _cls, args: systemctl_calls.append(list(args)) or 0),
    )
    now_box = [NOW]
    backups = AdminBackups(
        home,
        is_mount=lambda p: str(p.resolve()) in mounted,
        mount_source=lambda p: sources.get(str(p.resolve())),
        clock=lambda: now_box[0],
    )
    return backups, roots, mounted, sources, systemctl_calls, now_box, db


def test_destinations_are_the_own_folder_and_mounted_shares(world):
    backups, roots, _mounted, _sources, _calls, _now, _db = world
    (roots / "plain").mkdir()
    assert backups.destinations() == ["this-node", "nas"]


@pytest.mark.parametrize("typed", ["/tmp", "../x", "relative", "", "nas/..", str(Path("/")), "NAS"])
def test_a_destination_not_in_the_list_is_refused(world, typed):
    backups, _roots, _mounted, _sources, _calls, _now, _db = world
    with pytest.raises(BackupError):
        backups.set_destination(typed, PASS)
    assert backups.held_key() is None


def test_a_dotdot_form_of_a_listed_share_is_refused(world):
    backups, _roots, _mounted, _sources, _calls, _now, _db = world
    with pytest.raises(BackupError):
        backups.set_destination("nas/../nas", PASS)


def test_a_symlink_out_of_the_root_is_not_offered(world, tmp_path):
    backups, roots, mounted, _sources, _calls, _now, _db = world
    outside = tmp_path / "outside"
    outside.mkdir()
    (roots / "link").symlink_to(outside)
    mounted.add(str(outside.resolve()))
    assert "link" not in backups.destinations()
    with pytest.raises(BackupError):
        backups.set_destination("link", PASS)


def test_the_file_on_the_share_is_encrypted(world):
    backups, roots, _mounted, _sources, _calls, _now, _db = world
    backups.set_destination("nas", PASS)
    assert backups.run()["ok"]
    (file,) = (roots / "nas").iterdir()
    blob = file.read_bytes()
    for word in (
        b"alice-the-admin",
        b"pbkdf2",
        b"hash-xyz",
        b"hunter2-setting",
        b"backup_roots",
        PASS.encode(),
    ):
        assert word not in blob
    assert oct(file.stat().st_mode & 0o777) == "0o600"
    doc = json.loads(blob)
    assert doc["format"] == "ragon-backup"
    assert doc["file"] == file.name and doc["createdAt"] == "2026-12-04T10:00:00Z"


def test_the_key_file_is_private_and_holds_no_passphrase(world):
    backups, _roots, _mounted, _sources, _calls, _now, _db = world
    out = backups.set_destination("nas", PASS)
    key = backups._key_path
    assert oct(key.stat().st_mode & 0o777) == "0o600"
    assert PASS not in key.read_text() and out["fields"]["fingerprint"] in key.read_text()
    assert PASS not in json.dumps(out) and PASS not in backups._state_path.read_text()


def test_restore_keeps_accounts_inode_so_an_open_connection_sees_restored_rows(world):
    backups, _roots, _mounted, _sources, _calls, _now, db = world
    backups.set_destination("nas", PASS)
    assert backups.run()["ok"]
    (name,) = backups.backups()

    # Simulate the persistent connection AccountsStore holds open while restore runs.
    live = sqlite3.connect(db, check_same_thread=False)
    try:
        inode_before = db.stat().st_ino
        live.execute("insert into users values ('revoked-admin', 'pbkdf2$old')")
        live.execute("update users set hash = 'pbkdf2$changed' where name = 'alice-the-admin'")
        live.commit()
        assert len(live.execute("select * from users").fetchall()) == 2

        result = backups.restore(name, None)
        assert result["fields"]["restored"] == ["accounts", "settings"]
        assert result["fields"]["createdAt"] == "2026-12-04T10:00:00Z"
        assert "2026-12-04T10:00:00Z" in result["summary"]
        assert db.stat().st_ino == inode_before
        assert oct(db.stat().st_mode & 0o777) == "0o600"
        rows = live.execute("select name, hash from users").fetchall()
        assert rows == [("alice-the-admin", "pbkdf2$hash-xyz")]
    finally:
        live.close()


def test_restore_also_works_when_accounts_db_is_missing(world):
    backups, _roots, _mounted, _sources, _calls, _now, db = world
    backups.set_destination("nas", PASS)
    backups.run()
    db.unlink()
    (name,) = backups.backups()
    result = backups.restore(name, None)
    assert result["fields"]["restored"] == ["accounts", "settings"]
    with contextlib.closing(sqlite3.connect(db)) as conn:
        assert conn.execute("select name from users").fetchone() == ("alice-the-admin",)


def test_restore_on_a_new_node_needs_passphrase_keeps_derived_key_and_allows_next_backup(
    world, tmp_path
):
    backups, roots, mounted, sources, _calls, _now, _db = world
    backups.set_destination("nas", PASS)
    backups.run()
    (name,) = backups.backups()

    fresh_home = tmp_path / "fresh"
    (fresh_home / ".config" / "dreamference").mkdir(parents=True)
    (fresh_home / ".config" / "dreamference" / "config.toml").write_text(
        f'[admin]\nbackup_roots = ["{roots}"]\n', encoding="utf-8"
    )
    fresh = AdminBackups(
        fresh_home,
        is_mount=lambda p: str(p.resolve()) in mounted,
        mount_source=lambda p: sources.get(str(p.resolve())),
        clock=lambda: NOW + timedelta(minutes=5),
    )
    with pytest.raises(BackupError, match="passphrase is needed"):
        fresh.restore(name, None, destination="nas")
    with pytest.raises(BackupError, match="wrong"):
        fresh.restore(name, "not the passphrase", destination="nas")
    assert not fresh.accounts_path.exists()
    assert fresh.held_key() is None

    restored = fresh.restore(name, PASS, destination="nas")
    assert fresh.accounts_path.exists()
    assert restored["fields"]["keyKept"] is True
    assert fresh.held_key() is not None
    assert PASS not in fresh._key_path.read_text(encoding="utf-8")
    # Subsequent backup.now and scheduled runs succeed without setting destination again.
    assert fresh.run()["ok"] is True
    assert fresh.run(scheduled=True)["ok"] is True

    # A wrong passphrase is still refused even on a node that holds the key.
    with pytest.raises(BackupError, match="wrong"):
        backups.restore(name, "not the passphrase")


def test_a_changed_file_is_refused_and_a_path_is_not_a_backup_name(world):
    backups, roots, _mounted, _sources, _calls, _now, _db = world
    backups.set_destination("nas", PASS)
    backups.run()
    (name,) = backups.backups()
    path = roots / "nas" / name
    doc = json.loads(path.read_bytes())
    doc["data"] = doc["data"][:-8] + ("AAAAAAAA" if doc["data"][-8:] != "AAAAAAAA" else "BBBBBBBB")
    path.write_bytes(json.dumps(doc).encode())
    with pytest.raises(BackupError):
        backups.restore(name, None)
    for bad in ("../../etc/passwd", str(path), "nope.bak"):
        with pytest.raises(BackupError):
            backups.restore(bad, PASS)


def test_renamed_backup_or_forged_created_at_is_refused(world):
    backups, roots, _mounted, _sources, _calls, _now, _db = world
    backups.set_destination("nas", PASS)
    backups.run()
    (old_name,) = backups.backups()
    entries = backups.status()["fields"]["backups"]
    assert entries == [{"file": old_name, "createdAt": "2026-12-04T10:00:00Z", "verified": True}]

    # Case 1: attacker renames an older backup to a newer timestamp without changing its body.
    newer_name = "ragon-backup-20261205T100000Z.bak"
    renamed = roots / "nas" / newer_name
    (roots / "nas" / old_name).rename(renamed)
    assert backups.status()["fields"]["backups"] == []
    with pytest.raises(BackupError, match="does not match"):
        backups.restore(newer_name, None)
    with pytest.raises(BackupError, match="does not match"):
        backups.restore(newer_name, PASS)

    # Case 2: attacker also rewrites header.file and header.createdAt to match the newer filename.
    doc = json.loads(renamed.read_bytes())
    doc["file"] = newer_name
    doc["createdAt"] = "2026-12-05T10:00:00Z"
    renamed.write_bytes(json.dumps(doc).encode())
    assert backups.status()["fields"]["backups"] == []
    with pytest.raises(BackupError, match=r"wrong|changed"):
        backups.restore(newer_name, None)
    with pytest.raises(BackupError, match=r"wrong|changed"):
        backups.restore(newer_name, PASS)


def test_a_scheduled_run_to_a_share_no_longer_listed_is_refused(world):
    backups, roots, mounted, _sources, _calls, _now, _db = world
    backups.set_destination("nas", PASS)
    backups.set_schedule("day", "02:30")
    mounted.clear()  # the share was unmounted
    result = backups.run(scheduled=True)
    assert not result["ok"]
    assert list((roots / "nas").iterdir()) == []
    last = backups.status()["fields"]["last"]
    assert last["ok"] is False and last["scheduled"] is True


def test_a_replaced_share_or_shadowed_backup_root_is_refused(world, tmp_path):
    backups, roots, mounted, sources, _calls, _now, _db = world
    early = tmp_path / "early-shares"
    early.mkdir()
    backups.settings_path.write_text(
        f'[admin]\nbackup_roots = ["{early}", "{roots}"]\n', encoding="utf-8"
    )
    backups.set_destination("nas", PASS)

    # 1. Another mount source mounted at the exact same path is refused.
    sources[str((roots / "nas").resolve())] = "cifs://evil.lan/backups:/"
    res = backups.run()
    assert not res["ok"] and "replaced" in res["summary"]
    assert list((roots / "nas").iterdir()) == []

    # Restore original source, then swap in a distinct folder inode at the same path.
    sources[str((roots / "nas").resolve())] = "cifs://nas.lan/backups:/"
    replacement = tmp_path / "replacement-nas"
    replacement.mkdir()
    shutil.rmtree(roots / "nas")
    replacement.rename(roots / "nas")
    res_inode = backups.run()
    assert not res_inode["ok"] and "replaced" in res_inode["summary"]

    # Re-bind destination cleanly, then mount a same-named share under the earlier backup_roots entry.
    backups.set_destination("nas", PASS)
    (early / "nas").mkdir()
    mounted.add(str((early / "nas").resolve()))
    sources[str((early / "nas").resolve())] = "cifs://nas.lan/backups:/"
    res_shadow = backups.run(scheduled=True)
    assert not res_shadow["ok"] and "replaced" in res_shadow["summary"]
    assert list((early / "nas").iterdir()) == []


def test_schedule_validation_utc_timer_and_tick(world):
    backups, roots, _mounted, _sources, calls, now_box, _db = world
    for every, at in (("hour", "02:30"), ("day", "2:30"), ("day", "25:00"), ("week", "")):
        with pytest.raises(BackupError):
            backups.set_schedule(every, at)
    assert backups.next_run() is None
    backups.set_destination("nas", PASS)
    out = backups.set_schedule("day", "02:30")
    assert "UTC" in out["summary"] and out["fields"]["timezone"] == "UTC"
    assert backups.next_run() == datetime(2026, 12, 5, 2, 30, tzinfo=UTC)
    timer_text = (backups.unit_dir / TIMER_UNIT).read_text(encoding="utf-8")
    service_text = (backups.unit_dir / SERVICE_UNIT).read_text(encoding="utf-8")
    assert "OnCalendar=*-*-* 02:30:00 UTC" in timer_text
    assert "-m dreamference.admin.backups" in service_text and "MemoryMax=512M" in service_text
    assert ["daemon-reload"] in calls and ["enable", "--now", TIMER_UNIT] in calls
    assert backups.tick() is None

    # Advance the clock to the scheduled UTC run and fire tick().
    now_box[0] = datetime(2026, 12, 5, 2, 30, tzinfo=UTC)
    assert backups.due()
    ticked = backups.tick()
    assert ticked is not None and ticked["ok"] is True
    assert len(list((roots / "nas").iterdir())) == 1
    assert backups.status()["fields"]["last"]["scheduled"] is True
    assert not backups.due()
    assert backups.next_run() == datetime(2026, 12, 6, 2, 30, tzinfo=UTC)

    # Non-UTC clock input is normalized to UTC, and weekly timers carry the UTC weekday.
    tz_plus2 = timezone(timedelta(hours=2))
    now_box[0] = datetime(2026, 12, 4, 12, 0, tzinfo=tz_plus2)  # 10:00 UTC
    backups.set_schedule("week", "11:00")
    assert backups.next_run() == datetime(2026, 12, 4, 11, 0, tzinfo=UTC)


def test_schedule_refuses_when_timer_cannot_start(world):
    backups, _roots, _mounted, _sources, _calls, _now, _db = world
    backups.systemctl = lambda _args: 1
    with pytest.raises(BackupError, match="timer"):
        backups.set_schedule("day", "02:30")


def test_no_destination_and_no_key_are_refused(world):
    backups, _roots, _mounted, _sources, _calls, _now, _db = world
    assert not backups.run()["ok"]
    with pytest.raises(BackupError):
        backups.set_destination("this-node", "short")


def test_oversized_file_on_share_is_refused_before_reading(world):
    backups, roots, _mounted, _sources, _calls, _now, _db = world
    backups.set_destination("nas", PASS)
    giant_name = "ragon-backup-20261204T100000Z.bak"
    giant = roots / "nas" / giant_name
    giant.write_bytes(b"")
    os.truncate(giant, MAX_BYTES + 1)  # sparse: 0 disk blocks, st_size > MAX_BYTES
    with pytest.raises(BackupError, match="too large"):
        backups.restore(giant_name, PASS)


def test_non_power_of_two_scrypt_n_is_refused_cleanly(world):
    backups, roots, _mounted, _sources, _calls, _now, _db = world
    backups.set_destination("nas", PASS)
    backups.run()
    (name,) = backups.backups()
    path = roots / "nas" / name
    doc = json.loads(path.read_bytes())
    doc["n"] = 1025
    path.write_bytes(json.dumps(doc).encode())
    with pytest.raises(BackupError, match="not a backup"):
        backups.restore(name, PASS)


def test_runner_main_reaches_backup_actions_and_feeds_lists_without_monkeypatching(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
):
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr(AdminBackups, "run_systemctl", classmethod(lambda _cls, _args: 0))

    def call_main(payload: dict) -> dict:
        sink = io.StringIO()
        assert AdminRunner.main(io.StringIO(json.dumps(payload)), sink) == 0
        return json.loads(sink.getvalue())

    dests = call_main({"action": "backup.destinations", "inputs": {"node": "this-node"}})
    assert dests["ok"] is True and dests["fields"]["items"] == ["this-node"]

    bad_dest = call_main(
        {"action": "backup.destination", "inputs": {"destination": "unlisted", "passphrase": PASS}}
    )
    assert bad_dest["ok"] is False and bad_dest["refused"] == "inputs"

    set_dest = call_main(
        {"action": "backup.destination", "inputs": {"destination": "this-node", "passphrase": PASS}}
    )
    assert set_dest["ok"] is True and PASS not in json.dumps(set_dest)

    # A string `nodes` is refused by the catalogue; a list or omitted `nodes` succeeds.
    bad_now = call_main({"action": "backup.now", "inputs": {"nodes": "this-node"}})
    assert bad_now["ok"] is False and bad_now["refused"] == "inputs"

    ran = call_main({"action": "backup.now", "inputs": {"nodes": ["this-node"]}})
    assert ran["ok"] is True
    file_name = ran["fields"]["file"]

    status = call_main({"action": "backup.status", "inputs": {}})
    assert status["ok"] is True and status["fields"]["last"]["ok"] is True
    assert status["fields"]["backups"][0]["file"] == file_name

    # Unlisted backup name is refused by the runner's pick:backup.list check.
    bad_restore = call_main({"action": "backup.restore", "inputs": {"backup": "nope.bak"}})
    assert bad_restore["ok"] is False and bad_restore["refused"] == "inputs"

    restored = call_main({"action": "backup.restore", "inputs": {"backup": file_name}})
    assert restored["ok"] is True and restored["fields"]["createdAt"]


def test_backup_now_and_destinations_honour_node_and_fleet_nodes(world):
    backups, _roots, _mounted, _sources, _calls, _now, _db = world
    (backups.home / ".config" / "dreamference" / "node-id").write_text("node-a\n", encoding="utf-8")
    hop_calls: list[tuple[str, str, dict]] = []

    class FakeTransport:
        def lock(self, _node: str, _action: str):
            return contextlib.nullcontext()

        def run(self, node: str, action: str, inputs):
            hop_calls.append((node, action, dict(inputs)))
            if action == "backup.destinations":
                return {"ok": True, "summary": action, "fields": {"items": ["this-node", "usb"]}}
            return {"ok": True, "summary": "Backed up to usb: f.bak."}

    backups._fleet_nodes = lambda: ["node-a", "node-b"]
    backups.transport = FakeTransport()
    backups.set_destination("nas", PASS)

    remote_dests = backups.destinations_for("node-b")
    assert remote_dests["fields"] == {"node": "node-b", "items": ["this-node", "usb"]}
    with pytest.raises(BackupError, match="does not know"):
        backups.destinations_for("node-unknown")

    # Default `nodes=None` backs up every node in the fleet, one line per node.
    every = backups.run_nodes(None)
    assert every["ok"] is True
    assert [r["node"] for r in every["fields"]["results"]] == ["node-a", "node-b"]
    assert ("node-b", "backup.now", {"nodes": ["node-b"]}) in hop_calls

    # Explicit subset backs up only the selected node.
    hop_calls.clear()
    only_b = backups.run_nodes(["node-b"])
    assert only_b["ok"] is True
    assert [r["node"] for r in only_b["fields"]["results"]] == ["node-b"]
    assert hop_calls == [("node-b", "backup.now", {"nodes": ["node-b"]})]


def test_the_destination_is_never_in_an_admin_api_key():
    section = catalogue.load_catalogue()["actions"]["backup.destination"]
    assert section["noKey"] is True and section["risk"] == "danger"


def test_key_material_never_leaves_state_in_the_environment(world):
    backups, _roots, _mounted, _sources, _calls, _now, _db = world
    backups.set_destination("nas", PASS)
    assert PASS not in "".join(os.environ.values())
