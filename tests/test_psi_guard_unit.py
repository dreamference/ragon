"""The `ragon-psi-guard` user unit: started with the server, stopped with it; systemd mocked."""

import os
import shlex
import subprocess
from pathlib import Path

import pytest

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


def test_an_installed_unit_with_the_old_text_is_replaced_at_the_next_start(monkeypatch, tmp_path):
    unit = _home(monkeypatch, tmp_path)
    calls = _record(monkeypatch)
    unit.parent.mkdir(parents=True)
    limit = f"TimeoutStopSec={psi_guard_unit.UNIT_STOP_LIMIT_S:g}\n"
    unit.write_text(PsiGuardUnit.unit_text("c1").replace(limit, ""))
    assert "TimeoutStopSec" not in unit.read_text()

    assert PsiGuardUnit.start("c1") is True

    assert unit.read_text().count(limit) == 1
    verbs = [call[2] for call in calls]
    assert verbs == ["stop", "disable", "daemon-reload", "daemon-reload", "enable", "start"]


def test_only_the_stop_call_gets_the_longer_limit(monkeypatch, tmp_path):
    _home(monkeypatch, tmp_path)
    limits = {}

    def run(cmd, **kwargs):
        limits.setdefault(cmd[2], set()).add(kwargs["timeout"])
        return subprocess.CompletedProcess(cmd, 0)

    monkeypatch.setattr(psi_guard_unit.subprocess, "run", run)
    PsiGuardUnit.start("c1")
    PsiGuardUnit.stop()
    assert limits.pop("stop") == {psi_guard_unit.STOP_CALL_LIMIT_S}
    assert set(limits) == {"disable", "daemon-reload", "enable", "start"}
    assert set().union(*limits.values()) == {psi_guard_unit.SYSTEMD_TIMEOUT_S}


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


@pytest.mark.parametrize("missing", [True, False], ids=["no-psi", "unreadable-now"])
def test_only_a_kernel_without_psi_ends_the_units_restarts(monkeypatch, tmp_path, missing):
    """Bug #1660: a kernel without PSI never gets it, so the unit must not restart for ever."""
    # A folder stands for a file that is there and cannot be read this time.
    pressure = tmp_path / "memory"
    if not missing:
        pressure.mkdir()
    monkeypatch.setattr(psi_watchdog, "PSI_MEMORY_PATH", str(pressure))
    monkeypatch.setattr(psi_watchdog.signal, "signal", lambda *_: None)
    text = PsiGuardUnit.unit_text("c1")
    final = [ln.partition("=")[2] for ln in text.splitlines()
             if ln.startswith("RestartPreventExitStatus=")]

    status = psi_watchdog.main(["c1"])

    assert status != 0  # The unit shows as failed.
    assert (str(status) in final) is missing
    assert "Restart=on-failure" in text


@pytest.mark.skipif(os.name != "posix", reason="a systemd unit")
def test_the_units_command_starts_without_a_word_on_standard_error():
    # Whatever Python says there stands in the journal at every start of the guard.
    text = PsiGuardUnit.unit_text("c1")
    command = next(line for line in text.splitlines() if line.startswith("ExecStart="))
    argv = shlex.split(command.partition("=")[2])
    assert argv.pop() == "c1"  # Without a container it says how to use it and ends.
    ended = subprocess.run(
        argv, capture_output=True, text=True, timeout=60, cwd=Path(__file__).parents[1]
    )
    assert (ended.returncode, ended.stderr) == (2, "")
    assert ended.stdout.startswith("usage:")
