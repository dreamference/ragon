"""T41: backups of a node (row A40): destinations, mount identity, encrypted file, key, schedule, restore."""

import contextlib
import io
import json
import os
import shutil
import sqlite3
from collections.abc import Callable, Sequence
from datetime import UTC, datetime, timedelta, timezone
from pathlib import Path
from types import SimpleNamespace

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
        f'[admin]\nbackup_roots = [{json.dumps(str(roots))}]\nsecret_setting = "hunter2-setting"\n',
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

    def record_systemctl(_cls: type[AdminBackups], args: Sequence[str]) -> int:
        systemctl_calls.append(list(args))
        return 0

    monkeypatch.setattr(AdminBackups, "run_systemctl", classmethod(record_systemctl))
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
    if os.name != "nt":
        assert oct(file.stat().st_mode & 0o777) == "0o600"
    doc = json.loads(blob)
    assert doc["format"] == "ragon-backup"
    assert doc["file"] == file.name and doc["createdAt"] == "2026-12-04T10:00:00Z"


def test_the_key_file_is_private_and_holds_no_passphrase(world):
    backups, _roots, _mounted, _sources, _calls, _now, _db = world
    out = backups.set_destination("nas", PASS)
    key = backups._key_path
    if os.name != "nt":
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
        if os.name != "nt":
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
        f"[admin]\nbackup_roots = [{json.dumps(str(roots))}]\n", encoding="utf-8"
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
        f"[admin]\nbackup_roots = [{json.dumps(str(early))}, {json.dumps(str(roots))}]\n",
        encoding="utf-8",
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


def _make_shared_node(
    tmp_path: Path, shares: Path, mounted: set[str], sources: dict[str, str], label: str, user: str
) -> AdminBackups:
    home = tmp_path / label
    (home / ".config" / "dreamference").mkdir(parents=True)
    (home / ".config" / "dreamference" / "node-id").write_text(f"{label}\n", encoding="utf-8")
    (home / ".config" / "dreamference" / "config.toml").write_text(
        f'[admin]\nbackup_roots = [{json.dumps(str(shares))}]\nnode_marker = "{label}-setting"\n',
        encoding="utf-8",
    )
    db = home / ".local" / "share" / "dreamference" / "accounts" / "accounts.db"
    db.parent.mkdir(parents=True)
    with contextlib.closing(sqlite3.connect(db)) as conn:
        conn.execute("create table users (name text, hash text)")
        conn.execute("insert into users values (?, ?)", (user, f"hash-{label}"))
        conn.commit()
    return AdminBackups(
        home,
        is_mount=lambda p: str(p.resolve()) in mounted,
        mount_source=lambda p: sources.get(str(p.resolve())),
        clock=lambda: NOW,
    )


def test_shared_destination_same_second_and_colliding_publication_keep_every_backup_restorable(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
):
    import errno

    shares = tmp_path / "shared-root"
    share = shares / "nas-shared"
    share.mkdir(parents=True)
    mounted = {str(share.resolve())}
    sources = {str(share.resolve()): "nfs://storage.example/nas-shared:/"}
    pass_a, pass_b = "alpha horse battery", "bravo horse battery"
    node_a = _make_shared_node(tmp_path, shares, mounted, sources, "node-alpha", "admin-alpha")
    node_b = _make_shared_node(tmp_path, shares, mounted, sources, "node-bravo", "admin-bravo")
    node_a.set_destination("nas-shared", pass_a)
    node_b.set_destination("nas-shared", pass_b)

    # Force a deterministic suffix collision on node_b's first publish attempt in the same UTC second.
    suffix_seq = iter(["deadbeef0001", "deadbeef0001", "deadbeef0002", "deadbeef0003"])
    monkeypatch.setattr(AdminBackups, "_new_file_suffix", staticmethod(lambda: next(suffix_seq)))

    first = node_a.run()
    first_file = first["fields"]["file"]
    first_bytes = (share / first_file).read_bytes()
    second = node_b.run()
    second_file = second["fields"]["file"]
    assert first["ok"] is True and second["ok"] is True and first_file != second_file
    assert (share / first_file).read_bytes() == first_bytes

    # Same-node retry within the same UTC second under a mount without hardlink support (O_EXCL fallback).
    real_link = os.link
    monkeypatch.setattr(
        os, "link", lambda _s, _d: (_ for _ in ()).throw(OSError(errno.EOPNOTSUPP, "no link"))
    )
    third = node_a.run()
    monkeypatch.setattr(os, "link", real_link)
    assert third["ok"] is True

    # Legacy unsuffixed backup files also remain listed and restorable alongside suffixed files.
    legacy_name = AdminBackups.file_name_for(NOW - timedelta(minutes=1))
    legacy_blob = node_a.seal(
        {"settings": b'legacy = "ok"\n'}, created_at=NOW - timedelta(minutes=1)
    )
    (share / legacy_name).write_bytes(legacy_blob)
    assert sorted([first_file, second_file, third["fields"]["file"], legacy_name]) == sorted(
        p.name for p in share.iterdir()
    )

    verifier = _make_shared_node(tmp_path, shares, mounted, sources, "node-verify", "nobody")
    verifier.set_destination("nas-shared", "verifier third passphrase")
    assert verifier.restore(first_file, pass_a)["fields"]["file"] == first_file
    assert "node-alpha-setting" in verifier.settings_path.read_text(encoding="utf-8")
    with contextlib.closing(sqlite3.connect(verifier.accounts_path)) as conn:
        assert conn.execute("select name from users").fetchall() == [("admin-alpha",)]
    assert verifier.restore(second_file, pass_b)["fields"]["file"] == second_file
    assert "node-bravo-setting" in verifier.settings_path.read_text(encoding="utf-8")
    with contextlib.closing(sqlite3.connect(verifier.accounts_path)) as conn:
        assert conn.execute("select name from users").fetchall() == [("admin-bravo",)]
    assert verifier.restore(legacy_name, pass_a)["fields"]["file"] == legacy_name
    assert 'legacy = "ok"' in verifier.settings_path.read_text(encoding="utf-8")


@pytest.fixture
def timer_manager(world):
    backups = world[0]

    class StatefulTimerManager:
        def __init__(self) -> None:
            self.calls: list[list[str]] = []
            self.loaded_timer: str | None = None
            self.loaded_service: str | None = None
            self.enabled = False
            self.active = False
            self.fail_next_enable = False

        def __call__(self, args: Sequence[str]) -> int:
            cmd = list(args)
            self.calls.append(cmd)
            if cmd == ["daemon-reload"]:
                t_path = backups.unit_dir / TIMER_UNIT
                s_path = backups.unit_dir / SERVICE_UNIT
                self.loaded_timer = t_path.read_text(encoding="utf-8") if t_path.is_file() else None
                self.loaded_service = (
                    s_path.read_text(encoding="utf-8") if s_path.is_file() else None
                )
                if self.loaded_timer is None:
                    self.active = False
                return 0
            if cmd == ["enable", "--now", TIMER_UNIT]:
                if self.fail_next_enable:
                    self.fail_next_enable = False
                    return 1
                self.enabled = True
                self.active = self.loaded_timer is not None
                return 0
            if cmd == ["disable", "--now", TIMER_UNIT]:
                self.enabled = False
                self.active = False
                return 0
            raise AssertionError(f"unexpected systemctl args: {cmd}")

    return StatefulTimerManager()


def test_tick_and_schedule_change_preserve_result_and_loaded_calendar(
    world, timer_manager, monkeypatch
):
    from concurrent.futures import ThreadPoolExecutor
    from threading import Event

    backups, _, _, _, _, now, _ = world
    backups.systemctl = timer_manager
    backups.set_destination("this-node", PASS)
    backups.set_schedule("day", "02:30")
    now[0] += timedelta(days=1)
    setter = AdminBackups(backups.home, systemctl=timer_manager, clock=backups.clock)
    saving, started, release = Event(), Event(), Event()
    save = backups._save_state

    def pause_before_write(state):
        saving.set()
        assert release.wait(5)
        save(state)

    def change():
        started.set()
        return setter.set_schedule("week", "04:00")

    monkeypatch.setattr(backups, "_save_state", pause_before_write)
    with ThreadPoolExecutor(2) as pool:
        tick = pool.submit(backups.tick)
        assert saving.wait(5)
        setting = pool.submit(change)
        try:
            assert started.wait(5)
            with pytest.raises(TimeoutError):
                setting.result(timeout=0.1)
        finally:
            release.set()
        result = tick.result(timeout=5)
        schedule = setting.result(timeout=5)

    fields = setter.status()["fields"]
    assert fields["last"]["scheduled"] and fields["last"]["file"] == result["fields"]["file"]
    assert fields["schedule"] == {"every": "week", "at": "04:00"}
    assert fields["next"] == schedule["fields"]["next"]
    assert timer_manager.active and timer_manager.enabled
    assert timer_manager.loaded_timer == (backups.unit_dir / TIMER_UNIT).read_text(encoding="utf-8")
    assert "04:00:00 UTC" in timer_manager.loaded_timer


def test_schedule_transactional_rollback_reloads_manager_and_disarms_on_state_save_failure(
    world, monkeypatch, timer_manager
):
    backups = world[0]
    mgr = timer_manager
    backups.systemctl = mgr

    # 1a. Initially unscheduled: reload succeeds, enable --now fails -> unit files removed and reloaded.
    mgr.fail_next_enable = True
    with pytest.raises(BackupError, match="timer"):
        backups.set_schedule("week", "04:00")
    assert not (backups.unit_dir / TIMER_UNIT).exists()
    assert not (backups.unit_dir / SERVICE_UNIT).exists()
    assert mgr.loaded_timer is None and mgr.enabled is False and mgr.active is False
    assert backups.status()["fields"]["schedule"] is None

    # 1b. Initially unscheduled: enable --now succeeds, saving state.json fails -> disarmed & unloaded.
    real_save_state = backups._save_state

    def fail_save(_state):
        raise OSError("state disk full")

    monkeypatch.setattr(backups, "_save_state", fail_save)
    with pytest.raises(OSError, match="state disk full"):
        backups.set_schedule("week", "04:00")
    monkeypatch.setattr(backups, "_save_state", real_save_state)
    assert not (backups.unit_dir / TIMER_UNIT).exists()
    assert not (backups.unit_dir / SERVICE_UNIT).exists()
    assert mgr.loaded_timer is None and mgr.enabled is False and mgr.active is False
    assert backups.status()["fields"]["schedule"] is None

    # Arm an initial schedule: daily at 02:30 UTC.
    armed = backups.set_schedule("day", "02:30")
    prior_next = armed["fields"]["next"]
    assert mgr.loaded_timer is not None and "OnCalendar=*-*-* 02:30:00 UTC" in mgr.loaded_timer
    assert mgr.enabled is True and mgr.active is True

    # 2a. Previously scheduled: reload loads weekly 04:00, then enable --now fails -> reloads daily 02:30.
    mgr.fail_next_enable = True
    with pytest.raises(BackupError, match="timer"):
        backups.set_schedule("week", "04:00")
    assert mgr.loaded_timer is not None and "OnCalendar=*-*-* 02:30:00 UTC" in mgr.loaded_timer
    assert "04:00" not in mgr.loaded_timer
    assert mgr.enabled is True and mgr.active is True
    assert "OnCalendar=*-*-* 02:30:00 UTC" in (backups.unit_dir / TIMER_UNIT).read_text("utf-8")
    assert backups.status()["fields"]["schedule"] == {"every": "day", "at": "02:30"}
    assert backups.status()["fields"]["next"] == prior_next

    # 2b. Previously scheduled: weekly 04:00 arms, then saving state.json fails -> restores daily 02:30.
    monkeypatch.setattr(backups, "_save_state", fail_save)
    with pytest.raises(OSError, match="state disk full"):
        backups.set_schedule("week", "04:00")
    monkeypatch.setattr(backups, "_save_state", real_save_state)
    assert mgr.loaded_timer is not None and "OnCalendar=*-*-* 02:30:00 UTC" in mgr.loaded_timer
    assert "04:00" not in mgr.loaded_timer
    assert mgr.enabled is True and mgr.active is True
    assert "OnCalendar=*-*-* 02:30:00 UTC" in (backups.unit_dir / TIMER_UNIT).read_text("utf-8")
    assert backups.status()["fields"]["schedule"] == {"every": "day", "at": "02:30"}
    assert backups.status()["fields"]["next"] == prior_next


def test_schedule_refuses_when_timer_cannot_start_and_keeps_prior_schedule(world, monkeypatch):
    backups, _roots, _mounted, _sources, _calls, _now, _db = world
    # Initial failure leaves state without an unarmed schedule.
    backups.systemctl = lambda _args: 1
    with pytest.raises(BackupError, match="timer"):
        backups.set_schedule("day", "02:30")
    assert backups.next_run() is None
    assert backups.status()["fields"]["schedule"] is None
    assert backups.status()["fields"]["next"] == ""
    assert not (backups.unit_dir / TIMER_UNIT).exists()

    # Once a schedule is armed, a failed update preserves the prior effective schedule and unit.
    backups.systemctl = lambda _args: 0
    armed = backups.set_schedule("day", "02:30")
    prior_next = armed["fields"]["next"]
    prior_timer = (backups.unit_dir / TIMER_UNIT).read_text(encoding="utf-8")

    backups.systemctl = lambda _args: 1
    with pytest.raises(BackupError, match="timer"):
        backups.set_schedule("week", "04:00")
    status_fields = backups.status()["fields"]
    assert status_fields["schedule"] == {"every": "day", "at": "02:30"}
    assert status_fields["next"] == prior_next
    assert (backups.unit_dir / TIMER_UNIT).read_text(encoding="utf-8") == prior_timer

    # Direct non-Linux run_systemctl refuses with the platform reason and keeps prior/empty state.
    monkeypatch.undo()
    monkeypatch.setattr("dreamference.admin.backups.sys.platform", "darwin")
    mac_existing = AdminBackups(backups.home)
    with pytest.raises(BackupError, match="macOS; this action needs Linux"):
        mac_existing.set_schedule("week", "05:00")
    assert mac_existing.status()["fields"]["schedule"] == {"every": "day", "at": "02:30"}

    mac_fresh = AdminBackups(backups.home.parent / "mac-fresh")
    with pytest.raises(BackupError, match="macOS; this action needs Linux"):
        mac_fresh.set_schedule("week", "05:00")
    assert mac_fresh.status()["fields"]["schedule"] is None


def test_scheduled_backup_resumes_after_clock_is_set_back(world):
    backups, _, _, _, _, now_box, _ = world
    backups.set_destination("nas", PASS)
    now_box[0] = datetime(2027, 2, 1, 2, tzinfo=UTC)
    backups.set_schedule("day", "03:00")
    now_box[0] += timedelta(hours=1)
    first = backups.tick()
    assert first is not None and first["ok"], first

    now_box[0] = datetime(2027, 1, 2, 2, tzinfo=UTC)
    assert backups.tick() is None, "the corrected clock is still before the daily slot"
    now_box[0] += timedelta(hours=1, minutes=1)
    result = backups.tick()

    assert result is not None, f"Tick skipped the corrected daily slot; next: {backups.next_run()}"
    assert result["ok"], result
    assert result["fields"]["file"] != first["fields"]["file"]


def test_a_tick_at_the_slot_runs_although_it_is_the_first_after_the_clock_was_set_back(world):
    backups, _, _, _, _, now_box, _ = world
    backups.set_destination("nas", PASS)
    now_box[0] = datetime(2027, 2, 1, 2, tzinfo=UTC)
    backups.set_schedule("week", "03:00")
    weekday = now_box[0].weekday()

    # Three weeks earlier, the same weekday, one second after the slot the timer fires at.
    now_box[0] = datetime(2027, 1, 11, 3, 0, 1, tzinfo=UTC)
    assert now_box[0].weekday() == weekday
    result = backups.tick()

    assert result is not None and result["ok"], result
    assert backups.next_run() == datetime(2027, 1, 18, 3, tzinfo=UTC)


def test_weekly_schedule_anchor_survives_intervening_manual_backup(world):
    backups, _roots, _mounted, _sources, _calls, now_box, _db = world
    backups.set_destination("nas", PASS)
    # Monday 2026-12-07 10:00 UTC -> weekly timer set for Monday 11:00 UTC.
    now_box[0] = datetime(2026, 12, 7, 10, 0, tzinfo=UTC)
    backups.set_schedule("week", "11:00")
    assert backups.next_run() == datetime(2026, 12, 7, 11, 0, tzinfo=UTC)

    # Monday 11:00 UTC scheduled run fires.
    now_box[0] = datetime(2026, 12, 7, 11, 0, tzinfo=UTC)
    assert backups.due() is True
    first_tick = backups.tick()
    assert first_tick is not None and first_tick["ok"] is True
    assert backups.next_run() == datetime(2026, 12, 14, 11, 0, tzinfo=UTC)

    # Tuesday 12:00 UTC manual backup runs; next weekly run stays Monday the 14th at 11:00 UTC.
    now_box[0] = datetime(2026, 12, 8, 12, 0, tzinfo=UTC)
    manual = backups.run()
    assert manual["ok"] is True
    fields = backups.status()["fields"]
    assert fields["last"]["scheduled"] is False
    assert fields["next"] == "2026-12-14T11:00:00+00:00"
    assert backups.next_run() == datetime(2026, 12, 14, 11, 0, tzinfo=UTC)

    # At Monday the 14th 11:00 UTC, due() is True and tick() runs on schedule.
    now_box[0] = datetime(2026, 12, 14, 11, 0, tzinfo=UTC)
    assert backups.due() is True
    second_tick = backups.tick()
    assert second_tick is not None and second_tick["ok"] is True
    assert backups.next_run() == datetime(2026, 12, 21, 11, 0, tzinfo=UTC)


def test_picker_keeps_prior_passphrase_and_large_backups_and_authenticates_before_restore(
    world, monkeypatch
):
    backups, roots, _mounted, _sources, _calls, now_box, db = world
    backups.set_destination("nas", PASS)
    assert backups.run()["ok"] is True
    now_box[0] = NOW + timedelta(minutes=5)
    assert backups.run()["ok"] is True
    initial_entries = backups.status()["fields"]["backups"]
    assert len(initial_entries) == 2
    assert all(entry["verified"] is True for entry in initial_entries)
    older_file = initial_entries[1]["file"]

    # Mutate live DB after the backups, then rotate the destination's passphrase.
    with contextlib.closing(sqlite3.connect(db)) as conn:
        conn.execute("insert into users values ('later-admin', 'pbkdf2$later')")
        conn.commit()
    new_pass = "rotated horse passphrase"
    backups.set_destination("nas", new_pass)

    # Both prior backups stay selectable in status as unverified entries needing their passphrase.
    rotated_entries = backups.status()["fields"]["backups"]
    assert [entry["file"] for entry in rotated_entries] == [
        initial_entries[0]["file"],
        initial_entries[1]["file"],
    ]
    assert all(
        entry["verified"] is False and entry["needsPassphrase"] is True for entry in rotated_entries
    )

    # Restore refuses missing or wrong passphrase before modifying accounts.db.
    with pytest.raises(BackupError, match="passphrase is needed"):
        backups.restore(older_file, None)
    with pytest.raises(BackupError, match="wrong"):
        backups.restore(older_file, new_pass)
    with contextlib.closing(sqlite3.connect(db)) as conn:
        assert len(conn.execute("select * from users").fetchall()) == 2

    # Restoring with the backup's original passphrase authenticates and applies it.
    restored = backups.restore(older_file, PASS)
    assert restored["fields"]["file"] == older_file
    with contextlib.closing(sqlite3.connect(db)) as conn:
        assert conn.execute("select name from users").fetchall() == [("alice-the-admin",)]

    # A backup larger than MAX_LIST_VERIFY_BYTES (and > 16 KiB header scan) but <= MAX_BYTES
    # stays selectable as unverified (needsPassphrase=False under held key) and authenticates on restore.
    backups.settings_path.write_text(
        f'[admin]\nbackup_roots = [{json.dumps(str(roots))}]\npadding = "{"x" * 24000}"\n',
        encoding="utf-8",
    )
    now_box[0] = NOW + timedelta(minutes=10)
    large_run = backups.run()
    assert large_run["ok"] is True
    large_file = large_run["fields"]["file"]
    monkeypatch.setattr("dreamference.admin.backups.MAX_LIST_VERIFY_BYTES", 4096)

    listed_large = {e["file"]: e for e in backups.status()["fields"]["backups"]}[large_file]
    assert listed_large["verified"] is False and listed_large["needsPassphrase"] is False

    # Tampering with the unverified large backup is caught before any applier runs on restore.
    large_path = roots / "nas" / large_file
    raw_large = large_path.read_bytes()
    doc = json.loads(raw_large)
    doc["data"] = doc["data"][:-8] + ("AAAAAAAA" if doc["data"][-8:] != "AAAAAAAA" else "BBBBBBBB")
    large_path.write_bytes(json.dumps(doc).encode("ascii"))
    applied: list[str] = []
    with pytest.raises(BackupError, match=r"wrong|changed"):
        backups.restore(
            large_file,
            None,
            appliers={
                "accounts": lambda _b: applied.append("accounts"),
                "settings": lambda _b: applied.append("settings"),
            },
        )
    assert applied == []

    # Restore of the genuine large backup authenticates with the held key and succeeds.
    large_path.write_bytes(raw_large)
    assert backups.restore(large_file, None)["fields"]["file"] == large_file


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
    monkeypatch.setenv("USERPROFILE", str(tmp_path))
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


def _build_paired_backup_fleet(
    tmp_path: Path, primary_id: str, member_id: str
) -> tuple[Path, Path, Path, Path]:
    from cryptography.hazmat.primitives import serialization

    from dreamference.accounts.accounts_jwt import KEY_FILE, AccountsJwt
    from dreamference.node.node_admin_hop import PRIMARY_KEY_FILE

    primary_home = tmp_path / "primary"
    member_home = tmp_path / "member"
    primary_share = tmp_path / "primary-shares" / "nas-primary"
    member_share = tmp_path / "member-shares" / "usb-member"
    primary_share.mkdir(parents=True)
    member_share.mkdir(parents=True)

    (primary_home / ".config" / "dreamference" / "nodes").mkdir(parents=True)
    (primary_home / ".config" / "dreamference" / "node-id").write_text(
        f"{primary_id}\n", encoding="utf-8"
    )
    (primary_home / ".config" / "dreamference" / "config.toml").write_text(
        f"[admin]\nbackup_roots = [{json.dumps(str(primary_share.parent))}]\n", encoding="utf-8"
    )
    from dreamference.accounts.accounts_store import AccountsStore

    store = AccountsStore(AdminBackups(primary_home).accounts_path, audit_sink=lambda _: None)
    with contextlib.closing(store.db) as db, db:
        db.executemany(
            "INSERT INTO users (user_id, username, username_lower, password_hash, role, created) "
            "VALUES (?, ?, ?, '', 'admin', 0)",
            [("admin-u1", "alice", "alice"), ("admin-u2", "bob", "bob")],
        )
    signer = AccountsJwt(
        primary_home / ".local" / "share" / "dreamference" / "accounts" / KEY_FILE,
        issuer="",
    )
    from dreamference.node.node_admin_runtime import NodeAdminRuntime

    public_pem = signer.public.public_bytes(
        serialization.Encoding.PEM, serialization.PublicFormat.SubjectPublicKeyInfo
    )
    (primary_home / ".config" / "dreamference" / "nodes" / f"{member_id}.json").write_text(
        json.dumps(
            {
                "node": member_id,
                "name": "spark-member",
                "user": "owner",
                "ssh_port": 22,
                "old_way": False,
            }
        ),
        encoding="utf-8",
    )

    (member_home / ".config" / "dreamference").mkdir(parents=True)
    (member_home / ".config" / "dreamference" / "node-id").write_text(
        f"{member_id}\n", encoding="utf-8"
    )
    (member_home / ".config" / "dreamference" / PRIMARY_KEY_FILE).write_bytes(
        NodeAdminRuntime.pin_bytes(primary_id, public_pem)
    )
    (member_home / ".config" / "dreamference" / "config.toml").write_text(
        f"[admin]\nbackup_roots = [{json.dumps(str(member_share.parent))}]\n", encoding="utf-8"
    )
    return primary_home, member_home, primary_share, member_share


@contextlib.contextmanager
def _as_home(target_home: Path):
    prev_home = os.environ.get("HOME")
    prev_profile = os.environ.get("USERPROFILE")
    os.environ["HOME"] = str(target_home)
    os.environ["USERPROFILE"] = str(target_home)
    try:
        yield
    finally:
        for key, prev in (("HOME", prev_home), ("USERPROFILE", prev_profile)):
            if prev is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = prev


def _call_runner_at(home_dir: Path, payload: dict) -> dict:
    with _as_home(home_dir):
        sink = io.StringIO()
        assert AdminRunner.main(io.StringIO(json.dumps(payload)), sink) == 0
        return json.loads(sink.getvalue())


def _decode_jwt_claims(token: str) -> dict:
    import base64

    body = token.split(".")[1]
    return json.loads(base64.urlsafe_b64decode(body + "=" * (-len(body) % 4)))


def _install_member_hop_harness(
    monkeypatch: pytest.MonkeyPatch, member_home: Path, member_id: str
) -> tuple[list[tuple[str, dict]], list[bool], list[str], Callable[[str], None]]:
    import subprocess as sp

    from dreamference.admin.jobs import AdminJobs
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
    from dreamference.node.node_admin_hop import NodeAdminHop
    from dreamference.node.node_browser import NodeBrowser
    from dreamference.node.node_pairing import NodePairing

    NodePairing.forget_resolved()
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda _cls: [
                {"node": member_id, "name": "spark-member", "address": "spark-member.local"}
            ]
        ),
    )
    sent_hops: list[tuple[str, dict]] = []
    active_units: set[str] = set()
    hold_box = [False]
    pending_jobs: list[str] = []

    def run_job_unit(job_id: str) -> None:
        unit = AdminJobs.unit_name(job_id)
        try:
            with _as_home(member_home), pytest.raises(SystemExit) as exited:
                DreamferenceCLIController.run_cli(["admin-exec", "--job", job_id])
            assert exited.value.code in (0, 1)
        finally:
            active_units.discard(unit)

    def fake_systemctl(_cls, arguments):
        argv = list(arguments)
        verb, unit = argv[0], argv[-1]
        if verb == "start" and unit.startswith("ragon-admin-job@"):
            active_units.add(unit)
            jid = unit.removeprefix("ragon-admin-job@").removesuffix(".service")
            pending_jobs.append(jid) if hold_box[0] else run_job_unit(jid)
            return sp.CompletedProcess(argv, 0, "", "")
        if verb == "stop":
            active_units.discard(unit)
            return sp.CompletedProcess(argv, 0, "", "")
        if verb == "is-active":
            return sp.CompletedProcess(
                argv, 0, f"{'active' if unit in active_units else 'inactive'}\n", ""
            )
        return sp.CompletedProcess(argv, 0, "", "")

    def fake_run(command, **kwargs):
        argv = [str(part) for part in command]
        if argv and argv[0] == "ssh":
            remote_cmd = argv[-1]
            parts = remote_cmd.split()
            sent_hops.append((remote_cmd, json.loads(kwargs["input"])))
            out = io.StringIO()
            with _as_home(member_home), contextlib.redirect_stdout(out):
                code = NodeAdminHop.serve(parts[0], parts[1:], io.StringIO(kwargs["input"]))
            return sp.CompletedProcess(argv, code, out.getvalue(), "")
        if len(argv) >= 2 and argv[1] == "admin-exec":
            out = io.StringIO()
            return sp.CompletedProcess(
                argv, AdminRunner.main(io.StringIO(kwargs["input"]), out), out.getvalue(), ""
            )
        raise AssertionError(f"unexpected subprocess command: {argv}")

    monkeypatch.setattr(AdminJobs, "systemctl", classmethod(fake_systemctl))
    monkeypatch.setattr(
        "dreamference.node.node_admin_hop.NodeServe.admin_executable",
        lambda: "/opt/ragon/bin/ragon-admin",
    )
    monkeypatch.setattr(sp, "run", fake_run)
    return sent_hops, hold_box, pending_jobs, run_job_unit


def _verify_member_job_lock_and_lockfree_reads(
    monkeypatch: pytest.MonkeyPatch,
    primary_home: Path,
    member_id: str,
    actors: tuple[dict[str, str], dict[str, str]],
    harness: tuple[list[tuple[str, dict]], list[bool], list[str], Callable[[str], None]],
) -> None:
    admin_actor, other_actor = actors
    _sent_hops, hold_box, pending_jobs, run_job_unit = harness
    hold_box[0] = True
    alice_backups = AdminBackups(primary_home, admin=admin_actor, poll_sleep=lambda _s: None)
    bob_backups = AdminBackups(primary_home, admin=other_actor, poll_sleep=lambda _s: None)
    alice_wire = alice_backups.Wire(alice_backups)
    bob_wire = bob_backups.Wire(bob_backups)
    member_rec = alice_backups._paired_records()[0]

    hold_env, _ = alice_wire._envelope(
        member_id, "backup.now", {"nodes": [member_id]}, verb="start"
    )
    assert hold_env is not None
    held_start = alice_wire._call_ssh(member_rec, "admin-job start", hold_env)
    held_job_id = str(held_start["job"])
    assert held_start["ok"] is True and pending_jobs == [held_job_id]

    set_env, _ = bob_wire._envelope(member_id, "backup.set", {"every": "day", "at": "03:00"})
    assert set_env is not None
    member_busy = bob_wire._call_ssh(member_rec, "admin-action", set_env)
    busy_summary = str(member_busy["summary"])
    assert member_busy["ok"] is False and member_busy["refused"] == "busy"
    assert "alice" in busy_summary and "backup.now" in busy_summary

    busy_second = _call_runner_at(
        primary_home,
        {"action": "backup.now", "inputs": {"nodes": [member_id]}, "admin": other_actor},
    )
    assert busy_second["ok"] is False and "alice" in busy_second["summary"]

    assert alice_backups.transport is not None
    with alice_backups.transport.lock(member_id, "backup.now"):
        lock_free_dests = _call_runner_at(
            primary_home,
            {"action": "backup.destinations", "inputs": {"node": member_id}, "admin": other_actor},
        )
    assert lock_free_dests["ok"] is True
    assert "nas-shared" in lock_free_dests["fields"]["items"]

    hold_box[0] = False
    run_job_unit(pending_jobs.pop())
    status_env, _ = alice_wire._envelope(
        member_id, "admin-job.status", {"job": held_job_id}, verb="status"
    )
    assert status_env is not None
    terminal = alice_wire._call_ssh(member_rec, f"admin-job status {held_job_id}", status_env)
    terminal_rec = terminal.get("record")
    assert terminal["ok"] is True and isinstance(terminal_rec, dict)
    assert terminal_rec["state"] == "done"

    monkeypatch.setattr(AdminBackups, "run_systemctl", classmethod(lambda _cls, _args: 0))
    set_after, _ = bob_wire._envelope(member_id, "backup.set", {"every": "day", "at": "03:00"})
    assert set_after is not None
    assert bob_wire._call_ssh(member_rec, "admin-action", set_after)["ok"] is True


def test_runner_refuses_unknown_and_inactive_accounts_and_allows_accounts_off_owner(
    tmp_path, monkeypatch
):
    primary_id = "11111111-1111-1111-1111-111111111111"
    member_id = "22222222-2222-2222-2222-222222222222"
    primary_home, member_home, _, _ = _build_paired_backup_fleet(tmp_path, primary_id, member_id)
    sent_hops = _install_member_hop_harness(monkeypatch, member_home, member_id)[0]
    admin_actor = {"id": "admin-u1", "username": "alice"}
    other_actor = {"id": "admin-u2", "username": "bob"}
    demoted_actor = {"id": "demoted-u3", "username": "charlie"}
    service_user_actor = {"id": "svc-u4", "username": "ragon-node-peer"}
    service_admin_actor = {"id": "svc-u5", "username": "ragon-node-elevated"}
    assert _call_runner_at(
        primary_home,
        {
            "action": "backup.destination",
            "inputs": {"destination": "this-node", "passphrase": PASS},
        },
    )["ok"]
    request = {"action": "backup.now", "inputs": {"nodes": [primary_id, member_id]}}
    read_request = {"action": "backup.destinations", "inputs": {"node": member_id}}
    with contextlib.closing(sqlite3.connect(AdminBackups(primary_home).accounts_path)) as db, db:
        db.execute("UPDATE users SET removed = 1 WHERE user_id = ?", (other_actor["id"],))
        db.executemany(
            "INSERT INTO users (user_id, username, username_lower, password_hash, role, service, created) "
            "VALUES (?, ?, ?, '', ?, ?, 0)",
            [
                (demoted_actor["id"], demoted_actor["username"], "charlie", "admin", 0),
                (
                    service_user_actor["id"],
                    service_user_actor["username"],
                    "ragon-node-peer",
                    "user",
                    1,
                ),
                (
                    service_admin_actor["id"],
                    service_admin_actor["username"],
                    "ragon-node-elevated",
                    "admin",
                    1,
                ),
            ],
        )
        db.execute("UPDATE users SET role = 'user' WHERE user_id = ?", (demoted_actor["id"],))
    for caller in (
        {"id": "missing"},
        {"id": other_actor["id"]},
        other_actor,
        {"id": demoted_actor["id"]},
        demoted_actor,
        {"id": service_user_actor["id"]},
        service_user_actor,
        {"id": service_admin_actor["id"]},
        service_admin_actor,
        {"username": admin_actor["username"]},
        {"id": admin_actor["id"], "username": "different"},
    ):
        for candidate in (request, read_request):
            refused = _call_runner_at(primary_home, {**candidate, "admin": caller})
            assert refused["ok"] is False and "admin account" in refused["summary"]
            assert not sent_hops
    assert AdminBackups(primary_home).status()["fields"]["last"] is None
    assert AdminBackups(primary_home).backups() == []

    # N4: literal `this-node` in a mixed local/member request also hits the signer preflight
    # before any local backup runs.
    literal_mixed = AdminBackups(
        primary_home,
        fleet_nodes=lambda: ["this-node", member_id],
        admin=demoted_actor,
    )
    refused_literal = literal_mixed.run_nodes(["this-node", member_id])
    assert refused_literal["ok"] is False and "admin account" in refused_literal["summary"]
    assert not sent_hops
    assert AdminBackups(primary_home).status()["fields"]["last"] is None
    assert AdminBackups(primary_home).backups() == []
    with AdminBackups(primary_home).settings_path.open("a", encoding="utf-8") as settings:
        settings.write("\n[accounts]\nenabled = false\n")
    sent_hops.clear()
    owner_read = _call_runner_at(
        primary_home, {"action": "backup.destinations", "inputs": {"node": member_id}}
    )
    assert owner_read["ok"] and sent_hops[0][1]["admin"] == {"id": "owner", "username": "owner"}


def test_runner_executes_paired_member_destinations_and_fleet_backups_over_signed_hop(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
):
    primary_id = "11111111-1111-1111-1111-111111111111"
    member_id = "22222222-2222-2222-2222-222222222222"
    admin_actor = {"id": "admin-u1", "username": "alice"}
    other_actor = {"id": "admin-u2", "username": "bob"}
    primary_home, member_home, primary_share, member_share = _build_paired_backup_fleet(
        tmp_path, primary_id, member_id
    )
    shared_nas = tmp_path / "shared-fleet" / "nas-shared"
    shared_nas.mkdir(parents=True)
    for home_dir, local_share in ((primary_home, primary_share), (member_home, member_share)):
        (home_dir / ".config" / "dreamference" / "config.toml").write_text(
            f"[admin]\nbackup_roots = [{json.dumps(str(local_share.parent))}, "
            f"{json.dumps(str(shared_nas.parent))}]\n",
            encoding="utf-8",
        )
    mounted = {
        str(primary_share.resolve()),
        str(member_share.resolve()),
        str(shared_nas.resolve()),
    }
    monkeypatch.setattr(os.path, "ismount", lambda p: str(Path(p).resolve()) in mounted)

    for home_dir, phrase in ((primary_home, PASS), (member_home, "member horse battery")):
        assert _call_runner_at(
            home_dir,
            {
                "action": "backup.destination",
                "inputs": {"destination": "nas-shared", "passphrase": phrase},
            },
        )["ok"]

    harness = _install_member_hop_harness(monkeypatch, member_home, member_id)
    sent_hops = harness[0]

    missing_admin = _call_runner_at(
        primary_home, {"action": "backup.destinations", "inputs": {"node": member_id}}
    )
    assert missing_admin["ok"] is False and "admin account" in missing_admin["summary"]
    assert sent_hops == []

    primary_dests = _call_runner_at(
        primary_home,
        {"action": "backup.destinations", "inputs": {"node": primary_id}, "admin": admin_actor},
    )
    member_dests = _call_runner_at(
        primary_home,
        {"action": "backup.destinations", "inputs": {"node": member_id}, "admin": admin_actor},
    )
    assert primary_dests["ok"] is True and "nas-shared" in primary_dests["fields"]["items"]
    assert member_dests["fields"] == {
        "node": member_id,
        "items": ["this-node", "usb-member", "nas-shared"],
    }
    dest_cmd, dest_env = sent_hops[-1]
    dest_claims = _decode_jwt_claims(dest_env["token"])
    assert dest_cmd == "admin-action" and dest_claims["op"] == "admin-action"
    assert dest_claims["sub"] == "admin-u1" and dest_claims["name"] == "alice"
    assert dest_env["admin"] == admin_actor

    sent_hops.clear()
    explicit_member = _call_runner_at(
        primary_home,
        {
            "action": "backup.now",
            "inputs": {"nodes": [member_id]},
            "admin": {"id": admin_actor["id"]},
        },
    )
    assert explicit_member["ok"] is True
    start_cmd, start_env = sent_hops[0]
    start_claims = _decode_jwt_claims(start_env["token"])
    assert start_cmd == "admin-job start" and start_claims["op"] == "admin-job.start"
    assert start_claims["sub"] == "admin-u1" and start_env["admin"] == admin_actor
    for item in list(shared_nas.iterdir()):
        item.unlink()

    all_nodes = _call_runner_at(
        primary_home, {"action": "backup.now", "inputs": {}, "admin": admin_actor}
    )
    assert all_nodes["ok"] is True
    primary_file = all_nodes["fields"]["results"][0]["file"]
    member_file = all_nodes["fields"]["results"][1]["file"]
    assert sorted([primary_file, member_file]) == sorted(p.name for p in shared_nas.iterdir())

    check_home = tmp_path / "fleet-restore-check"
    (check_home / ".config" / "dreamference").mkdir(parents=True)
    (check_home / ".config" / "dreamference" / "config.toml").write_text(
        f"[admin]\nbackup_roots = [{json.dumps(str(shared_nas.parent))}]\n", encoding="utf-8"
    )
    checker = AdminBackups(check_home, is_mount=lambda p: str(Path(p).resolve()) in mounted)
    checker.set_destination("nas-shared", "checker separate passphrase")
    assert checker.restore(primary_file, PASS)["fields"]["file"] == primary_file
    assert checker.restore(member_file, "member horse battery")["fields"]["file"] == member_file

    _verify_member_job_lock_and_lockfree_reads(
        monkeypatch,
        primary_home,
        member_id,
        (admin_actor, other_actor),
        harness,
    )


def test_windows_fresh_interpreter_without_fcntl_runs_local_backup_and_explains_remote(
    tmp_path: Path,
):
    import subprocess as sp
    import sys

    win_home = tmp_path / "win-subproc-home"
    (win_home / ".config" / "dreamference" / "nodes").mkdir(parents=True)
    (win_home / ".config" / "dreamference" / "node-id").write_text("win-node\n", encoding="utf-8")
    (win_home / ".config" / "dreamference" / "config.toml").write_text(
        '[admin]\nsetting_a = "preserved-on-windows"\n', encoding="utf-8"
    )
    (win_home / ".config" / "dreamference" / "nodes" / "remote-linux.json").write_text(
        json.dumps(
            {
                "node": "remote-linux",
                "name": "spark-linux",
                "user": "ops",
                "ssh_port": 22,
                "old_way": False,
            }
        ),
        encoding="utf-8",
    )
    script = """
import importlib.abc, json, sys
class BlockFcntl(importlib.abc.MetaPathFinder):
    def find_spec(self, fullname, path, target=None):
        if fullname == "fcntl":
            raise ModuleNotFoundError("No module named 'fcntl'")
        return None
sys.meta_path.insert(0, BlockFcntl())
sys.modules.pop("fcntl", None)

from dreamference.admin.backups import AdminBackups
from dreamference.admin.runner import AdminRunner

sys.platform = "win32"

dash = AdminRunner.run({"action": "dashboard.summary", "inputs": {}}, airgapped=False)
sched = AdminRunner.run(
    {"action": "backup.set", "inputs": {"every": "day", "at": "02:30"}}, airgapped=False
)
set_dest = AdminRunner.run(
    {
        "action": "backup.destination",
        "inputs": {"destination": "this-node", "passphrase": "correct horse battery"},
    },
    airgapped=False,
)
local_now = AdminRunner.run(
    {"action": "backup.now", "inputs": {"nodes": ["win-node"]}}, airgapped=False
)
direct_local = AdminBackups().run_nodes(["win-node"])
remote_dests = AdminRunner.run(
    {"action": "backup.destinations", "inputs": {"node": "remote-linux"}}, airgapped=False
)
remote_now = AdminRunner.run(
    {"action": "backup.now", "inputs": {"nodes": ["remote-linux"]}}, airgapped=False
)
fcntl_loaded = "fcntl" in sys.modules
restored = AdminRunner.run(
    {"action": "backup.restore", "inputs": {"backup": local_now["fields"]["file"]}},
    airgapped=False,
)
print(json.dumps({
    "dash": dash["ok"],
    "sched_greyed": sched.get("greyed"),
    "sched_reason": sched.get("reason", ""),
    "set_dest": set_dest["ok"],
    "local_now": local_now,
    "direct_local": direct_local["ok"],
    "fcntl_loaded": fcntl_loaded,
    "remote_dests": remote_dests,
    "remote_now": remote_now,
    "restored": restored["ok"],
}))
"""
    repo_root = str(Path(__file__).resolve().parents[1])
    existing_pp = os.environ.get("PYTHONPATH", "")
    env = dict(
        os.environ,
        HOME=str(win_home),
        USERPROFILE=str(win_home),
        PYTHONPATH=f"{repo_root}{os.pathsep}{existing_pp}" if existing_pp else repo_root,
    )
    proc = sp.run(
        [sys.executable, "-c", script],
        cwd=repo_root,
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    assert proc.returncode == 0, proc.stderr
    payload = json.loads(proc.stdout.strip().splitlines()[-1])
    assert payload["dash"] is True
    assert payload["sched_greyed"] is True and "Windows" in payload["sched_reason"]
    assert payload["set_dest"] is True
    assert payload["local_now"]["ok"] is True
    assert payload["direct_local"] is True
    assert payload["fcntl_loaded"] is False
    assert payload["restored"] is True
    assert payload["remote_dests"]["ok"] is False and payload["remote_dests"].get("greyed") is True
    assert "Windows" in payload["remote_dests"]["reason"]
    assert payload["remote_now"]["ok"] is False and payload["remote_now"].get("greyed") is True
    assert "Windows" in payload["remote_now"]["reason"]


def test_the_destination_is_never_in_an_admin_api_key():
    section = catalogue.load_catalogue()["actions"]["backup.destination"]
    assert section["noKey"] is True and section["risk"] == "danger"


def test_key_material_never_leaves_state_in_the_environment(world):
    backups, _roots, _mounted, _sources, _calls, _now, _db = world
    backups.set_destination("nas", PASS)
    assert PASS not in "".join(os.environ.values())


def test_member_job_index_contention_and_per_node_retention(tmp_path: Path):
    import threading

    from dreamference.admin.jobs import AdminJobs

    primary_id = "11111111-1111-1111-1111-111111111111"
    member_id = "22222222-2222-2222-2222-222222222222"
    admin_actor = {"id": "admin-u1", "username": "alice"}
    primary_home, _mhome, _pshare, _mshare = _build_paired_backup_fleet(
        tmp_path, primary_id, member_id
    )

    with _as_home(primary_home):
        backups = AdminBackups(primary_home, admin=admin_actor, poll_sleep=lambda _s: None)
        wire = backups.Wire(backups)
        member_job_id = "0123456789abcdef"
        primary_job_id = "fedcba9876543210"
        worker_done = threading.Event()
        worker_started = threading.Event()

        def write_backup_entry() -> None:
            worker_started.set()
            assert wire._record_member_job(
                {
                    "id": member_job_id,
                    "node": member_id,
                    "action": "backup.now",
                    "admin": admin_actor,
                    "started": "2026-12-05T02:00:02Z",
                    "ended": None,
                    "state": "running",
                },
                node=member_id,
                job_id=member_job_id,
                action="backup.now",
            )
            worker_done.set()

        with AdminJobs.index_locked() as entries:
            writer = threading.Thread(target=write_backup_entry)
            writer.start()
            assert worker_started.wait(timeout=5)
            assert not worker_done.wait(timeout=0.05)
            assert not AdminJobs.index_path().exists()
            entries.append(
                {
                    "id": primary_job_id,
                    "node": primary_id,
                    "action": "models.download",
                    "admin": admin_actor,
                    "started": "2026-12-05T02:00:01Z",
                    "ended": None,
                    "state": "running",
                }
            )
        writer.join(timeout=5)
        assert worker_done.is_set()
        stored_ids = {(e["node"], e["id"]) for e in AdminJobs.index_entries()}
        assert stored_ids == {(primary_id, primary_job_id), (member_id, member_job_id)}

        for idx in range(205):
            jid = f"{idx + 100:016x}"
            stamp = f"2026-12-04T00:{idx // 60:02d}:{idx % 60:02d}Z"
            assert wire._record_member_job(
                {
                    "id": jid,
                    "node": member_id,
                    "action": "backup.now",
                    "admin": admin_actor,
                    "started": stamp,
                    "ended": stamp,
                    "state": "done",
                },
                node=member_id,
                job_id=jid,
                action="backup.now",
            )
        after_prune = AdminJobs.index_entries()
        assert sum(1 for e in after_prune if e["node"] == member_id) == 200
        assert any(e["node"] == primary_id and e["id"] == primary_job_id for e in after_prune)


def test_member_job_rejects_mismatched_start_and_status_records(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
):
    import subprocess as sp

    from dreamference.admin.jobs import AdminJobs
    from dreamference.node.node_browser import NodeBrowser
    from dreamference.node.node_pairing import NodePairing

    primary_id = "11111111-1111-1111-1111-111111111111"
    member_id = "22222222-2222-2222-2222-222222222222"
    admin_actor = {"id": "admin-u1", "username": "alice"}
    primary_home, _mhome, _pshare, _mshare = _build_paired_backup_fleet(
        tmp_path, primary_id, member_id
    )
    NodePairing.forget_resolved()
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda _cls: [
                {"node": member_id, "name": "spark-member", "address": "spark-member.local"}
            ]
        ),
    )
    scripted: list[sp.CompletedProcess[str]] = []
    monkeypatch.setattr(sp, "run", lambda _cmd, **_kw: scripted.pop(0))

    good_job = "abcdef0123456789"
    with _as_home(primary_home):
        backups = AdminBackups(primary_home, admin=admin_actor, poll_sleep=lambda _s: None)
        wire = backups.Wire(backups)
        for bad_rec in (
            {"id": "1111111111111111", "node": member_id, "action": "backup.now", "state": "done"},
            {"id": good_job, "node": member_id, "action": "backup.now", "state": []},
            {"id": good_job, "node": member_id, "action": "backup.now", "state": {}},
            {"id": good_job, "node": primary_id, "action": "backup.now", "state": "done"},
            {"id": good_job, "node": member_id, "action": "models.download", "state": "done"},
        ):
            scripted.append(
                sp.CompletedProcess(
                    ["ssh"], 0, json.dumps({"ok": True, "job": good_job, "record": bad_rec}), ""
                )
            )
            assert wire.run(member_id, "backup.now", {"nodes": [member_id]})["ok"] is False
            assert AdminJobs.index_entries() == []

        valid_queued = {
            "id": good_job,
            "node": member_id,
            "action": "backup.now",
            "admin": admin_actor,
            "started": "2026-12-05T02:10:00Z",
            "ended": None,
            "state": "queued",
        }
        for bad_status in (
            {"id": "9999999999999999", "node": member_id, "action": "backup.now", "state": "done"},
            {"id": good_job, "node": member_id, "action": "backup.now", "state": []},
            {"id": good_job, "node": member_id, "action": "backup.now", "state": {}},
            {"id": good_job, "node": primary_id, "action": "backup.now", "state": "done"},
            {"id": good_job, "node": member_id, "action": "models.download", "state": "done"},
        ):
            scripted.extend(
                [
                    sp.CompletedProcess(
                        ["ssh"],
                        0,
                        json.dumps({"ok": True, "job": good_job, "record": valid_queued}),
                        "",
                    ),
                    sp.CompletedProcess(
                        ["ssh"], 0, json.dumps({"ok": True, "record": bad_status}), ""
                    ),
                ]
            )
            assert wire.run(member_id, "backup.now", {"nodes": [member_id]})["ok"] is False
            entries = AdminJobs.index_entries()
            assert len(entries) == 1 and entries[0]["id"] == good_job
            assert entries[0]["node"] == member_id and entries[0]["state"] == "queued"


def test_member_job_marks_unknown_on_disconnect_and_recovers(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
):
    import subprocess as sp

    from dreamference.admin import backups as backups_mod
    from dreamference.admin.jobs import AdminJobs
    from dreamference.node.node_browser import NodeBrowser
    from dreamference.node.node_pairing import NodePairing

    primary_id = "11111111-1111-1111-1111-111111111111"
    member_id = "22222222-2222-2222-2222-222222222222"
    admin_actor = {"id": "admin-u1", "username": "alice"}
    primary_home, _mhome, _pshare, _mshare = _build_paired_backup_fleet(
        tmp_path, primary_id, member_id
    )
    NodePairing.forget_resolved()
    online = [True]
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda _cls: (
                [{"node": member_id, "name": "spark-member", "address": "spark-member.local"}]
                if online[0]
                else []
            )
        ),
    )
    scripted: list[sp.CompletedProcess[str]] = []
    monkeypatch.setattr(sp, "run", lambda _cmd, **_kw: scripted.pop(0))

    good_job = "abcdef0123456789"
    valid_queued = {
        "id": good_job,
        "node": member_id,
        "action": "backup.now",
        "admin": admin_actor,
        "started": "2026-12-05T02:20:00Z",
        "ended": None,
        "state": "queued",
    }
    valid_done = {
        **valid_queued,
        "ended": "2026-12-05T02:20:05Z",
        "state": "done",
        "result": {
            "ok": True,
            "summary": "Done.",
            "fields": {"file": "ragon-backup-20261205T022005Z.bak"},
        },
    }
    with _as_home(primary_home):
        observed_mid_poll: list[dict] = []
        backups_recover = AdminBackups(
            primary_home,
            admin=admin_actor,
            poll_sleep=lambda _s: observed_mid_poll.extend(AdminJobs.index_entries()),
        )
        scripted.extend(
            [
                sp.CompletedProcess(
                    ["ssh"],
                    0,
                    json.dumps({"ok": True, "job": good_job, "record": valid_queued}),
                    "",
                ),
                sp.CompletedProcess(["ssh"], 255, "", "Connection reset by peer"),
                sp.CompletedProcess(["ssh"], 0, json.dumps({"ok": True, "record": valid_done}), ""),
            ]
        )
        recovered = backups_recover.Wire(backups_recover).run(
            member_id, "backup.now", {"nodes": [member_id]}
        )
        assert recovered["ok"] is True
        assert observed_mid_poll and observed_mid_poll[0].get("unknown") is True
        final_entry = AdminJobs.index_entries()[0]
        assert final_entry["state"] == "done" and "unknown" not in final_entry

        monkeypatch.setattr(backups_mod, "JOB_WAIT_TIMEOUT_S", 0.0)
        lost_job = "1234567890abcdef"
        lost_queued = {**valid_queued, "id": lost_job, "started": "2026-12-05T02:30:00Z"}
        scripted.append(
            sp.CompletedProcess(
                ["ssh"], 0, json.dumps({"ok": True, "job": lost_job, "record": lost_queued}), ""
            )
        )

        def drop_on_status(command, **_kwargs):
            if "status" in str(command[-1]):
                online[0] = False
                raise OSError("ssh: No route to host")
            return scripted.pop(0)

        monkeypatch.setattr(sp, "run", drop_on_status)
        plain = AdminBackups(primary_home, admin=admin_actor, poll_sleep=lambda _s: None)
        wire = plain.Wire(plain)
        disconnected = wire.run(member_id, "backup.now", {"nodes": [member_id]})
        assert disconnected["ok"] is False and disconnected.get("unknown") is True
        assert "state unknown" in str(disconnected["summary"])
        lost_entry = next(e for e in AdminJobs.index_entries() if e["id"] == lost_job)
        assert lost_entry["state"] == "queued" and lost_entry.get("unknown") is True

        online[0] = True
        scripted.append(
            sp.CompletedProcess(
                ["ssh"],
                0,
                json.dumps({"ok": True, "record": {**valid_done, "id": lost_job}}),
                "",
            )
        )
        _assert_authorized_job_read(
            primary_home, lost_job, valid_done, admin_actor, scripted, monkeypatch
        )


def _assert_authorized_job_read(
    primary_home, lost_job, valid_done, admin_actor, scripted, monkeypatch
):
    import subprocess as sp

    from dreamference.admin.jobs import AdminJobs

    read_commands = []

    def read_status(command, **_kwargs):
        read_commands.append(command[-1])
        return scripted.pop(0)

    monkeypatch.setattr(sp, "run", read_status)
    request = {"op": "job.status", "job": lost_job}
    routed = _call_runner_at(primary_home, request)
    assert routed.get("local") is False and "record" not in routed
    assert not _call_runner_at(primary_home, {**request, "admin": None})["ok"]
    assert not _call_runner_at(primary_home, {**request, "admin": {}})["ok"]
    assert not _call_runner_at(primary_home, {**request, "admin": {"id": "missing"}})["ok"]
    assert not read_commands
    response = _call_runner_at(primary_home, {**request, "admin": admin_actor})
    assert response["ok"] and response["record"] == {**valid_done, "id": lost_job}
    assert read_commands == [f"admin-job status {lost_job}"]
    healed = next(e for e in AdminJobs.index_entries() if e["id"] == lost_job)
    assert healed["state"] == "done" and "unknown" not in healed


@pytest.mark.skipif(not hasattr(os, "mkfifo"), reason="POSIX FIFO test")
def test_fifo_special_file_on_share_uses_nonblock_nofollow_and_rejects_without_blocking(
    world, monkeypatch: pytest.MonkeyPatch
):
    import time as time_mod

    backups, roots, _mounted, _sources, _calls, _now, _db = world
    backups.set_destination("nas", PASS)
    written = backups.run()
    valid_file = written["fields"]["file"]

    share = roots / "nas"
    fifo_name = "ragon-backup-20261205T030000Z-deadbeefcafe.bak"
    fifo_path = share / fifo_name
    os.mkfifo(fifo_path, 0o600)

    seen_flags: list[int] = []
    real_open = os.open

    def spy_open(path, flags, *args, **kwargs):
        if Path(path).name == fifo_name:
            seen_flags.append(flags)
        return real_open(path, flags, *args, **kwargs)

    monkeypatch.setattr(os, "open", spy_open)

    started = time_mod.monotonic()
    entries = backups.backup_entries()
    elapsed_picker = time_mod.monotonic() - started
    assert elapsed_picker < 2.0
    assert [entry["file"] for entry in entries] == [valid_file]
    assert seen_flags
    expected_mask = os.O_NONBLOCK | os.O_NOFOLLOW
    assert all((flags & expected_mask) == expected_mask for flags in seen_flags)

    seen_flags.clear()
    started = time_mod.monotonic()
    with pytest.raises(BackupError, match="not a backup"):
        backups.restore(fifo_name, PASS)
    elapsed_restore = time_mod.monotonic() - started
    assert elapsed_restore < 2.0
    assert seen_flags
    assert all((flags & expected_mask) == expected_mask for flags in seen_flags)


def test_backup_status_returns_promptly_while_backup_and_tick_hold_run_lock(
    world, monkeypatch: pytest.MonkeyPatch
):
    import threading
    import time as time_mod

    backups, _roots, _mounted, _sources, _calls, now, _db = world
    backups.set_destination("this-node", PASS)
    first = backups.run()
    assert first["ok"] is True
    first_file = first["fields"]["file"]

    entered = threading.Event()
    release = threading.Event()
    real_publish = AdminBackups._publish_exclusive

    def stalling_publish(self, path: Path, data: bytes) -> None:
        entered.set()
        assert release.wait(timeout=5.0)
        real_publish(self, path, data)

    monkeypatch.setattr(AdminBackups, "_publish_exclusive", stalling_publish)

    # 1. Manual backup holds `_run_lock` while writing to a slow share; `backup.status` does not block.
    now[0] = datetime(2026, 12, 5, 3, 0, tzinfo=UTC)
    manual_result: list[dict] = []
    manual_worker = threading.Thread(target=lambda: manual_result.append(backups.run()))
    manual_worker.start()
    assert entered.wait(timeout=5.0)

    t0 = time_mod.monotonic()
    via_method = backups.status()
    via_runner = _call_runner_at(backups.home, {"action": "backup.status", "inputs": {}})
    elapsed_manual = time_mod.monotonic() - t0
    assert elapsed_manual < 1.0
    assert via_method["fields"]["last"]["file"] == first_file
    assert via_runner["ok"] is True and via_runner["fields"]["last"]["file"] == first_file

    release.set()
    manual_worker.join(timeout=5.0)
    assert manual_result and manual_result[0]["ok"] is True
    second_file = manual_result[0]["fields"]["file"]

    # 2. Scheduled `tick()` holds `_run_lock`; `backup.status` still returns promptly.
    monkeypatch.setattr(backups, "systemctl", lambda _args: 0)
    backups.set_schedule("day", "04:00")
    now[0] = datetime(2026, 12, 5, 4, 5, tzinfo=UTC)
    entered.clear()
    release.clear()
    tick_result: list[dict | None] = []
    tick_worker = threading.Thread(target=lambda: tick_result.append(backups.tick()))
    tick_worker.start()
    assert entered.wait(timeout=5.0)

    t1 = time_mod.monotonic()
    during_tick = _call_runner_at(backups.home, {"action": "backup.status", "inputs": {}})
    elapsed_tick = time_mod.monotonic() - t1
    assert elapsed_tick < 1.0
    assert during_tick["ok"] is True and during_tick["fields"]["last"]["file"] == second_file

    release.set()
    tick_worker.join(timeout=5.0)
    assert tick_result and tick_result[0] is not None and tick_result[0]["ok"] is True
    after_tick = backups.status()
    assert after_tick["fields"]["last"]["file"] == tick_result[0]["fields"]["file"]


def verified_reads(monkeypatch):
    """Counts the backups that are read and decrypted."""
    reads = []
    real = AdminBackups._open_verified

    def counted(self, blob, passphrase, **kwargs):
        reads.append(kwargs.get("expected_name"))
        return real(self, blob, passphrase, **kwargs)

    monkeypatch.setattr(AdminBackups, "_open_verified", counted)
    return reads


def three_backups(world):
    backups, roots, _mounted, _sources, _calls, now_box, _db = world
    backups.set_destination("nas", PASS)
    for day in range(3):
        now_box[0] = NOW + timedelta(days=day)
        backups.run()
    assert len(backups.backups()) == 3
    return backups, roots


def fresh(backups):
    """What the next Admin request builds: nothing is kept in the object."""
    return AdminBackups(
        backups.home,
        is_mount=backups.is_mount,
        mount_source=backups.mount_source,
        clock=backups.clock,
    )


def test_a_second_status_does_not_decrypt_the_backups_again(world, monkeypatch):
    backups, _roots = three_backups(world)
    first = fresh(backups).status()["fields"]["backups"]
    reads = verified_reads(monkeypatch)
    assert fresh(backups).status()["fields"]["backups"] == first
    assert [entry["verified"] for entry in first] == [True, True, True]
    assert reads == []


def test_a_changed_backup_is_verified_again_where_the_change_time_is_the_creation_time(
    world, monkeypatch
):
    """On Windows `st_ctime_ns` can be the creation time, which writing in place leaves alone."""
    monkeypatch.setattr("dreamference.admin.backups.CTIME_IS_CHANGE_TIME", False, raising=False)
    real = Path.lstat

    def creation_time(self):
        info = real(self)
        if self.suffix != ".bak":
            return info
        fields = {name: getattr(info, name) for name in dir(info) if name.startswith("st_")}
        return SimpleNamespace(**{**fields, "st_ctime_ns": 1})

    monkeypatch.setattr(Path, "lstat", creation_time)
    backups, roots = three_backups(world)
    name = backups.status()["fields"]["backups"][0]["file"]
    reads = verified_reads(monkeypatch)
    assert len(fresh(backups).status()["fields"]["backups"]) == 3
    assert reads == []
    path = roots / "nas" / name
    before = path.stat()
    doc = json.loads(path.read_bytes())
    doc["data"] = doc["data"][:-8] + ("AAAAAAAA" if doc["data"][-8:] != "AAAAAAAA" else "BBBBBBBB")
    path.write_bytes(json.dumps(doc).encode())
    os.utime(path, ns=(before.st_atime_ns, before.st_mtime_ns))
    listed = [entry["file"] for entry in fresh(backups).status()["fields"]["backups"]]
    assert name not in listed and len(listed) == 2


def test_a_verification_that_another_reader_overwrote_is_done_again_and_no_more(world, monkeypatch):
    """The list is published whole; a lost entry costs one more decryption and nothing else."""
    backups, _roots = three_backups(world)
    first = fresh(backups).status()["fields"]["backups"]
    cache = backups.state_dir / "verified.json"
    kept = json.loads(cache.read_text(encoding="utf-8"))
    cache.write_text(json.dumps(dict(list(kept.items())[:1])), encoding="utf-8")
    reads = verified_reads(monkeypatch)
    assert fresh(backups).status()["fields"]["backups"] == first
    assert len(reads) == 2
    assert fresh(backups).status()["fields"]["backups"] == first
    assert len(reads) == 2


def test_a_backup_changed_after_it_was_verified_is_verified_again(world):
    backups, roots = three_backups(world)
    name = backups.status()["fields"]["backups"][0]["file"]
    path = roots / "nas" / name
    before = path.stat()
    doc = json.loads(path.read_bytes())
    doc["data"] = doc["data"][:-8] + ("AAAAAAAA" if doc["data"][-8:] != "AAAAAAAA" else "BBBBBBBB")
    path.write_bytes(json.dumps(doc).encode())
    # The same size and the old time of writing: only the content and the change time differ.
    os.utime(path, ns=(before.st_atime_ns, before.st_mtime_ns))
    listed = [entry["file"] for entry in fresh(backups).status()["fields"]["backups"]]
    assert name not in listed and len(listed) == 2
    with pytest.raises(BackupError):
        backups.restore(name, None)
