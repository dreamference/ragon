"""The `ragon-psi-guard` user unit: started with the server, stopped with it; systemd mocked."""

import subprocess
import sys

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


def test_start_installs_an_enabled_boot_unit_with_the_same_argv(monkeypatch, tmp_path):
    monkeypatch.setenv("HOME", str(tmp_path))
    calls = _record(monkeypatch)
    assert PsiGuardUnit.start("c1") is True
    assert calls[0] == ["systemctl", "--user", "stop", PSI_GUARD_UNIT]
    assert ["systemctl", "--user", "enable", PSI_GUARD_UNIT] in calls
    assert calls[-1] == ["systemctl", "--user", "restart", PSI_GUARD_UNIT]
    text = (tmp_path / ".config/systemd/user" / f"{PSI_GUARD_UNIT}.service").read_text()
    assert "WantedBy=default.target" in text
    argv = f'"{sys.executable}" "-m" "dreamference.vllm_server.psi_watchdog" "c1"'
    assert f"ExecStart={argv}\n" in text


def test_stop_disables_and_removes_the_unit_file(monkeypatch, tmp_path):
    monkeypatch.setenv("HOME", str(tmp_path))
    calls = _record(monkeypatch)
    PsiGuardUnit.start("c1")
    PsiGuardUnit.stop()
    assert ["systemctl", "--user", "disable", PSI_GUARD_UNIT] in calls
    assert not PsiGuardUnit.unit_path().exists()


def test_start_reports_a_failed_systemd_run(monkeypatch, tmp_path):
    monkeypatch.setenv("HOME", str(tmp_path))
    _record(monkeypatch, returncode=1)
    assert PsiGuardUnit.start("c1") is False


def test_start_survives_a_missing_systemd(monkeypatch, tmp_path):
    monkeypatch.setenv("HOME", str(tmp_path))
    def boom(*a, **k):
        raise FileNotFoundError

    monkeypatch.setattr(psi_guard_unit.subprocess, "run", boom)
    assert PsiGuardUnit.start("c1") is False
    PsiGuardUnit.stop()


def test_server_stop_stops_the_unit(monkeypatch, tmp_path):
    monkeypatch.setenv("HOME", str(tmp_path))
    calls = _record(monkeypatch)
    monkeypatch.setattr(
        "dreamference.vllm_server.model_gate.ModelGate.stop", classmethod(lambda c, p: None)
    )
    VLLMServerManager().stop_server(18001)
    assert ["systemctl", "--user", "stop", PSI_GUARD_UNIT] in calls


def test_main_needs_exactly_one_container():
    assert psi_watchdog.main([]) == 2
