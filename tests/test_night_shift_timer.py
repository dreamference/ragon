"""The Night Shift timer: what `enable` warns about, whether systemd lingers, and what `status` says.

No test here runs systemctl or loginctl: both are replaced, and HOME is a throwaway directory.
"""

import json
import subprocess
from datetime import UTC, datetime

import pytest

from dreamference.night_shift import NightShiftAutomations, NightShiftScheduler
from dreamference.night_shift.night_shift_queue import NightShiftQueue


def _systemctl(monkeypatch, stdout: str = "") -> list:
    commands: list = []

    def systemctl(args):
        commands.append(args)
        return subprocess.CompletedProcess(args, 0, stdout, "")

    monkeypatch.setattr(NightShiftScheduler, "systemctl", staticmethod(systemctl))
    return commands


def test_enable_without_lingering_warns_that_the_timer_needs_a_login(monkeypatch, capsys):
    _systemctl(monkeypatch)
    monkeypatch.setattr(NightShiftScheduler, "lingering", classmethod(lambda cls: False))
    # Night Shift is still enabled: the warning says how to make it fire after logout.
    assert NightShiftScheduler.enable("01:30-06:15")
    out = capsys.readouterr().out
    assert "Automation scheduler is not running" in out
    assert "Lingering is off" in out and "sudo loginctl enable-linger" in out
    codex_home = NightShiftAutomations.codex_home()
    assert (codex_home / "automations" / "night-shift" / "automation.toml").is_file()


def test_lingering_is_on_only_when_loginctl_says_yes(monkeypatch):
    answers = iter(["yes\n", "no\n", ""])
    seen = []

    def loginctl(args, **kwargs):
        seen.append(args)
        return subprocess.CompletedProcess(args, 0, next(answers), "")

    monkeypatch.setattr(subprocess, "run", loginctl)
    assert [NightShiftScheduler.lingering() for _ in range(3)] == [True, False, False]
    assert all(args[:2] == ["loginctl", "show-user"] for args in seen)


def test_lingering_is_off_when_loginctl_cannot_answer(monkeypatch):
    for error in (FileNotFoundError("loginctl"), subprocess.TimeoutExpired("loginctl", 10)):

        def loginctl(args, error=error, **kwargs):
            raise error

        monkeypatch.setattr(subprocess, "run", loginctl)
        assert NightShiftScheduler.lingering() is False


def test_status_shows_the_next_run_a_run_in_progress_and_each_repositorys_queue(monkeypatch):
    _systemctl(monkeypatch)
    monkeypatch.setattr(NightShiftScheduler, "lingering", classmethod(lambda cls: True))
    assert NightShiftScheduler.enable("01:30-06:15")
    codex_home = NightShiftAutomations.codex_home()
    due_ms = int(datetime(2020, 10, 30, 1, 30, tzinfo=UTC).timestamp() * 1000)
    (codex_home / "ragon-automations" / "scheduler.json").write_text(
        json.dumps({"last_tick_ms": due_ms - 1000, "next_due_ms": {"night-shift": due_ms}}),
        encoding="utf-8",
    )
    monkeypatch.setattr(NightShiftQueue, "runner_active", classmethod(lambda cls: True))
    tasks = [
        {"repo": "/src/app", "status": "queued"},
        {"repo": "/src/app", "status": "done"},
        {"repo": "/src/app", "status": "queued"},
        {"repo": "/src/lib", "status": "failed"},
        {},
    ]
    monkeypatch.setattr(NightShiftQueue, "tasks", classmethod(lambda cls, night_dir: tasks))
    assert NightShiftScheduler.status().splitlines() == [
        "Timer: enabled, window 01:30-06:15",
        "Next: Fri 2020-10-30 01:30:00 UTC",
        "A night run is in progress.",
        "/src/app: 1 done, 2 queued",
        "/src/lib: 1 failed",
        "?: 1 ?",
    ]


def test_status_without_a_timer_says_how_to_enable_it_and_that_the_queue_is_empty(monkeypatch):
    commands = _systemctl(monkeypatch)
    monkeypatch.setattr(NightShiftQueue, "runner_active", classmethod(lambda cls: False))
    monkeypatch.setattr(NightShiftQueue, "tasks", classmethod(lambda cls, night_dir: []))
    assert NightShiftScheduler.status().splitlines() == [
        "Timer: not enabled (ragon-admin night enable --window 01:00-07:00)",
        "Queue: empty",
    ]
    # Without a timer there is no next run to ask systemd for.
    assert commands == []


def test_status_json_cli_rejects_json_by_default(monkeypatch, capsys):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    monkeypatch.delenv("RAGON_NIGHT_STATUS_JSON", raising=False)
    with pytest.raises(SystemExit) as exc:
        DreamferenceCLIController.run_cli(["night", "status", "--json"])
    assert exc.value.code == 2
    output = capsys.readouterr()
    assert output.out == ""
    assert "unrecognized arguments: --json" in output.err


def test_status_json_reports_timer_on_and_off_and_cli_emits_it(monkeypatch, capsys):
    import sys

    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    monkeypatch.setenv("RAGON_NIGHT_STATUS_JSON", "1")
    _systemctl(monkeypatch)
    monkeypatch.setattr(NightShiftScheduler, "lingering", classmethod(lambda cls: True))
    monkeypatch.setattr(NightShiftQueue, "runner_active", classmethod(lambda cls: False))
    monkeypatch.setattr(NightShiftQueue, "tasks", classmethod(lambda cls, night_dir: []))

    assert NightShiftScheduler.status_json() == {
        "timer": "off",
        "window": None,
        "running": False,
        "queue": {},
    }

    assert NightShiftScheduler.enable("01:30-06:15")
    capsys.readouterr()
    try:
        DreamferenceCLIController.run_cli(["night", "status", "--json"])
    except SystemExit as exc:
        assert exc.code == 0
    assert json.loads(capsys.readouterr().out) == {
        "timer": "on",
        "window": "01:30-06:15",
        "running": False,
        "queue": {},
    }

    assert NightShiftScheduler.disable()
    capsys.readouterr()
    try:
        DreamferenceCLIController.run_cli(["night", "status", "--json"])
    except SystemExit as exc:
        assert exc.code == 0
    assert json.loads(capsys.readouterr().out) == {
        "timer": "off",
        "window": None,
        "running": False,
        "queue": {},
    }

    monkeypatch.setattr(sys, "platform", "darwin")
    assert NightShiftScheduler.status_json()["timer"] == "unsupported"
