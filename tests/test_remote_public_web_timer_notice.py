"""PublicWebTimer unit files and systemd calls; PublicWebNotice outbox call (no systemd, no monitor)."""

import subprocess

import pytest

from dreamference.remote import remote_public_web_timer as timer_mod
from dreamference.remote.remote_public_web_notice import TEXT_LIMIT, PublicWebNotice
from dreamference.remote.remote_public_web_timer import (
    ALERT_UNIT,
    SERVICE_UNIT,
    TIMER_UNIT,
    PublicWebTimer,
)

pytestmark = pytest.mark.usefixtures("systemd_page")


def _done(argv, code=0, out=""):
    return subprocess.CompletedProcess(argv, code, out, "")


def test_unit_dir_follows_home_at_call_time(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("USERPROFILE", str(tmp_path))
    assert PublicWebTimer.unit_dir() == tmp_path / ".config" / "systemd" / "user"


def test_units_wire_the_alert_and_the_six_hour_timer():
    units = PublicWebTimer.units()
    assert set(units) == {SERVICE_UNIT, ALERT_UNIT, TIMER_UNIT}
    assert f"OnFailure={ALERT_UNIT}" in units[SERVICE_UNIT]
    assert "web public renew" in units[SERVICE_UNIT]
    assert "owner-notify" in units[ALERT_UNIT] and SERVICE_UNIT in units[ALERT_UNIT]
    assert "OnCalendar=*-*-* 00/6:41:00 UTC" in units[TIMER_UNIT]
    assert "WantedBy=timers.target" in units[TIMER_UNIT]
    assert all(text.startswith(timer_mod.HEADER) for text in units.values())


def test_install_writes_units_then_enables_the_timer(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    calls = []
    monkeypatch.setattr(
        PublicWebTimer, "_run", staticmethod(lambda argv: calls.append(argv) or _done(argv))
    )
    assert PublicWebTimer.install() is True
    folder = PublicWebTimer.unit_dir()
    assert sorted(p.name for p in folder.iterdir()) == sorted(
        [SERVICE_UNIT, ALERT_UNIT, TIMER_UNIT]
    )
    assert calls == [
        ["systemctl", "--user", "daemon-reload"],
        ["systemctl", "--user", "enable", "--now", TIMER_UNIT],
    ]


def test_install_reports_a_failing_systemctl_and_stops_after_it(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    calls = []
    monkeypatch.setattr(
        PublicWebTimer, "_run", staticmethod(lambda argv: calls.append(argv) or _done(argv, 1))
    )
    assert PublicWebTimer.install() is False
    assert len(calls) == 1


def test_run_turns_a_missing_systemctl_into_127(monkeypatch):
    def boom(*a, **k):
        raise FileNotFoundError("systemctl")

    monkeypatch.setattr(timer_mod.subprocess, "run", boom)
    result = PublicWebTimer._run(["systemctl"])
    assert result.returncode == 127 and "systemctl" in result.stderr


def test_state_is_the_word_or_unknown(monkeypatch):
    for out, want in (("active\n", "active"), ("", "unknown")):
        monkeypatch.setattr(
            PublicWebTimer, "_run", staticmethod(lambda argv, o=out: _done(argv, 3, o))
        )
        assert PublicWebTimer.state() == want


def test_notice_is_not_sent_without_the_monitor(tmp_path):
    calls = []
    notice = PublicWebNotice(tmp_path / "missing", run=lambda *a, **k: calls.append(a))
    assert notice.send("x") is False and calls == []


def test_notice_calls_the_monitor_with_the_text_cut_to_the_limit(tmp_path):
    monitor = tmp_path / "monitor"
    monitor.write_text("#!/bin/sh\n")
    seen = []

    def run(argv, **kwargs):
        seen.append(argv)
        return _done(argv, 0)

    assert PublicWebNotice(monitor, run=run).send("a" * (TEXT_LIMIT + 50)) is True
    assert seen[0][:3] == [str(monitor), "notice-add", "--text"] and len(seen[0][3]) == TEXT_LIMIT


def test_notice_is_false_when_the_monitor_refuses_or_fails_to_run(tmp_path):
    monitor = tmp_path / "monitor"
    monitor.write_text("")
    assert PublicWebNotice(monitor, run=lambda argv, **k: _done(argv, 2)).send("x") is False

    def boom(argv, **k):
        raise subprocess.TimeoutExpired(argv, 1)

    assert PublicWebNotice(monitor, run=boom).send("x") is False
