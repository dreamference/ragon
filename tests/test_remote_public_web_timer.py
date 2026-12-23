"""PublicWebTimer: the three units, the install steps and the state word."""

import subprocess

import pytest

from dreamference.remote.remote_public_web_timer import (
    ALERT_UNIT,
    SERVICE_UNIT,
    TIMER_UNIT,
    PublicWebTimer,
)

pytestmark = pytest.mark.usefixtures("systemd_page")


def test_units_wire_service_alert_and_timer():
    units = PublicWebTimer.units()
    assert set(units) == {SERVICE_UNIT, ALERT_UNIT, TIMER_UNIT}
    assert f"OnFailure={ALERT_UNIT}" in units[SERVICE_UNIT]
    assert "ragon-admin web public renew" in units[SERVICE_UNIT]
    assert "OnCalendar=*-*-* 00/6:41:00 UTC" in units[TIMER_UNIT]
    assert "Persistent=true" in units[TIMER_UNIT]
    assert SERVICE_UNIT in units[ALERT_UNIT]


def test_install_writes_units_and_enables_timer(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("USERPROFILE", str(tmp_path))  # what `~` follows on Windows
    calls = []

    def run(argv):
        calls.append(argv)
        return subprocess.CompletedProcess(argv, 0, "", "")

    monkeypatch.setattr(PublicWebTimer, "_run", staticmethod(run))
    assert PublicWebTimer.install() is True
    folder = tmp_path / ".config" / "systemd" / "user"
    assert sorted(p.name for p in folder.iterdir()) == sorted(PublicWebTimer.units())
    assert calls == [
        ["systemctl", "--user", "daemon-reload"],
        ["systemctl", "--user", "enable", "--now", TIMER_UNIT],
    ]


def test_install_false_and_stops_when_systemd_refuses(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("USERPROFILE", str(tmp_path))  # what `~` follows on Windows
    calls = []

    def run(argv):
        calls.append(argv)
        return subprocess.CompletedProcess(argv, 1, "", "no")

    monkeypatch.setattr(PublicWebTimer, "_run", staticmethod(run))
    assert PublicWebTimer.install() is False
    assert len(calls) == 1


def test_run_turns_a_missing_systemctl_into_127(monkeypatch):
    def boom(*_a, **_k):
        raise FileNotFoundError("systemctl")

    monkeypatch.setattr(subprocess, "run", boom)
    result = PublicWebTimer._run(["systemctl"])
    assert result.returncode == 127
    assert "systemctl" in result.stderr


def test_state_word_and_unknown(monkeypatch):
    out = {"v": "active\n"}
    monkeypatch.setattr(
        PublicWebTimer,
        "_run",
        staticmethod(lambda argv: subprocess.CompletedProcess(argv, 0, out["v"], "")),
    )
    assert PublicWebTimer.state() == "active"
    out["v"] = ""
    assert PublicWebTimer.state() == "unknown"
