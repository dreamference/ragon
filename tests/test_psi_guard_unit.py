"""The `ragon-psi-guard` user unit: started with the server, stopped with it; systemd mocked."""

import subprocess

from dreamference.vllm_server import psi_guard_unit, psi_watchdog
from dreamference.vllm_server.psi_guard_unit import PSI_GUARD_UNIT, PsiGuardUnit
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager


def _record(monkeypatch, returncode=0):
    calls = []

    def run(cmd, **kwargs):
        calls.append(list(cmd))
        return subprocess.CompletedProcess(cmd, returncode)

    monkeypatch.setattr(psi_guard_unit.subprocess, "run", run)
    return calls


def _home(monkeypatch, tmp_path):
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("USERPROFILE", str(tmp_path))  # what `~` follows on Windows
    return tmp_path / ".config/systemd/user" / f"{PSI_GUARD_UNIT}.service"


def test_start_writes_and_enables_a_boot_unit(monkeypatch, tmp_path):
    unit = _home(monkeypatch, tmp_path)
    calls = _record(monkeypatch)
    assert PsiGuardUnit.start("c1") is True
    text = unit.read_text()
    assert "WantedBy=default.target" in text
    assert " -u -m dreamference.vllm_server.psi_watchdog c1" in text
    assert "Restart=on-failure" in text
    assert "\nKillMode=mixed\n" in text  # A stop leaves a running `docker kill` alone.
    assert calls[0] == ["systemctl", "--user", "stop", PSI_GUARD_UNIT]
    assert ["systemctl", "--user", "enable", PSI_GUARD_UNIT] in calls
    assert calls[-1] == ["systemctl", "--user", "start", PSI_GUARD_UNIT]
    assert not any(c[0] == "systemd-run" for c in calls)


def test_stop_disables_and_removes_the_unit_file(monkeypatch, tmp_path):
    unit = _home(monkeypatch, tmp_path)
    calls = _record(monkeypatch)
    PsiGuardUnit.start("c1")
    calls.clear()
    PsiGuardUnit.stop()
    assert not unit.exists()
    assert ["systemctl", "--user", "disable", PSI_GUARD_UNIT] in calls


def test_start_replaces_a_stale_unit_of_another_container(monkeypatch, tmp_path):
    unit = _home(monkeypatch, tmp_path)
    _record(monkeypatch)
    PsiGuardUnit.start("old")
    PsiGuardUnit.start("new")
    assert "psi_watchdog new" in unit.read_text()


def test_start_reports_a_failed_systemctl(monkeypatch, tmp_path):
    _home(monkeypatch, tmp_path)
    _record(monkeypatch, returncode=1)
    assert PsiGuardUnit.start("c1") is False


def test_start_survives_a_missing_systemd(monkeypatch, tmp_path):
    _home(monkeypatch, tmp_path)

    def boom(*a, **k):
        raise FileNotFoundError

    monkeypatch.setattr(psi_guard_unit.subprocess, "run", boom)
    assert PsiGuardUnit.start("c1") is False
    PsiGuardUnit.stop()


def test_server_stop_stops_the_unit(monkeypatch, tmp_path):
    _home(monkeypatch, tmp_path)
    calls = _record(monkeypatch)
    monkeypatch.setattr(
        "dreamference.vllm_server.model_gate.ModelGate.stop", classmethod(lambda c, p: None)
    )
    VLLMServerManager().stop_server(18001)
    assert ["systemctl", "--user", "stop", PSI_GUARD_UNIT] in calls


def test_main_needs_exactly_one_container():
    assert psi_watchdog.main([]) == 2
