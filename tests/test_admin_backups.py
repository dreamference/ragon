"""T41: backups of a node (row A40): destinations, the encrypted file, the key, restore, schedule."""

import json
import os
import sqlite3
from datetime import UTC, datetime
from pathlib import Path

import pytest

from dreamference.admin import catalogue
from dreamference.admin.backup_error import BackupError
from dreamference.admin.backups import AdminBackups
from dreamference.admin.runner import AdminRunner

PASS = "correct horse battery"
NOW = datetime(2026, 12, 4, 10, 0, tzinfo=UTC)


@pytest.fixture
def world(tmp_path: Path):
    home = tmp_path / "home"
    roots = tmp_path / "shares"
    (roots / "nas").mkdir(parents=True)
    (home / ".config" / "dreamference").mkdir(parents=True)
    (home / ".config" / "dreamference" / "config.toml").write_text(
        f'[admin]\nbackup_roots = ["{roots}"]\nsecret_setting = "hunter2-setting"\n'
    )
    db = home / ".local" / "share" / "dreamference" / "accounts" / "accounts.db"
    db.parent.mkdir(parents=True)
    conn = sqlite3.connect(db)
    conn.execute("create table users (name text, hash text)")
    conn.execute("insert into users values ('alice-the-admin', 'pbkdf2$hash-xyz')")
    conn.commit()
    conn.close()
    mounted = {str(roots / "nas")}
    backups = AdminBackups(home, is_mount=lambda p: str(p) in mounted, clock=lambda: NOW)
    return backups, roots, mounted, db


def test_destinations_are_the_own_folder_and_mounted_shares(world):
    backups, roots, _mounted, _db = world
    (roots / "plain").mkdir()
    assert backups.destinations() == ["this-node", "nas"]


@pytest.mark.parametrize("typed", ["/tmp", "../x", "relative", "", "nas/..", str(Path("/")), "NAS"])
def test_a_destination_not_in_the_list_is_refused(world, typed):
    backups, _roots, _mounted, _db = world
    with pytest.raises(BackupError):
        backups.set_destination(typed, PASS)
    assert backups.held_key() is None


def test_a_dotdot_form_of_a_listed_share_is_refused(world):
    backups, _roots, _mounted, _db = world
    with pytest.raises(BackupError):
        backups.set_destination("nas/../nas", PASS)


def test_a_symlink_out_of_the_root_is_not_offered(world, tmp_path):
    backups, roots, mounted, _db = world
    outside = tmp_path / "outside"
    outside.mkdir()
    (roots / "link").symlink_to(outside)
    mounted.add(str(roots / "link"))
    assert "link" not in backups.destinations()
    with pytest.raises(BackupError):
        backups.set_destination("link", PASS)


def test_the_file_on_the_share_is_encrypted(world):
    backups, roots, _mounted, _db = world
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
    assert json.loads(blob)["format"] == "ragon-backup"


def test_the_key_file_is_private_and_holds_no_passphrase(world):
    backups, _roots, _mounted, _db = world
    out = backups.set_destination("nas", PASS)
    key = backups._key_path
    assert oct(key.stat().st_mode & 0o777) == "0o600"
    assert PASS not in key.read_text() and out["fields"]["fingerprint"] in key.read_text()
    assert PASS not in json.dumps(out) and PASS not in backups._state_path.read_text()


def test_restore_round_trip_with_the_held_key(world):
    backups, _roots, _mounted, db = world
    backups.set_destination("nas", PASS)
    backups.run()
    db.unlink()
    (name,) = backups.backups()
    result = backups.restore(name, None)
    assert result["fields"]["restored"] == ["accounts", "settings"]
    assert sqlite3.connect(db).execute("select name from users").fetchone() == ("alice-the-admin",)


def test_restore_on_a_new_node_needs_the_passphrase_and_a_wrong_one_is_refused(world, tmp_path):
    backups, roots, mounted, _db = world
    backups.set_destination("nas", PASS)
    backups.run()
    (name,) = backups.backups()
    fresh_home = tmp_path / "fresh"
    (fresh_home / ".config" / "dreamference").mkdir(parents=True)
    (fresh_home / ".config" / "dreamference" / "config.toml").write_text(
        f'[admin]\nbackup_roots = ["{roots}"]\n'
    )
    fresh = AdminBackups(fresh_home, is_mount=lambda p: str(p) in mounted, clock=lambda: NOW)
    fresh._save_state({"destination": "nas"})
    with pytest.raises(BackupError, match="passphrase is needed"):
        fresh.restore(name, None)
    with pytest.raises(BackupError, match="wrong"):
        fresh.restore(name, "not the passphrase")
    assert not fresh.accounts_path.exists()
    fresh.restore(name, PASS)
    assert fresh.accounts_path.exists()
    # a wrong passphrase is refused even on a node that holds the key
    with pytest.raises(BackupError, match="wrong"):
        backups.restore(name, "not the passphrase")


def test_a_changed_file_is_refused_and_a_path_is_not_a_backup_name(world):
    backups, roots, _mounted, _db = world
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


def test_a_scheduled_run_to_a_share_no_longer_listed_is_refused(world):
    backups, roots, mounted, _db = world
    backups.set_destination("nas", PASS)
    backups.set_schedule("day", "02:30")
    mounted.clear()  # the share was unmounted
    result = backups.run(scheduled=True)
    assert not result["ok"]
    assert list((roots / "nas").iterdir()) == []
    last = backups.status()["fields"]["last"]
    assert last["ok"] is False and last["scheduled"] is True


def test_schedule_validation_and_next_run(world):
    backups, _roots, _mounted, _db = world
    for every, at in (("hour", "02:30"), ("day", "2:30"), ("day", "25:00"), ("week", "")):
        with pytest.raises(BackupError):
            backups.set_schedule(every, at)
    assert backups.next_run() is None
    backups.set_destination("nas", PASS)
    backups.set_schedule("day", "02:30")
    assert backups.next_run() == datetime(2026, 12, 5, 2, 30, tzinfo=UTC)
    backups.set_schedule("week", "11:00")
    assert backups.next_run() == datetime(2026, 12, 4, 11, 0, tzinfo=UTC)
    assert not backups.due()


def test_no_destination_and_no_key_are_refused(world):
    backups, _roots, _mounted, _db = world
    assert not backups.run()["ok"]
    with pytest.raises(BackupError):
        backups.set_destination("this-node", "short")


def test_the_handlers_run_through_the_runner_and_hide_the_passphrase(world, monkeypatch):
    backups, _roots, _mounted, _db = world
    monkeypatch.setattr(AdminRunner, "HANDLERS", dict(backups.handlers()))
    lists = backups.lists()
    reply = AdminRunner.run(
        {"action": "backup.destination", "inputs": {"destination": "nas", "passphrase": PASS}},
        platform="linux",
        airgapped=False,
        lists=lists,
    )
    assert reply["ok"], reply
    assert PASS not in json.dumps(reply)
    typed = AdminRunner.run(
        {"action": "backup.destination", "inputs": {"destination": "/etc", "passphrase": PASS}},
        platform="linux",
        airgapped=False,
        lists=lists,
    )
    assert not typed["ok"]
    assert AdminRunner.run(
        {"action": "backup.now", "inputs": {}}, platform="linux", airgapped=False, lists=lists
    )["ok"]
    status = AdminRunner.run(
        {"action": "backup.status", "inputs": {}}, platform="linux", airgapped=False, lists=lists
    )
    assert status["fields"]["last"]["ok"] is True


def test_the_destination_is_never_in_an_admin_api_key():
    section = catalogue.load_catalogue()["actions"]["backup.destination"]
    assert section["noKey"] is True and section["risk"] == "danger"


def test_key_material_never_leaves_state_in_the_environment(world):
    backups, _roots, _mounted, _db = world
    backups.set_destination("nas", PASS)
    assert PASS not in "".join(os.environ.values())
