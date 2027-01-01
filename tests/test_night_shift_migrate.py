"""Phase 8a tests for the `night` kind: window automation, repeating templates, and migration.

Covers `specs/DREAMFERENCE_RAGON_AUTOMATIONS.md` §§4.8, 4.9, 6.1, 6.3, 8, and 9:
- `ragon-admin night enable|disable|status` on Linux writing/pausing/reading `night-shift`
  (keeping non-Linux timer paths unchanged until Phase 12);
- `ragon-admin night every add|list|drop` (`--best-of`) writing `role = "template"` automations
  and 450-day equivalence with `NightShiftRecurring.due` across all six §4.8 cadences;
- `ragon-admin night migrate` preserving `night/tasks/` byte-for-byte, deferring + scheduling a
  retry when `runner.lock` is held, gating timer removal on verified `night-shift` + sidecar
  persistence and active scheduler readiness (`.scheduler.lock` + fresh `scheduler.json`),
  recording `last_queued` for migration-night dedup, idempotence, and lossless `--undo`;
- `NightShiftRunner.run` writing per-task `night-shift` run records linked via `night_task_id`
  with `sandbox = "workspace-write"` and settling the window run record.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import tomllib
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from datetime import UTC, date, datetime, timedelta
from pathlib import Path
from typing import Any, Final

import pytest

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.config.file_lock import FileLock
from dreamference.night_shift import (
    NightShiftAutomations,
    NightShiftMigrate,
    NightShiftQueue,
    NightShiftRecurring,
    NightShiftRunner,
    NightShiftScheduler,
    NightShiftSettings,
)
from dreamference.night_shift.night_shift_migrate import (
    PENDING_CUTOVER,
    PROC_LOCKS_READS,
    UPDATE_MIGRATION_DONE,
)
from dreamference.night_shift.night_shift_scheduler import UNIT, WINDOW_MARKER
from tests.test_automation_vectors import _parse_and_eval_vector

WINDOW_CUSTOM: Final[str] = "01:30-06:45"
WINDOW_RETIMED: Final[str] = "22:15-05:30"
SPAN_DAYS: Final[int] = 450
BEST_OF_THREE: Final[int] = 3


def _scheduler_unit_properties(args: list[str]) -> subprocess.CompletedProcess[str]:
    pid = os.getpid() if args[-1] == "ragon-web.service" else 0
    return subprocess.CompletedProcess(args, 0, f"MainPID={pid}\nUnitFileState=enabled\n", "")


def _mock_systemctl_with_scheduler(
    monkeypatch: pytest.MonkeyPatch,
    timer_commands: Callable[[list[str]], subprocess.CompletedProcess[str]],
) -> None:
    def fake(args: list[str]) -> subprocess.CompletedProcess[str]:
        if args[0] == "show":
            return _scheduler_unit_properties(args)
        return timer_commands(args)

    monkeypatch.setattr(NightShiftScheduler, "systemctl", staticmethod(fake))


def _mock_systemctl(
    monkeypatch: pytest.MonkeyPatch,
    *,
    stdout: str = "disabled",
    fail_verb: str | None = None,
) -> list[list[str]]:
    calls: list[list[str]] = []

    def fake(args: list[str]) -> subprocess.CompletedProcess[str]:
        calls.append(args)
        if fail_verb is not None and args and args[0] == fail_verb:
            return subprocess.CompletedProcess(args, 1, "", "unit stop failed")
        if args[0] == "show":
            return _scheduler_unit_properties(args)
        if args[0] == "is-enabled":
            return subprocess.CompletedProcess(args, int(stdout == "disabled"), stdout, "")
        return subprocess.CompletedProcess(args, 0, "", "")

    monkeypatch.setattr(NightShiftScheduler, "systemctl", staticmethod(fake))
    return calls


@pytest.fixture(autouse=True)
def _linux_host(monkeypatch: pytest.MonkeyPatch) -> None:
    """Runs every case as on the Linux host the systemd units belong to."""
    monkeypatch.setattr("sys.platform", "linux")


def _show_linux_lock(patch: pytest.MonkeyPatch, st: os.stat_result) -> None:
    """Supply the Linux lock record on macOS while the stand-in holds its real flock."""
    proc_locks = Path("/proc/locks")
    if not hasattr(os, "major") or proc_locks.is_file():
        return
    key = f"{os.major(st.st_dev):02x}:{os.minor(st.st_dev):02x}:{st.st_ino}"
    read_text = Path.read_text

    def read_lock_table(path: Path, *args: Any, **kwargs: Any) -> str:
        if path == proc_locks:
            return f"1: FLOCK ADVISORY WRITE {os.getpid()} {key} 0 EOF\n"
        return read_text(path, *args, **kwargs)

    patch.setattr(Path, "read_text", read_lock_table)


@contextmanager
def _live_scheduler_standin(codex_home: Path, *, fresh: bool = True) -> Iterator[Path]:
    """Holds `.scheduler.lock` with a real OS flock and writes `scheduler.json`."""
    sidecars = codex_home / "ragon-automations"
    sidecars.mkdir(parents=True, exist_ok=True, mode=0o700)
    lock_path = sidecars / ".scheduler.lock"
    state_path = sidecars / "scheduler.json"
    tick = NightShiftAutomations.now_ms() if fresh else NightShiftAutomations.now_ms() - 300_000
    state_path.write_text(
        json.dumps({"last_tick_ms": tick, "next_due_ms": {}}),
        encoding="utf-8",
    )
    with lock_path.open("w", encoding="utf-8") as handle, pytest.MonkeyPatch.context() as patch:
        FileLock.lock(handle, wait=False)
        try:
            _show_linux_lock(patch, os.fstat(handle.fileno()))
            yield state_path
        finally:
            FileLock.unlock(handle)


def _install_legacy_timer(unit_dir: Path, window: str = WINDOW_CUSTOM) -> Path:
    unit_dir.mkdir(parents=True, exist_ok=True)
    timer_txt, service_txt = NightShiftScheduler.render_units(window, "/usr/bin/ragon-admin")
    timer_path = unit_dir / f"{UNIT}.timer"
    timer_path.write_text(timer_txt, encoding="utf-8")
    (unit_dir / f"{UNIT}.service").write_text(service_txt, encoding="utf-8")
    return timer_path


def test_linux_enable_disable_and_status_manage_night_shift_automation(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    codex_home = tmp_path / "ragon-home"
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    monkeypatch.setattr("sys.platform", "linux")
    commands = _mock_systemctl(monkeypatch)
    monkeypatch.setattr(NightShiftScheduler, "lingering", classmethod(lambda cls: False))

    assert NightShiftScheduler.enable(WINDOW_CUSTOM) is True
    out = capsys.readouterr().out
    assert "⚠️" in out and "ragon web" in out
    assert "Lingering is off" in out and "sudo loginctl enable-linger" in out
    assert not (NightShiftScheduler.unit_dir() / f"{UNIT}.timer").exists()
    assert commands == []

    loaded = NightShiftAutomations.read_automation(codex_home, "night-shift")
    assert loaded is not None
    file_doc, sc_doc = loaded
    assert file_doc["kind"] == "cron"
    assert file_doc["name"] == "Night Shift"
    assert file_doc["rrule"] == "FREQ=DAILY;BYHOUR=1;BYMINUTE=30"
    assert file_doc["status"] == "ACTIVE"
    assert sc_doc["kind"] == "night"
    assert sc_doc["role"] == "window"
    assert sc_doc["window_end"] == "06:45"

    due_ms = int(datetime(2027, 1, 2, 1, 30, tzinfo=UTC).timestamp() * 1000)
    sched_state = codex_home / "ragon-automations" / "scheduler.json"
    sched_state.write_text(
        json.dumps({"last_tick_ms": due_ms - 5000, "next_due_ms": {"night-shift": due_ms}}),
        encoding="utf-8",
    )
    status_lines = NightShiftScheduler.status().splitlines()
    assert status_lines[:2] == [
        f"Timer: enabled, window {WINDOW_CUSTOM}",
        "Next: Sat 2027-01-02 01:30:00 UTC",
    ]

    assert NightShiftScheduler.disable() is True
    paused = NightShiftAutomations.read_automation(codex_home, "night-shift")
    assert paused is not None and paused[0]["status"] == "PAUSED"
    assert "not enabled" in NightShiftScheduler.status()


def test_documented_default_window_matches_linux_night_status(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("CODEX_HOME", str(tmp_path / "ragon-home"))
    monkeypatch.setattr("sys.platform", "linux")
    _mock_systemctl(monkeypatch)
    monkeypatch.setattr(NightShiftScheduler, "lingering", classmethod(lambda cls: False))

    assert NightShiftScheduler.enable() is True
    status = NightShiftScheduler.status().splitlines()[0]
    prefix = "Timer: enabled, window "
    assert status.startswith(prefix)
    enabled_window = status.removeprefix(prefix)
    assert enabled_window == "01:00-07:00"

    root = Path(__file__).resolve().parents[1]
    overview = (root / "docs/night-shift/overview.md").read_text(encoding="utf-8")
    overview_window = overview.partition("## When it runs")[2].strip().split("\n\n", 1)[0]
    spec = (root / "specs/DREAMFERENCE_RAGON_NIGHT_SHIFT.md").read_text(encoding="utf-8")
    spec_window = re.search(r"^\| `window` \| ([^|]+) \|", spec, re.MULTILINE)
    assert spec_window is not None
    time_of_day = r"\b\d{2}:\d{2}\b"
    assert {
        "overview": "-".join(re.findall(time_of_day, overview_window)),
        "specification": "-".join(re.findall(time_of_day, spec_window[1])),
    } == dict.fromkeys(("overview", "specification"), enabled_window)


def test_linux_enable_cuts_over_legacy_timer_when_scheduler_is_ready(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    codex_home = tmp_path / "ragon-home"
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    monkeypatch.setattr("sys.platform", "linux")
    commands = _mock_systemctl(monkeypatch)
    monkeypatch.setattr(NightShiftScheduler, "lingering", classmethod(lambda cls: True))
    unit_dir = NightShiftScheduler.unit_dir()
    timer_path = _install_legacy_timer(unit_dir, WINDOW_CUSTOM)
    service_path = unit_dir / f"{UNIT}.service"

    with _live_scheduler_standin(codex_home, fresh=True):
        assert NightShiftScheduler.enable(WINDOW_RETIMED) is True

    out = capsys.readouterr().out
    assert "✅ Night Shift enabled" in out
    assert "Automation scheduler is not running" not in out
    assert not timer_path.exists()
    assert not service_path.exists()
    assert commands == [["disable", "--now", f"{UNIT}.timer"], ["daemon-reload"]]
    win = NightShiftAutomations.window_from_automation(codex_home)
    assert win == ("ACTIVE", WINDOW_RETIMED)


def test_linux_enable_refuses_legacy_timer_coexistence_when_locked_unready_or_stop_fails(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    codex_home = tmp_path / "ragon-home"
    night_dir = codex_home / "night"
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    monkeypatch.setattr("sys.platform", "linux")
    monkeypatch.setattr(NightShiftScheduler, "lingering", classmethod(lambda cls: True))
    unit_dir = NightShiftScheduler.unit_dir()
    timer_path = _install_legacy_timer(unit_dir, WINDOW_CUSTOM)
    service_path = unit_dir / f"{UNIT}.service"

    # 1. runner.lock held: refuses before touching night-shift or legacy timer.
    commands = _mock_systemctl(monkeypatch)
    with (
        _live_scheduler_standin(codex_home, fresh=True),
        NightShiftQueue.runner_lock(night_dir, holder="a Night Shift run") as held,
    ):
        assert held is True
        assert NightShiftScheduler.enable(WINDOW_RETIMED) is False
    err_lock = capsys.readouterr().out
    assert "❌" in err_lock and "ragon-admin night migrate" in err_lock
    assert timer_path.is_file() and service_path.is_file()
    assert NightShiftAutomations.read_automation(codex_home, "night-shift") is None
    assert commands == []

    # 2. scheduler_ready False: restores night-shift to PAUSED and keeps legacy timer.
    assert NightShiftScheduler.enable(WINDOW_RETIMED) is False
    err_unready = capsys.readouterr().out
    assert "❌" in err_unready
    assert "scheduler" in err_unready.lower() and "ragon-admin night migrate" in err_unready
    assert timer_path.is_file() and service_path.is_file()
    win_unready = NightShiftAutomations.window_from_automation(codex_home)
    assert win_unready is not None and win_unready[0] == "PAUSED"

    # 3. systemctl disable --now failure: restores prior PAUSED window and keeps legacy timer.
    NightShiftAutomations.write_window(codex_home, WINDOW_CUSTOM, active=False)
    _mock_systemctl(monkeypatch, fail_verb="disable")
    with _live_scheduler_standin(codex_home, fresh=True):
        assert NightShiftScheduler.enable(WINDOW_RETIMED) is False
    err_stop = capsys.readouterr().out
    assert "❌" in err_stop and "ragon-admin night migrate" in err_stop
    assert timer_path.is_file() and service_path.is_file()
    assert NightShiftAutomations.window_from_automation(codex_home) == ("PAUSED", WINDOW_CUSTOM)

    # 4. Persistence verification failure at cutover: restores PAUSED and keeps legacy timer.
    _mock_systemctl(monkeypatch)
    orig_verify = NightShiftAutomations.verify_window_persisted
    checks = iter([True, False, True])
    monkeypatch.setattr(
        NightShiftAutomations,
        "verify_window_persisted",
        classmethod(lambda cls, *a, **kw: next(checks, True)),
    )
    with _live_scheduler_standin(codex_home, fresh=True):
        assert NightShiftScheduler.enable(WINDOW_RETIMED) is False
    monkeypatch.setattr(NightShiftAutomations, "verify_window_persisted", orig_verify)
    assert "❌" in capsys.readouterr().out
    assert timer_path.is_file() and service_path.is_file()
    assert NightShiftAutomations.window_from_automation(codex_home) == ("PAUSED", WINDOW_CUSTOM)


def test_windows_platform_does_not_install_night_shift_scheduler(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    codex_home = tmp_path / "win-home"
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    monkeypatch.setattr("sys.platform", "win32")
    commands = _mock_systemctl(monkeypatch)

    assert NightShiftScheduler.enable("02:00-06:00") is False
    assert not (NightShiftScheduler.unit_dir() / f"{UNIT}.timer").exists()
    assert not (codex_home / "automations" / "night-shift" / "automation.toml").exists()
    assert commands == []


@pytest.mark.skipif(
    sys.platform == "win32", reason="Night Shift's systemd timer migration is not for Windows"
)
def test_legacy_enable_preserves_its_saved_window(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    codex_home = tmp_path / "ragon-home"
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    monkeypatch.setattr("sys.platform", "linux")
    _mock_systemctl(monkeypatch)
    monkeypatch.setattr(NightShiftScheduler, "lingering", classmethod(lambda cls: True))
    timer_path = _install_legacy_timer(NightShiftScheduler.unit_dir(), WINDOW_CUSTOM)

    with _live_scheduler_standin(codex_home, fresh=True):
        # The first enable takes the old timer's window, the second one the automation's.
        assert NightShiftScheduler.enable() is True
        assert not timer_path.exists()
        assert NightShiftScheduler.enable() is True
    assert NightShiftScheduler.configured_window() == WINDOW_CUSTOM


def test_night_every_cli_writes_lists_retimes_and_drops_template_automations(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    codex_home = tmp_path / "ragon-home"
    repo = tmp_path / "repo"
    repo.mkdir()
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    monkeypatch.setattr("sys.platform", "linux")
    monkeypatch.chdir(repo)
    _mock_systemctl(monkeypatch)
    monkeypatch.setattr(NightShiftScheduler, "lingering", classmethod(lambda cls: True))
    assert NightShiftScheduler.enable(WINDOW_CUSTOM) is True
    capsys.readouterr()

    with pytest.raises(SystemExit) as add_exc:
        DreamferenceCLIController.run_cli(
            [
                "night",
                "every",
                "add",
                "--monthly",
                "31",
                "--test",
                "pytest -q",
                "--best-of",
                "3",
                "--",
                "Rotate",
                "audit",
                "snapshots",
            ]
        )
    assert add_exc.value.code == 0
    capsys.readouterr()

    with pytest.raises(SystemExit) as list_exc:
        DreamferenceCLIController.run_cli(["night", "every", "list"])
    assert list_exc.value.code == 0
    listed = json.loads(capsys.readouterr().out.strip())
    tid = listed["id"]
    assert listed["task"] == "Rotate audit snapshots"
    assert listed["best_of"] == BEST_OF_THREE
    assert listed["day"] == 31

    loaded = NightShiftAutomations.read_automation(codex_home, tid)
    assert loaded is not None
    file_doc, sc_doc = loaded
    assert (
        file_doc["rrule"] == "FREQ=MONTHLY;BYMONTHDAY=28,29,30,31;BYSETPOS=-1;BYHOUR=1;BYMINUTE=30"
    )
    assert file_doc["cwds"] == [str(repo)]
    assert sc_doc["kind"] == "night"
    assert sc_doc["role"] == "template"
    assert sc_doc["test"] == "pytest -q"
    assert sc_doc["best_of"] == BEST_OF_THREE

    assert NightShiftScheduler.enable(WINDOW_RETIMED) is True
    retimed = NightShiftAutomations.read_automation(codex_home, tid)
    assert retimed is not None
    assert retimed[0]["rrule"].endswith("BYHOUR=22;BYMINUTE=15")

    with pytest.raises(SystemExit) as drop_exc:
        DreamferenceCLIController.run_cli(["night", "every", "drop", tid])
    assert drop_exc.value.code == 0
    assert not (codex_home / "automations" / tid).exists()
    assert any((codex_home / "automations-trash").glob(f"{tid}-*"))


@pytest.mark.parametrize(
    ("cadence", "param", "template_dict"),
    [
        ("daily", None, {"cadence": "daily"}),
        ("weekly", "wed", {"cadence": "weekly", "weekday": "wed"}),
        ("days", "mon,wed,fri", {"cadence": "days", "days": ["mon", "wed", "fri"]}),
        ("every", 4, {"cadence": "every", "every": 4}),
        ("monthly", 14, {"cadence": "monthly", "day": 14}),
        ("monthly", 29, {"cadence": "monthly", "day": 29}),
        ("monthly", 30, {"cadence": "monthly", "day": 30}),
        ("monthly", 31, {"cadence": "monthly", "day": 31}),
    ],
)
def test_generated_cadence_rrules_and_anchors_match_recurring_due_for_450_days(
    cadence: str,
    param: Any,
    template_dict: dict[str, Any],
) -> None:
    ref_now = datetime(2027, 1, 1, 12, 0, tzinfo=UTC)
    rrule, anchor, _ = NightShiftAutomations.cadence_to_rrule(cadence, param, 22, 0, now=ref_now)
    anchor_iso = f"{anchor}T00:00:00Z" if anchor else "2027-01-01T00:00:00Z"

    state = dict(template_dict)
    expected: list[str] = []
    start = date(2027, 1, 1)
    for offset in range(SPAN_DAYS):
        day = start + timedelta(days=offset)
        if NightShiftRecurring.due(state, day):
            expected.append(f"{day.isoformat()}T22:00:00Z")
            state["last_queued"] = day.isoformat()

    got, _, _ = _parse_and_eval_vector(
        {
            "rrule": rrule,
            "timezone": "UTC",
            "created_at": anchor_iso,
            "after": "2027-01-01T00:00:00Z",
            "limit": len(expected),
            "floor_minutes": None,
        }
    )
    assert got == expected


def test_migrate_waits_for_runner_lock_and_schedules_post_window_retry(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    codex_home = Path.home() / ".ragon"
    night_dir = codex_home / "night"
    repo = tmp_path / "repo"
    repo.mkdir()
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    _mock_systemctl(monkeypatch)
    timer_path = _install_legacy_timer(NightShiftScheduler.unit_dir(), WINDOW_CUSTOM)
    tmpl = NightShiftRecurring.add(night_dir, repo, "Tidy imports", "daily")

    scheduled_retries: list[list[str]] = []
    monkeypatch.setattr(
        NightShiftMigrate,
        "systemd_run",
        staticmethod(
            lambda args: (
                scheduled_retries.append(args) or subprocess.CompletedProcess(args, 0, "", "")
            )
        ),
    )

    with NightShiftQueue.runner_lock(night_dir, holder="a Night Shift run") as held:
        assert held is True
        deferred = NightShiftMigrate.migrate(night_dir, codex_home)
        assert deferred["ok"] is True
        assert deferred["status"] == "deferred"
        assert len(scheduled_retries) == 1
        assert scheduled_retries[0][-2:] == ["night", "migrate"]
        assert timer_path.is_file()
        assert (night_dir / "recurring" / f"{tmpl['id']}.json").is_file()
        assert not (codex_home / "automations" / "night-shift").exists()


def test_migrate_gates_timer_removal_on_scheduler_readiness_and_write_persistence(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    codex_home = Path.home() / ".ragon"
    night_dir = codex_home / "night"
    repo = tmp_path / "repo"
    repo.mkdir()
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    _mock_systemctl(monkeypatch)
    timer_path = _install_legacy_timer(NightShiftScheduler.unit_dir(), WINDOW_CUSTOM)
    tmpl = NightShiftRecurring.add(night_dir, repo, "Check lints", "weekly", "mon")

    # 1. Unready scheduler (no .scheduler.lock / scheduler.json): timer and template stay intact.
    unready = NightShiftMigrate.migrate(night_dir, codex_home)
    assert unready["ok"] is False
    assert unready["reason"] == "scheduler not ready"
    assert timer_path.is_file()
    assert (night_dir / "recurring" / f"{tmpl['id']}.json").is_file()

    # 2. Stale scheduler.json tick even with lock held: still refused.
    with _live_scheduler_standin(codex_home, fresh=False):
        stale = NightShiftMigrate.migrate(night_dir, codex_home)
        assert stale["ok"] is False
        assert timer_path.is_file()

    # 3. Write failure while scheduler is ready: timer stays intact.
    with _live_scheduler_standin(codex_home, fresh=True):
        orig_write = NightShiftAutomations.write_window
        monkeypatch.setattr(
            NightShiftAutomations,
            "write_window",
            classmethod(lambda cls, *a, **kw: (_ for _ in ()).throw(OSError("disk full"))),
        )
        failed_write = NightShiftMigrate.migrate(night_dir, codex_home)
        assert failed_write["ok"] is False
        assert timer_path.is_file()
        assert (night_dir / "recurring" / f"{tmpl['id']}.json").is_file()
        monkeypatch.setattr(NightShiftAutomations, "write_window", orig_write)


def test_migrate_cutover_drop_preserves_timer_pauses_window_and_leaves_templates_queueable(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    codex_home = Path.home() / ".ragon"
    night_dir = codex_home / "night"
    repo = tmp_path / "repo"
    repo.mkdir()
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    _mock_systemctl(monkeypatch)
    timer_path = _install_legacy_timer(NightShiftScheduler.unit_dir(), WINDOW_CUSTOM)
    tmpl = NightShiftRecurring.add(night_dir, repo, "Refresh nightly digest", "daily")

    readiness = iter([True, False])
    monkeypatch.setattr(
        NightShiftMigrate,
        "scheduler_ready",
        classmethod(lambda cls, _home, **_kwargs: next(readiness)),
    )

    result = NightShiftMigrate.migrate(night_dir, codex_home)
    assert result["ok"] is False
    assert result["status"] == "failed"
    assert timer_path.is_file()

    win = NightShiftAutomations.read_automation(codex_home, "night-shift")
    assert win is not None and win[0]["status"] == "PAUSED"
    assert (night_dir / "recurring" / f"{tmpl['id']}.json").is_file()
    assert not (night_dir / "recurring" / "migrated").exists()
    assert NightShiftAutomations.read_automation(codex_home, tmpl["id"]) is None
    assert [p.name for p in (codex_home / "automations").iterdir()] == ["night-shift"]

    queued_invocations: list[list[str]] = []

    def fake_add(args: list[str], **_kwargs: Any) -> subprocess.CompletedProcess[str]:
        queued_invocations.append(args)
        return subprocess.CompletedProcess(args, 0, "Queued 20261206-0130-a1b for repo.\n", "")

    notes = NightShiftRecurring.queue_due(
        night_dir,
        "/usr/bin/ragon",
        date(2026, 12, 6),
        run=fake_add,
    )
    assert len(queued_invocations) == 1
    assert queued_invocations[0] == ["/usr/bin/ragon", "night", "add", "Refresh nightly digest"]
    assert f"Repeating task {tmpl['id']} queued for tonight" in notes[0]


def test_migrate_rolls_back_converted_templates_on_post_cutover_write_error(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    codex_home = Path.home() / ".ragon"
    night_dir = codex_home / "night"
    repo = tmp_path / "repo"
    repo.mkdir()
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    _mock_systemctl(monkeypatch)
    timer = _install_legacy_timer(NightShiftScheduler.unit_dir(), WINDOW_CUSTOM)
    first_tmpl = NightShiftRecurring.add(night_dir, repo, "Audit cache keys", "daily")
    second_tmpl = NightShiftRecurring.add(night_dir, repo, "Prune stale logs", "weekly", "fri")

    # Corrupt second template after sorting order by forcing _write_manifest to fail once both convert.
    orig_manifest = NightShiftMigrate._write_manifest
    monkeypatch.setattr(
        NightShiftMigrate,
        "_write_manifest",
        classmethod(lambda cls, *a, **kw: (_ for _ in ()).throw(OSError("manifest disk full"))),
    )
    with _live_scheduler_standin(codex_home, fresh=True):
        failed = NightShiftMigrate.migrate(night_dir, codex_home)
    monkeypatch.setattr(NightShiftMigrate, "_write_manifest", orig_manifest)

    assert failed["ok"] is False
    assert failed["status"] == "failed"
    assert timer.is_file()
    for item in (first_tmpl, second_tmpl):
        assert (night_dir / "recurring" / f"{item['id']}.json").is_file()
        assert NightShiftAutomations.read_automation(codex_home, item["id"]) is None
    assert not (night_dir / "recurring" / "migrated").exists()


def test_migrate_preserves_queue_bytes_records_last_queued_is_idempotent_and_undoes_losslessly(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    codex_home = Path.home() / ".ragon"
    night_dir = codex_home / "night"
    tasks_dir = night_dir / "tasks"
    tasks_dir.mkdir(parents=True)
    repo = tmp_path / "repo"
    repo.mkdir()
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    _mock_systemctl(monkeypatch)

    task_file = tasks_dir / "20261205-2100-a1b.json"
    original_queue_bytes = b'{\n  "id": "20261205-2100-a1b",\n  "status": "queued"\n}\n'
    task_file.write_bytes(original_queue_bytes)

    timer_path = _install_legacy_timer(NightShiftScheduler.unit_dir(), WINDOW_CUSTOM)
    t_every = NightShiftRecurring.add(night_dir, repo, "Sync benchmarks", "every", 3, test="pytest")
    every_path = night_dir / "recurring" / f"{t_every['id']}.json"
    doc = json.loads(every_path.read_text(encoding="utf-8"))
    doc["last_queued"] = "2026-12-05"
    every_path.write_text(json.dumps(doc, indent=2) + "\n", encoding="utf-8")
    original_template_bytes = every_path.read_bytes()

    with _live_scheduler_standin(codex_home, fresh=True):
        first = NightShiftMigrate.migrate(
            night_dir,
            codex_home,
            now=datetime(2026, 12, 5, 21, 30, tzinfo=UTC),
        )
        assert first["ok"] is True
        assert first["converted_templates"] == 1
        assert not timer_path.exists()
        assert task_file.read_bytes() == original_queue_bytes

        migrated_copy = night_dir / "recurring" / "migrated" / f"{t_every['id']}.json"
        assert migrated_copy.read_bytes() == original_template_bytes
        loaded_tmpl = NightShiftAutomations.read_automation(codex_home, t_every["id"])
        assert loaded_tmpl is not None
        assert loaded_tmpl[1]["last_queued"] == "2026-12-05"
        assert loaded_tmpl[1]["anchor"] == "2026-12-08"

        # Idempotent second run changes nothing and preserves undo metadata.
        second = NightShiftMigrate.migrate(night_dir, codex_home)
        assert second["ok"] is True
        assert second["converted_templates"] == 0
        assert task_file.read_bytes() == original_queue_bytes

    undone = NightShiftMigrate.undo(night_dir, codex_home)
    assert undone["ok"] is True
    assert undone["restored_templates"] == 1
    assert undone["window"] == WINDOW_CUSTOM
    assert every_path.read_bytes() == original_template_bytes
    assert timer_path.is_file()
    assert f"{WINDOW_MARKER}{WINDOW_CUSTOM}" in timer_path.read_text(encoding="utf-8")
    assert task_file.read_bytes() == original_queue_bytes

    win_after_undo = NightShiftAutomations.read_automation(codex_home, "night-shift")
    tmpl_after_undo = NightShiftAutomations.read_automation(codex_home, t_every["id"])
    assert win_after_undo is not None and win_after_undo[0]["status"] == "PAUSED"
    assert tmpl_after_undo is not None and tmpl_after_undo[0]["status"] == "PAUSED"


def _update_migrate() -> int:
    with pytest.raises(SystemExit) as result:
        DreamferenceCLIController.run_cli(["night", "migrate", "--from-update"])
    assert isinstance(result.value.code, int)
    return result.value.code


@pytest.mark.skipif(
    sys.platform == "win32", reason="Night Shift's systemd timer migration is not for Windows"
)
def test_an_enabled_service_with_a_live_lock_is_ready(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    _mock_systemctl(monkeypatch)
    with _live_scheduler_standin(tmp_path):
        assert NightShiftMigrate.scheduler_ready(tmp_path)
        assert NightShiftMigrate.scheduler_ready(tmp_path, require_service=True)
    assert not NightShiftMigrate.scheduler_ready(tmp_path, require_service=True)


@pytest.mark.skipif(
    sys.platform == "win32", reason="Night Shift's systemd timer migration is not for Windows"
)
def test_foreground_scheduler_alone_preserves_legacy_timer(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    codex_home = Path.home() / ".ragon"
    night_dir = codex_home / "night"
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    calls = _mock_systemctl(monkeypatch, stdout="enabled", fail_verb="show")
    timer = _install_legacy_timer(NightShiftScheduler.unit_dir())
    template = NightShiftRecurring.add(night_dir, tmp_path, "Tidy imports", "daily")
    template_path = night_dir / "recurring" / f"{template['id']}.json"
    original_units = timer.read_bytes(), timer.with_suffix(".service").read_bytes()
    template_bytes = template_path.read_bytes()

    with _live_scheduler_standin(codex_home):
        assert NightShiftMigrate.scheduler_ready(codex_home), "foreground scheduler must be live"
        _update_migrate()

    assert timer.is_file(), "migration removed the enabled timer with no durable scheduler"
    assert (timer.read_bytes(), timer.with_suffix(".service").read_bytes()) == original_units
    assert template_path.read_bytes() == template_bytes
    assert ["disable", "--now", timer.name] not in calls
    assert NightShiftAutomations.window_from_automation(codex_home) is None


def test_update_migration_cuts_over_once_and_preserves_a_later_undo(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    codex_home = Path.home() / ".ragon"
    night_dir = codex_home / "night"
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    calls = _mock_systemctl(monkeypatch, stdout="enabled")
    timer = _install_legacy_timer(NightShiftScheduler.unit_dir())
    task = night_dir / "tasks" / "20261205-2100-a1b.json"
    task.parent.mkdir(parents=True)
    task.write_bytes(b'{"id":"20261205-2100-a1b","status":"queued"}\n')
    queued_bytes = task.read_bytes()
    template = NightShiftRecurring.add(night_dir, tmp_path, "Tidy imports", "daily")
    original_template = night_dir / "recurring" / f"{template['id']}.json"
    template_bytes = original_template.read_bytes()

    with _live_scheduler_standin(codex_home):
        assert _update_migrate() == 0
    assert not timer.exists()
    assert not timer.with_suffix(".service").exists()
    assert ["disable", "--now", timer.name] in calls
    assert not original_template.exists()
    saved = original_template.parent / "migrated" / original_template.name
    assert saved.read_bytes() == template_bytes
    assert task.read_bytes() == queued_bytes
    assert NightShiftAutomations.window_from_automation(codex_home) == ("ACTIVE", WINDOW_CUSTOM)
    NightShiftAutomations.write_window(codex_home, WINDOW_RETIMED, active=False)
    snapshot = {
        path: (path.read_bytes(), path.stat().st_mtime_ns)
        for path in codex_home.rglob("*")
        if path.is_file()
    }

    calls.clear()
    assert _update_migrate() == 0
    assert not calls
    assert not timer.exists()
    assert snapshot == {
        path: (path.read_bytes(), path.stat().st_mtime_ns)
        for path in codex_home.rglob("*")
        if path.is_file()
    }

    with pytest.raises(SystemExit) as undone:
        DreamferenceCLIController.run_cli(["night", "migrate", "--undo"])
    assert undone.value.code == 0
    timer_bytes = timer.read_bytes()
    calls.clear()
    assert _update_migrate() == 0
    assert not calls
    assert timer.read_bytes() == timer_bytes
    assert original_template.read_bytes() == template_bytes
    assert task.read_bytes() == queued_bytes


@pytest.mark.parametrize("runner_busy", [False, True])
def test_update_migration_retries_after_failure_or_deferral(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, runner_busy: bool
) -> None:
    codex_home = Path.home() / ".ragon"
    night_dir = codex_home / "night"
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    _mock_systemctl(monkeypatch)
    timer = _install_legacy_timer(NightShiftScheduler.unit_dir())
    template = NightShiftRecurring.add(night_dir, tmp_path, "Tidy imports", "daily")
    original = night_dir / "recurring" / f"{template['id']}.json"
    scheduled: list[list[str]] = []

    def fake_systemd_run(args: list[str]) -> subprocess.CompletedProcess[str]:
        scheduled.append(args)
        return subprocess.CompletedProcess(args, 0)

    monkeypatch.setattr(NightShiftMigrate, "systemd_run", staticmethod(fake_systemd_run))
    if runner_busy:
        with NightShiftQueue.runner_lock(night_dir, holder="test run") as held:
            assert held
            assert _update_migrate() == 0
        assert scheduled[0][-3:] == ["night", "migrate", "--from-update"]
        assert f"--setenv=CODEX_HOME={codex_home}" in scheduled[0]
    else:
        assert _update_migrate() == 1
        assert not scheduled
    assert not (night_dir / UPDATE_MIGRATION_DONE).exists()
    assert timer.is_file()
    assert original.is_file()

    with _live_scheduler_standin(codex_home):
        assert _update_migrate() == 0
    assert (night_dir / UPDATE_MIGRATION_DONE).is_file()
    assert not timer.exists()
    assert not original.exists()


def test_update_preserves_window_and_undo_from_an_unstamped_migration(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    codex_home = Path.home() / ".ragon"
    night_dir = codex_home / "night"
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    _mock_systemctl(monkeypatch, stdout="enabled")
    timer = _install_legacy_timer(NightShiftScheduler.unit_dir())
    NightShiftRecurring.add(night_dir, tmp_path, "Check lints", "daily")
    with _live_scheduler_standin(codex_home):
        assert NightShiftMigrate.migrate()["ok"]
    completed = night_dir / UPDATE_MIGRATION_DONE
    completed.unlink()  # A release before --from-update wrote only the undo manifest.
    NightShiftAutomations.write_window(codex_home, WINDOW_RETIMED, active=True)
    records = {
        file: file.read_bytes()
        for store in ("automations", "ragon-automations")
        for file in (codex_home / store).rglob("*.toml")
    }
    assert _update_migrate() == 0
    assert all(file.read_bytes() == before for file, before in records.items())

    completed.unlink()
    with pytest.raises(SystemExit) as undone:
        DreamferenceCLIController.run_cli(["night", "migrate", "--undo"])
    assert undone.value.code == 0
    original = timer.read_bytes()
    with _live_scheduler_standin(codex_home):
        assert _update_migrate() == 0
    assert timer.read_bytes() == original
    assert WINDOW_CUSTOM in original.decode()


def test_update_preserves_pre_guard_undo(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    home = Path.home() / ".ragon"
    monkeypatch.setenv("CODEX_HOME", str(home))
    calls = _mock_systemctl(monkeypatch, stdout="enabled")
    timer = _install_legacy_timer(NightShiftScheduler.unit_dir())
    service = timer.with_suffix(".service")
    original_units = timer.read_bytes(), service.read_bytes()
    NightShiftAutomations.write_window(home, WINDOW_CUSTOM, active=False)

    with _live_scheduler_standin(home):
        assert _update_migrate() == 0

    assert not calls
    assert "owner rollback or ambiguous cutover" in capsys.readouterr().out
    assert (timer.read_bytes(), service.read_bytes()) == original_units
    assert NightShiftAutomations.window_from_automation(home) == ("PAUSED", WINDOW_CUSTOM)
    assert not (home / "night" / UPDATE_MIGRATION_DONE).exists()


def test_update_query_error_leaves_legacy_units_untouched(monkeypatch: pytest.MonkeyPatch) -> None:
    home = Path.home() / ".ragon"
    monkeypatch.setenv("CODEX_HOME", str(home))
    calls = _mock_systemctl(monkeypatch, fail_verb="is-enabled")
    timer = _install_legacy_timer(NightShiftScheduler.unit_dir())
    service = timer.with_suffix(".service")
    original_units = timer.read_bytes(), service.read_bytes()

    with _live_scheduler_standin(home):
        assert _update_migrate() == 1

    assert [call for call in calls if call[0] != "show"] == [["is-enabled", timer.name]]
    assert (timer.read_bytes(), service.read_bytes()) == original_units
    assert NightShiftAutomations.window_from_automation(home) is None
    assert not (home / "night" / PENDING_CUTOVER).exists()
    assert not (home / "night" / UPDATE_MIGRATION_DONE).exists()


@pytest.mark.parametrize("fault", ["service-unlink", "reload", "reload-and-recovery"])
def test_failed_update_cutover_retries_with_original_enablement(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str], fault: str
) -> None:
    home = Path.home() / ".ragon"
    monkeypatch.setenv("CODEX_HOME", str(home))
    timer = _install_legacy_timer(NightShiftScheduler.unit_dir())
    service = timer.with_suffix(".service")
    original_units = timer.read_bytes(), service.read_bytes()
    pending = home / "night" / PENDING_CUTOVER
    completed = home / "night" / UPDATE_MIGRATION_DONE
    enabled = True
    failed = True
    calls: list[str] = []
    unlink = Path.unlink

    def fake_unlink(path: Path, missing_ok: bool = False) -> None:
        if path == service and failed and fault == "service-unlink":
            raise PermissionError("injected service removal failure")
        unlink(path, missing_ok=missing_ok)

    def fake_systemctl(args: list[str]) -> subprocess.CompletedProcess[str]:
        nonlocal enabled
        verb = args[0]
        calls.append(verb)
        if verb == "is-enabled":
            return subprocess.CompletedProcess(
                args, int(not enabled), "enabled" if enabled else "disabled", ""
            )
        if verb == "disable":
            assert pending.is_file()
            enabled = False
        elif verb == "enable":
            assert (timer.read_bytes(), service.read_bytes()) == original_units
            enabled = True
        elif failed and fault.startswith("reload"):
            if not timer.exists() or fault == "reload-and-recovery":
                return subprocess.CompletedProcess(args, 1, "", "injected reload failure")
        return subprocess.CompletedProcess(args, 0, "", "")

    monkeypatch.setattr(Path, "unlink", fake_unlink)
    _mock_systemctl_with_scheduler(monkeypatch, fake_systemctl)
    with _live_scheduler_standin(home):
        assert _update_migrate() == 1
        assert pending.is_file() and not completed.exists()
        assert (timer.read_bytes(), service.read_bytes()) == original_units
        assert NightShiftAutomations.window_from_automation(home) == ("PAUSED", WINDOW_CUSTOM)
        assert enabled == (fault != "reload-and-recovery")
        if not enabled:
            assert "legacy recovery incomplete" in capsys.readouterr().out
        failed = False
        assert _update_migrate() == 0

    assert calls.count("is-enabled") == 1
    assert not enabled and not timer.exists() and not service.exists()
    assert completed.is_file() and not pending.exists()
    assert NightShiftAutomations.window_from_automation(home) == ("ACTIVE", WINDOW_CUSTOM)


@pytest.mark.parametrize(
    ("fault", "owner_cmd", "expected"),
    [
        ("unlink", ["disable"], ("PAUSED", WINDOW_CUSTOM)),
        ("unlink", ["enable", "--window", WINDOW_RETIMED], ("ACTIVE", WINDOW_RETIMED)),
        ("disable-refused", ["enable", "--window", WINDOW_RETIMED], ("ACTIVE", WINDOW_RETIMED)),
    ],
)
def test_owner_enable_or_disable_voids_stale_cutover_journal(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    fault: str,
    owner_cmd: list[str],
    expected: tuple[str, str],
) -> None:
    home = Path.home() / ".ragon"
    monkeypatch.setenv("CODEX_HOME", str(home))
    monkeypatch.setattr("sys.platform", "linux")
    monkeypatch.setattr(NightShiftScheduler, "lingering", classmethod(lambda cls: True))
    repo = tmp_path / "repo"
    repo.mkdir()
    NightShiftRecurring.add(home / "night", repo, "Audit cache keys", "daily")
    timer = _install_legacy_timer(NightShiftScheduler.unit_dir(), WINDOW_CUSTOM)
    service = timer.with_suffix(".service")
    pending = home / "night" / PENDING_CUTOVER
    inject = True
    unlink = Path.unlink

    def fake_unlink(path: Path, missing_ok: bool = False) -> None:
        if inject and fault == "unlink" and path == service:
            raise PermissionError("injected service removal failure")
        unlink(path, missing_ok=missing_ok)

    def fake_systemctl(args: list[str]) -> subprocess.CompletedProcess[str]:
        if inject and fault == "disable-refused" and args[0] == "disable":
            return subprocess.CompletedProcess(args, 1, "", "injected disable refusal")
        return subprocess.CompletedProcess(
            args, 0, "enabled" if args[0] == "is-enabled" else "", ""
        )

    monkeypatch.setattr(Path, "unlink", fake_unlink)
    _mock_systemctl_with_scheduler(monkeypatch, fake_systemctl)
    with _live_scheduler_standin(home):
        assert _update_migrate() == 1
        assert pending.is_file()
        if fault == "disable-refused":
            assert NightShiftScheduler.disable() is False
            assert pending.is_file()
        inject = False
        with pytest.raises(SystemExit) as owner_exit:
            DreamferenceCLIController.run_cli(["night", *owner_cmd])
        assert owner_exit.value.code == 0
        assert not pending.exists() and not timer.exists() and not service.exists()
        assert NightShiftAutomations.window_from_automation(home) == expected
        assert _update_migrate() == 0
        assert NightShiftAutomations.window_from_automation(home) == expected


def test_failed_unit_restore_and_unsettled_commands_preserve_recovery_journal(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    home = Path.home() / ".ragon"
    alt = tmp_path / "alternate"
    monkeypatch.setenv("CODEX_HOME", str(home))
    monkeypatch.setattr("sys.platform", "linux")
    monkeypatch.setattr(NightShiftScheduler, "lingering", classmethod(lambda cls: True))
    unit_dir = NightShiftScheduler.unit_dir()
    timer = _install_legacy_timer(unit_dir, WINDOW_CUSTOM)
    service = timer.with_suffix(".service")
    pending = home / "night" / PENDING_CUTOVER
    fail_reload = True
    fail_restore = True
    orig_write = NightShiftAutomations.atomic_write_bytes

    def guarded_write(path: Path, payload: bytes) -> None:
        if fail_restore and path.parent == unit_dir:
            raise PermissionError("injected unit restore write failure")
        orig_write(path, payload)

    def fake_systemctl(args: list[str]) -> subprocess.CompletedProcess[str]:
        if args[0] == "is-enabled":
            return subprocess.CompletedProcess(args, 0, "enabled", "")
        if fail_reload and args[0] == "daemon-reload":
            return subprocess.CompletedProcess(args, 1, "", "injected reload failure")
        return subprocess.CompletedProcess(args, 0, "", "")

    monkeypatch.setattr(NightShiftAutomations, "atomic_write_bytes", staticmethod(guarded_write))
    _mock_systemctl_with_scheduler(monkeypatch, fake_systemctl)
    with _live_scheduler_standin(home):
        assert _update_migrate() == 1
        assert not timer.exists() and not service.exists()
        assert NightShiftAutomations.window_from_automation(home) == ("PAUSED", WINDOW_CUSTOM)
        assert pending.is_file()

        monkeypatch.setenv("CODEX_HOME", str(alt))
        assert NightShiftScheduler.enable(WINDOW_RETIMED) is True
        assert pending.is_file()

        monkeypatch.setenv("CODEX_HOME", str(home))
        fail_reload = False
        fail_restore = False
        assert _update_migrate() == 0
        assert NightShiftAutomations.window_from_automation(home) == ("ACTIVE", WINDOW_CUSTOM)
        assert not pending.exists()


def test_alternate_store_cannot_cut_over_the_users_legacy_timer(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    calls = _mock_systemctl(monkeypatch, stdout="enabled")
    default_store = Path.home() / ".ragon"
    alternate_store = tmp_path / "alternate"
    monkeypatch.setenv("CODEX_HOME", str(alternate_store))
    timer = _install_legacy_timer(NightShiftScheduler.unit_dir())
    with (
        NightShiftQueue.runner_lock(default_store / "night") as held,
        _live_scheduler_standin(alternate_store),
    ):
        assert held and _update_migrate() == 1
    assert timer.is_file()
    assert not calls
    assert not (alternate_store / "night" / UPDATE_MIGRATION_DONE).exists()


def test_cutover_and_undo_hold_the_runner_and_user_unit_locks(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    codex_home = Path.home() / ".ragon"
    night_dir = codex_home / "night"
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    unit_dir = NightShiftScheduler.unit_dir()
    timer = _install_legacy_timer(unit_dir)
    checked = []

    def check_locks(args: list[str]) -> subprocess.CompletedProcess[str]:
        if args[0] in ("disable", "enable"):
            checked.append(args[0])
            assert NightShiftQueue.runner_active(night_dir)
            with (
                (unit_dir / ".ragon-night.lock").open("a", encoding="utf-8") as unit_lock,
                pytest.raises(BlockingIOError),
            ):
                FileLock.lock(unit_lock, wait=False)
        return subprocess.CompletedProcess(args, 0, "enabled", "")

    _mock_systemctl_with_scheduler(monkeypatch, check_locks)
    with _live_scheduler_standin(codex_home):
        assert _update_migrate() == 0
    assert not timer.exists()
    assert NightShiftMigrate.undo()["ok"]
    assert timer.is_file()
    assert checked == ["disable", "enable"]
    assert not NightShiftQueue.runner_active(night_dir)


def test_refused_retry_keeps_legacy_schedule_and_reports_no_registration(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    codex_home = Path.home() / ".ragon"
    night_dir = codex_home / "night"
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    timer = _install_legacy_timer(NightShiftScheduler.unit_dir())
    monkeypatch.setattr(
        NightShiftMigrate,
        "systemd_run",
        staticmethod(lambda args: subprocess.CompletedProcess(args, 1, "", "manager refused")),
    )
    with NightShiftQueue.runner_lock(night_dir) as held:
        assert held and _update_migrate() == 1
    assert "no retry was scheduled: manager refused" in capsys.readouterr().out
    assert timer.is_file()
    assert not (night_dir / UPDATE_MIGRATION_DONE).exists()


@pytest.mark.xfail(
    strict=True,
    reason="bug #6901: a missing launcher leaves no reason in the scheduled run record",
)
def test_a_scheduled_night_records_why_it_could_not_start(tmp_path: Path) -> None:
    home = tmp_path / "home"
    home.mkdir()
    codex_home = home / ".ragon"
    NightShiftAutomations.write_window(codex_home, WINDOW_CUSTOM, active=True)
    run_id = "run-missing-launcher"
    record_path = codex_home / "ragon-automations" / "night-shift" / "runs" / f"{run_id}.json"
    record_path.parent.mkdir(parents=True, exist_ok=True)
    record_path.write_text(
        json.dumps({"run_id": run_id, "automation_id": "night-shift", "state": "starting"}),
        encoding="utf-8",
    )
    env = {
        "HOME": str(home),
        "USERPROFILE": str(home),
        "CODEX_HOME": str(codex_home),
        "RAGON_AUTOMATION_ID": "night-shift",
        "RAGON_AUTOMATION_RUN_ID": run_id,
    }
    for key in ("PATH", "SYSTEMROOT", "WINDIR"):
        if key in os.environ:
            env[key] = os.environ[key]

    result = subprocess.run(
        [
            sys.executable,
            "-c",
            "from dreamference.night_shift import NightShiftRunner; "
            "raise SystemExit(NightShiftRunner.run(minutes=1))",
        ],
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    assert result.returncode == 1, (result.stdout, result.stderr)
    assert "ragon is not built" in result.stdout, (result.stdout, result.stderr)

    record = json.loads(record_path.read_text(encoding="utf-8"))
    assert record["state"] in {"failed", "skipped"} and "ragon is not built" in (
        record.get("error") or record.get("skip_reason") or ""
    ), record


def test_night_runner_writes_per_task_run_records_linked_to_task_ids(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    codex_home = tmp_path / "ragon-home"
    night_dir = codex_home / "night"
    tasks_dir = night_dir / "tasks"
    tasks_dir.mkdir(parents=True)
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    monkeypatch.setenv("RAGON_AUTOMATION_ID", "night-shift")
    monkeypatch.setenv("RAGON_AUTOMATION_RUN_ID", "run-win-dec05")
    monkeypatch.setenv("RAGON_AUTOMATION_SCHEDULED_MS", "1796432400000")

    NightShiftAutomations.write_window(codex_home, WINDOW_CUSTOM, active=True)
    win_run_path = codex_home / "ragon-automations" / "night-shift" / "runs" / "run-win-dec05.json"
    win_run_path.parent.mkdir(parents=True, exist_ok=True)
    win_run_path.write_text(
        json.dumps(
            {
                "run_id": "run-win-dec05",
                "automation_id": "night-shift",
                "scheduled_at_ms": 1796432400000,
                "started_at_ms": 1796432400000,
                "state": "starting",
                "findings": False,
                "read": False,
                "archived": False,
                "pinned": False,
            }
        ),
        encoding="utf-8",
    )

    task_id = "20261205-2200-f01"
    (tasks_dir / f"{task_id}.json").write_text(
        json.dumps(
            {
                "id": task_id,
                "repo": str(tmp_path / "repo"),
                "base": "deadbeef12345678",
                "branch": f"night/{task_id}",
                "task": "Add unit test",
                "status": "queued",
                "history": [{"at": "2026-12-05T22:00:00+00:00", "status": "queued"}],
            }
        ),
        encoding="utf-8",
    )

    def fake_schedule(
        cls_or_night_dir: Path,
        local_tasks: list[dict[str, Any]],
        *_args: Any,
        **_kwargs: Any,
    ) -> None:
        for item in local_tasks:
            NightShiftQueue.transition(
                cls_or_night_dir,
                item["id"],
                "done",
                session="thread-abc-123",
                result={
                    "branch": f"night/{item['id']}",
                    "diff_stat": " 1 file changed, 5 insertions(+)",
                    "last_message": "Added unit test.",
                },
            )

    monkeypatch.setattr(NightShiftRunner, "wait_for_idle", classmethod(lambda cls, *a, **k: None))
    monkeypatch.setattr(NightShiftRunner, "host_refusal", classmethod(lambda cls, *a, **k: None))
    monkeypatch.setattr(
        NightShiftRunner,
        "lanes",
        classmethod(
            lambda cls, host, settings: (
                [
                    {
                        "name": "local",
                        "node": None,
                        "host": host,
                        "kv_pool": 0,
                        "parallel": 1,
                        "budget": None,
                    }
                ],
                [],
            )
        ),
    )
    monkeypatch.setattr(NightShiftRunner, "refresh_indexes", classmethod(lambda cls, *a, **k: None))
    monkeypatch.setattr(NightShiftRunner, "schedule", staticmethod(fake_schedule))

    rc = NightShiftRunner.run(
        minutes=5.0,
        night_dir=night_dir,
        ragon_bin="/bin/true",
        vllm_host="http://127.0.0.1:8000",
        settings=NightShiftSettings({"compaction_audit": False, "autofill": False}),
    )
    assert rc == 0

    task_run_file = (
        codex_home / "ragon-automations" / "night-shift" / "runs" / f"night-{task_id}.json"
    )
    assert task_run_file.is_file()
    task_run = json.loads(task_run_file.read_text(encoding="utf-8"))
    assert task_run["automation_id"] == "night-shift"
    assert task_run["night_task_id"] == task_id
    assert task_run["state"] == "done"
    assert task_run["sandbox"] == "workspace-write"
    assert task_run["branch"] == f"night/{task_id}"
    assert task_run["thread_id"] == "thread-abc-123"
    assert task_run["findings"] is True
    assert task_run["archived"] is False

    settled_win = json.loads(win_run_path.read_text(encoding="utf-8"))
    assert settled_win["state"] == "done"
    assert settled_win["archived"] is True
    assert settled_win["findings"] is False
    assert (
        tomllib.loads(
            (codex_home / "automations" / "night-shift" / "automation.toml").read_text(
                encoding="utf-8"
            )
        )["status"]
        == "ACTIVE"
    )


@pytest.mark.skipif(
    not hasattr(os, "major"),
    reason="Linux /proc/locks major:minor device keys are unavailable on Windows",
)
def test_a_held_lock_missing_from_one_read_of_proc_locks_still_counts(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    # /proc/locks comes a page at a time: while other processes lock and unlock, one read can skip
    # a held lock (under -n 6 the stand-in scheduler then looked "not ready" now and then).
    lock = tmp_path / ".scheduler.lock"
    lock.write_text("", encoding="utf-8")
    st = lock.stat()
    held = f"1: FLOCK  ADVISORY  WRITE 4242 {os.major(st.st_dev):02x}:{os.minor(st.st_dev):02x}:{st.st_ino} 0 EOF\n"
    other = "2: FLOCK  ADVISORY  WRITE 4243 00:00:1 0 EOF\n"
    reads: list[str] = []
    read_text = Path.read_text

    def fake_read_text(path: Path, *args: Any, **kwargs: Any) -> str:
        if str(path) == "/proc/locks":
            return reads.pop(0)
        if str(path).startswith("/proc/self/fdinfo/"):
            return ""  # Exercise stat fallback regardless of the host filesystem.
        return read_text(path, *args, **kwargs)

    monkeypatch.setattr(Path, "read_text", fake_read_text)
    reads[:] = [other, other + held]
    assert NightShiftMigrate.lock_held(lock)
    assert not reads
    reads[:] = [other] * PROC_LOCKS_READS
    assert not NightShiftMigrate.lock_held(lock)
    assert not reads


def test_a_run_log_line_that_is_not_an_object_is_skipped(tmp_path):
    log = tmp_path / "t.jsonl"
    log.write_text(
        '["thread.started"]\n"thread.started"\n{"type": "thread.started", "thread_id": "abc"}\n',
        encoding="utf-8",
    )
    assert NightShiftAutomations._thread_id_from_jsonl(log) == "abc"


@pytest.mark.parametrize(
    ("table", "argv", "expected", "attempts"),
    [
        ({}, [], "01:00-07:00", BEST_OF_THREE),
        ({"window": "01:00-07:00"}, [], "01:00-07:00", BEST_OF_THREE),
        ({"window": "20:00-08:00"}, [], "20:00-08:00", BEST_OF_THREE),
        ({"window": WINDOW_CUSTOM, "best_of": 1}, [], WINDOW_CUSTOM, 1),
        ({"window": WINDOW_CUSTOM}, ["--window", WINDOW_RETIMED], WINDOW_RETIMED, BEST_OF_THREE),
    ],
)
def test_enable_persists_the_effective_automation_window_and_keeps_best_of(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    table: dict[str, Any],
    argv: list[str],
    expected: str,
    attempts: int,
) -> None:
    from dreamference.night_shift import NightShiftBestOfN

    def _read_night(_path: Path | None = None, section: str = "night") -> dict[str, Any]:
        return dict(table) if section == "night" else {}

    home = tmp_path / "store"
    monkeypatch.setattr(NightShiftAutomations, "codex_home", staticmethod(lambda: home))
    monkeypatch.setattr(NightShiftSettings, "read_table", staticmethod(_read_night))
    _mock_systemctl(monkeypatch)
    monkeypatch.setattr(NightShiftScheduler, "lingering", staticmethod(lambda: True))
    with pytest.raises(SystemExit) as result:
        DreamferenceCLIController.run_cli(["night", "enable", *argv])
    assert result.value.code == 0
    loaded = NightShiftAutomations.read_automation(home, "night-shift")
    assert loaded is not None
    file_doc, sidecar = loaded
    rrule, end = NightShiftAutomations.window_rrule(expected)
    assert (file_doc["rrule"], sidecar["window_end"]) == (rrule, end)
    assert NightShiftBestOfN.attempts_for({}, NightShiftSettings()) == attempts
    assert NightShiftSettings({}).window == "01:00-07:00"


def test_invalid_window_files_are_refused_before_any_replacement(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from dreamference.night_shift.night_shift_automations import MAX_AUTOMATION_BYTES

    sc = tmp_path / "ragon-automations/night-shift/ragon.toml"
    sc.parent.mkdir(parents=True)
    original = b"#" * (MAX_AUTOMATION_BYTES + 1)
    sc.write_bytes(original)
    with pytest.raises(ValueError, match="too large"):
        NightShiftAutomations.write_window(tmp_path, WINDOW_CUSTOM, active=True)
    assert sc.read_bytes() == original
    assert not (tmp_path / "automations/night-shift/automation.toml").exists()

    monkeypatch.setattr("secrets.token_hex", lambda _: "fixed")
    target = tmp_path / "window"
    temp = tmp_path / f".window.{os.getpid()}.fixed.tmp"
    temp.write_bytes(b"existing")
    with pytest.raises(FileExistsError):
        NightShiftAutomations.atomic_write_bytes(target, b"new")
    assert temp.read_bytes() == b"existing"
    assert not target.exists()


@pytest.mark.skipif(not hasattr(os, "mkfifo"), reason="needs POSIX FIFOs")
@pytest.mark.parametrize("which", ["sidecar", "definition"])
@pytest.mark.parametrize("kind", ["symlink", "fifo"])
def test_window_definition_files_must_be_regular_and_are_never_followed(
    tmp_path: Path, which: str, kind: str
) -> None:
    sc = tmp_path / "ragon-automations/night-shift/ragon.toml"
    toml = tmp_path / "automations/night-shift/automation.toml"
    path = sc if which == "sidecar" else toml
    path.parent.mkdir(parents=True)
    victim = tmp_path / "victim.toml"
    victim.write_bytes(b'name = "keep"\n')
    if kind == "symlink":
        path.symlink_to(victim)
    else:
        os.mkfifo(path)
    with pytest.raises((ValueError, OSError)):
        NightShiftAutomations.write_window(tmp_path, WINDOW_CUSTOM, active=True)
    assert victim.read_bytes() == b'name = "keep"\n'
    assert path.is_symlink() == (kind == "symlink")
    other = toml if which == "sidecar" else sc
    assert not other.exists()
    assert not list(tmp_path.rglob("*.tmp"))


@pytest.mark.skipif(not hasattr(os, "mkfifo"), reason="needs POSIX FIFOs")
@pytest.mark.parametrize("kind", ["symlink", "fifo", "fifo-with-reader"])
def test_the_store_lock_must_be_a_regular_file_and_is_never_followed(
    tmp_path: Path, kind: str
) -> None:
    root = tmp_path / "ragon-automations"
    root.mkdir()
    lock = root / ".lock"
    victim = tmp_path / "victim"
    victim.write_bytes(b"keep")
    reader = None
    if kind == "symlink":
        lock.symlink_to(victim)
    else:
        os.mkfifo(lock)
    if kind == "fifo-with-reader":
        reader = os.open(lock, os.O_RDONLY | os.O_NONBLOCK)
    try:
        with pytest.raises((ValueError, OSError)):
            NightShiftAutomations.write_window(tmp_path, WINDOW_CUSTOM, active=True)
    finally:
        if reader is not None:
            os.close(reader)
    assert victim.read_bytes() == b"keep"
    assert not (tmp_path / "automations/night-shift/automation.toml").exists()
    assert not (tmp_path / "ragon-automations/night-shift/ragon.toml").exists()


@pytest.mark.skipif(not hasattr(os, "mkfifo"), reason="needs POSIX FIFOs")
def test_an_oversized_or_non_regular_timer_marker_yields_no_window(tmp_path: Path) -> None:
    from dreamference.night_shift.night_shift_automations import MAX_AUTOMATION_BYTES

    big = tmp_path / "big.timer"
    big.write_bytes(b"#" * (MAX_AUTOMATION_BYTES + 1))
    assert NightShiftAutomations._read_timer_marker(big) is None
    binary = tmp_path / "binary.timer"
    binary.write_bytes(b"\xff\xfe\x00")
    assert NightShiftAutomations._read_timer_marker(binary) is None
    link = tmp_path / "link.timer"
    link.symlink_to(binary)
    assert NightShiftAutomations._read_timer_marker(link) is None


@pytest.mark.skipif(not hasattr(os, "O_PATH"), reason="requires Linux procfs lock identity")
def test_lock_held_uses_mountinfo_device_on_btrfs_subvolume(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    lock = tmp_path / "scheduler.lock"
    lock.touch()
    metadata = lock.stat()
    minor = os.minor(metadata.st_dev) ^ 1
    original_read = Path.read_text
    lock_line = f"1: FLOCK ADVISORY WRITE 1234 00:{minor:02x}:{metadata.st_ino} 0 EOF\n"

    def read_proc(path: Path, *args: Any, **kwargs: Any) -> str:
        value = str(path)
        if value == "/proc/locks":
            return lock_line
        if value.startswith("/proc/self/fdinfo/"):
            return "mnt_id:\t62\n"
        if value == "/proc/self/mountinfo":
            return f"62 1 0:{minor} / /mount rw - btrfs none rw\n"
        return original_read(path, *args, **kwargs)

    monkeypatch.setattr(Path, "read_text", read_proc)
    assert NightShiftMigrate.lock_held(lock)
    lock_line = f"1: FLOCK ADVISORY WRITE 1234 00:{minor ^ 2:02x}:{metadata.st_ino} 0 EOF\n"
    assert not NightShiftMigrate.lock_held(lock)


def _defer_at(wall: datetime, monkeypatch: pytest.MonkeyPatch) -> int:
    """The delay `migrate` schedules when a run holds `runner.lock` at local time `wall`."""
    codex_home = Path.home() / ".ragon"
    night_dir = codex_home / "night"
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    _install_legacy_timer(NightShiftScheduler.unit_dir(), WINDOW_CUSTOM)

    class FrozenDatetime(datetime):
        @classmethod
        def now(cls, tz=None):
            return wall

    monkeypatch.setattr("dreamference.night_shift.night_shift_migrate.datetime", FrozenDatetime)
    monkeypatch.setattr(
        NightShiftMigrate,
        "systemd_run",
        staticmethod(lambda args: subprocess.CompletedProcess(args, 0, "", "")),
    )
    with NightShiftQueue.runner_lock(night_dir, holder="a Night Shift run") as held:
        assert held
        return NightShiftMigrate.migrate(night_dir, codex_home)["retry_after_s"]


def test_retry_during_post_window_wrapup_polls_in_one_minute_not_next_day(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    # 30 seconds after WINDOW_CUSTOM closed; the run still holds the lock while it wraps up.
    assert _defer_at(datetime(2027, 1, 5, 6, 45, 30), monkeypatch) == 60


@pytest.mark.parametrize(
    ("wall", "delay_s"),
    [
        (datetime(2027, 1, 5, 6, 44, 30), 90),
        (datetime(2027, 1, 5, 8, 45, 0), 22 * 3600 + 60),
    ],
)
def test_retry_outside_the_wrapup_waits_for_the_next_window_end(
    wall: datetime, delay_s: int, monkeypatch: pytest.MonkeyPatch
) -> None:
    assert _defer_at(wall, monkeypatch) == delay_s
