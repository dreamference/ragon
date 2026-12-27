"""Night Shift portability helpers added in 0.9.11: flock probe, Windows lock holder, stamps, /proc."""

from __future__ import annotations

import json
import os
import sys
import time
from datetime import datetime, timedelta
from pathlib import Path

import pytest

from dreamference.night_shift import NightShiftHost, NightShiftRecurring
from dreamference.night_shift.night_shift_automations import NightShiftAutomations
from dreamference.night_shift.night_shift_migrate import NightShiftMigrate
from dreamference.night_shift.night_shift_queue import NightShiftQueue
from dreamference.night_shift.night_shift_task_run import NightShiftTaskRun

if sys.platform != "win32":
    import fcntl

_ZONES = [
    pytest.param("PST8", "+00:00", id="west-of-utc"),
    pytest.param("JST-9", "+14:00", id="east-of-utc"),
]


@pytest.fixture
def forced_zone(monkeypatch):
    """Sets the process's local zone for one test (POSIX zone strings, so no tzdata is needed)."""
    if not hasattr(time, "tzset"):
        pytest.skip("time.tzset is POSIX-only")

    def force(zone: str) -> None:
        monkeypatch.setenv("TZ", zone)
        time.tzset()

    yield force
    monkeypatch.undo()
    time.tzset()


_POSIX_LOCK = pytest.mark.skipif(sys.platform == "win32", reason="fcntl.flock is POSIX-only")


@_POSIX_LOCK
def test_probe_flock_sees_only_an_exclusive_holder(tmp_path: Path) -> None:
    lock = tmp_path / "runner.lock"
    lock.write_text("x")
    assert NightShiftMigrate._probe_flock(lock) is False
    with lock.open("rb") as holder:
        fcntl.flock(holder, fcntl.LOCK_EX)
        assert NightShiftMigrate._probe_flock(lock) is True
    assert NightShiftMigrate._probe_flock(lock) is False
    assert NightShiftMigrate._probe_flock(tmp_path / "missing.lock") is False


@_POSIX_LOCK
def test_lock_held_falls_back_to_the_probe_without_proc_locks(tmp_path: Path, monkeypatch) -> None:
    lock = tmp_path / "runner.lock"
    lock.write_text("x")
    monkeypatch.delattr(os, "major")  # macOS has no os.major
    assert NightShiftMigrate.lock_held(lock) is False
    with lock.open("rb") as holder:
        fcntl.flock(holder, fcntl.LOCK_EX)
        assert NightShiftMigrate.lock_held(lock) is True


def test_windows_locked_holder_is_read_past_the_locked_first_byte(tmp_path: Path) -> None:
    lock = tmp_path / "runner.lock"
    lock.write_bytes(b"\nA SWE-bench run\n")
    assert NightShiftQueue._read_windows_locked_holder(lock) == "A SWE-bench run"
    lock.write_bytes(b"\n\n")
    assert NightShiftQueue._read_windows_locked_holder(lock) == "a run"
    assert NightShiftQueue._read_windows_locked_holder(tmp_path / "gone.lock") == "a run"


@pytest.mark.skipif(
    sys.platform == "win32", reason="the off-Windows branch; Windows reads the locked holder"
)
def test_runner_holder_on_a_denied_read_names_a_run_off_windows(
    tmp_path: Path, monkeypatch
) -> None:
    (tmp_path / "runner.lock").write_text("a Night Shift run\n")
    monkeypatch.setattr(NightShiftQueue, "runner_active", classmethod(lambda _c, _d=None: True))
    assert NightShiftQueue.runner_holder(tmp_path) == "a Night Shift run"

    def denied(_self: Path, *_a: object, **_k: object) -> str:
        raise PermissionError

    monkeypatch.setattr(Path, "read_text", denied)
    assert NightShiftQueue.runner_holder(tmp_path) == "a run"


@pytest.mark.parametrize(("zone", "offset"), _ZONES)
def test_a_new_template_is_stamped_after_every_existing_one(
    tmp_path: Path, forced_zone, zone: str, offset: str
) -> None:
    forced_zone(zone)
    night = tmp_path / "night"
    repo = tmp_path / "repo"
    repo.mkdir()
    first = NightShiftRecurring.add(night, repo, "one", "daily")
    path = next(NightShiftRecurring.folder(night).iterdir())
    record = json.loads(path.read_text(encoding="utf-8"))
    record["created"] = f"2999-01-01T00:00:00.000000{offset}"
    path.write_text(json.dumps(record), encoding="utf-8")
    second = NightShiftRecurring.add(night, repo, "two", "daily")
    assert first["created"] < "2999"
    assert datetime.fromisoformat(second["created"]) > datetime.fromisoformat(record["created"])
    assert [t["task"] for t in NightShiftRecurring.templates(night)] == ["one", "two"]


def _write_templates(night: Path, stamps: list[object]) -> None:
    folder = NightShiftRecurring.folder(night)
    folder.mkdir(parents=True)
    for number, created in enumerate(stamps):
        record = {"id": f"r{number:012}", "task": str(number), "created": created}
        (folder / f"{record['id']}.json").write_text(json.dumps(record), encoding="utf-8")


def test_templates_sort_by_the_moment_and_keep_every_entry(tmp_path: Path, forced_zone) -> None:
    forced_zone("PST8")
    stamps: list[object] = [
        "2030-01-01T21:00:00+00:00",  # 0: latest
        "2030-01-01T12:00:00",  # 1: no offset, local time, so 20:00 UTC
        "not a date",  # 2: unreadable, first
        "2030-01-01T23:00:00+09:00",  # 3: 14:00 UTC
        "2030-01-01T06:00:00-08:00",  # 4: the same moment as 3
        None,  # 5: missing, first
        12345,  # 6: not text, first
        "2030-01-01T19:00:00+00:00",  # 7
    ]
    _write_templates(tmp_path, stamps)
    order = [t["task"] for t in NightShiftRecurring.templates(tmp_path)]
    assert order == ["2", "5", "6", "3", "4", "7", "1", "0"]


def test_automation_templates_sort_by_the_moment_across_both_stores(tmp_path: Path) -> None:
    night = tmp_path / "night"
    _write_templates(night, ["2030-01-01T23:00:00+09:00", "2030-01-01T13:00:00-08:00"])
    NightShiftAutomations.add_template(
        tmp_path,
        tmp_path,
        "registry",
        "daily",
        created_iso="2030-01-01T18:00:00+00:00",
    )
    order = [t["task"] for t in NightShiftAutomations.list_templates(tmp_path)]
    assert order == ["0", "registry", "1"]


def test_a_template_with_a_bad_stamp_does_not_break_stamping(tmp_path: Path) -> None:
    night = tmp_path / "night"
    repo = tmp_path / "repo"
    repo.mkdir()
    NightShiftRecurring.add(night, repo, "one", "daily")
    path = next(NightShiftRecurring.folder(night).iterdir())
    record = json.loads(path.read_text(encoding="utf-8"))
    record["created"] = "not a date"
    path.write_text(json.dumps(record), encoding="utf-8")
    stamp = NightShiftRecurring._created(night)
    assert datetime.fromisoformat(stamp).tzinfo is not None


def test_a_stamp_without_a_zone_is_local_time_and_junk_beside_it_is_skipped(tmp_path: Path) -> None:
    folder = NightShiftRecurring.folder(tmp_path)
    folder.mkdir(parents=True)
    future = datetime.now().astimezone() + timedelta(days=2)
    stamps = [
        future.replace(tzinfo=None).isoformat(timespec="microseconds"),
        "not a date",
        12345,
        "",
    ]
    for number, created in enumerate(stamps):
        record = {"id": f"r{number:012}", "created": created}
        (folder / f"{record['id']}.json").write_text(json.dumps(record), encoding="utf-8")
    stamp = datetime.fromisoformat(NightShiftRecurring._created(tmp_path))
    assert stamp == future + timedelta(microseconds=1)


def test_an_unreadable_proc_yields_no_interactive_sessions(monkeypatch) -> None:
    monkeypatch.setattr(Path, "iterdir", lambda _self: (_ for _ in ()).throw(OSError()))
    assert NightShiftHost._proc_entries() == []
    assert NightShiftHost.interactive_ragon_pids("/nonexistent/ragon") == []


def test_rmtree_force_removes_read_only_files_and_ignores_a_missing_folder(
    tmp_path: Path,
) -> None:
    folder = tmp_path / "scratch" / "objects"
    folder.mkdir(parents=True)
    obj = folder / "pack"
    obj.write_text("x")
    obj.chmod(0o444)
    NightShiftTaskRun._rmtree_force(tmp_path / "scratch")
    assert not (tmp_path / "scratch").exists()
    NightShiftTaskRun._rmtree_force(tmp_path / "scratch")
