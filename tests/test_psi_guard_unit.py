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
        return subprocess.CompletedProcess(cmd, returncode, "", "")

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
    assert ["systemctl", "--user", "enable", PSI_GUARD_UNIT] in calls
    assert calls[-1] == ["systemctl", "--user", "restart", PSI_GUARD_UNIT]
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
    assert verbs == ["daemon-reload", "enable", "restart"]


@pytest.mark.parametrize("verb", ["daemon-reload", "enable", "restart"])
def test_a_start_that_is_cut_off_leaves_a_unit_for_the_next_boot(monkeypatch, tmp_path, verb):
    """The server that the unit watched may still run, so the unit is replaced and never removed."""
    unit = _home(monkeypatch, tmp_path)
    calls = _record(monkeypatch)
    assert PsiGuardUnit.start("old")
    done = psi_guard_unit.subprocess.run

    def cut(cmd, **kwargs):
        if cmd[2] == verb:
            raise KeyboardInterrupt
        return done(cmd, **kwargs)

    calls.clear()
    monkeypatch.setattr(psi_guard_unit.subprocess, "run", cut)
    with pytest.raises(KeyboardInterrupt):
        PsiGuardUnit.start("new")
    assert unit.exists() and not {"stop", "disable"} & {call[2] for call in calls}


def _runs(monkeypatch, tmp_path, names, active=True):
    """Docker says that `names` run, and systemd whether the unit is active."""
    (pressure := tmp_path / "pressure").touch()
    monkeypatch.setattr(psi_watchdog, "PSI_MEMORY_PATH", str(pressure))
    calls = []

    def run(cmd, **kwargs):
        calls.append(cmd[2] if cmd[0] == "systemctl" else cmd[0])
        if cmd[0] == "docker":
            return subprocess.CompletedProcess(cmd, 0, "\n".join(names), "")
        return subprocess.CompletedProcess(cmd, 0 if active or cmd[2] != "is-active" else 3, "", "")

    monkeypatch.setattr(psi_guard_unit.subprocess, "run", run)
    return calls


def test_a_guard_that_watches_a_running_server_goes_on_without_a_break(monkeypatch, tmp_path):
    unit = _home(monkeypatch, tmp_path)
    _record(monkeypatch)
    PsiGuardUnit.start("dreamference-vllm-8011")
    calls = _runs(monkeypatch, tmp_path, ["dreamference-vllm-8000", "dreamference-vllm-8011"])
    assert PsiGuardUnit.guard_what_runs() == ["dreamference-vllm-8000", "dreamference-vllm-8011"]
    assert calls == ["docker", "is-active"] and "vllm-8011" in unit.read_text()


@pytest.mark.parametrize(("watched", "active"), [("8000", False), ("8011", True)])
def test_a_running_server_without_a_working_guard_gets_one(monkeypatch, tmp_path, watched, active):
    """The unit is off, or watches a server that runs no more."""
    unit = _home(monkeypatch, tmp_path)
    _record(monkeypatch)
    PsiGuardUnit.start(f"dreamference-vllm-{watched}")
    calls = _runs(monkeypatch, tmp_path, ["dreamference-vllm-8000"], active)
    PsiGuardUnit.guard_what_runs()
    assert calls[-1] == "restart" and "vllm-8000" in unit.read_text()


def test_only_a_call_that_stops_gets_the_longer_limit(monkeypatch, tmp_path):
    _home(monkeypatch, tmp_path)
    limits = {}

    def run(cmd, **kwargs):
        limits.setdefault(cmd[2], set()).add(kwargs["timeout"])
        return subprocess.CompletedProcess(cmd, 0)

    monkeypatch.setattr(psi_guard_unit.subprocess, "run", run)
    PsiGuardUnit.start("c1")
    PsiGuardUnit.stop()
    assert limits.pop("stop") == {psi_guard_unit.STOP_CALL_LIMIT_S}
    assert limits.pop("restart") == {
        psi_guard_unit.STOP_CALL_LIMIT_S
    }  # it stops the old guard first
    assert set(limits) == {"disable", "daemon-reload", "enable"}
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


# The unit file as 0.9.11.1 wrote it, for a node at /opt/ragon. An update leaves it in place.
RELEASED_UNIT = """[Unit]
Description=Ragon memory-pressure guard for the model server
StartLimitIntervalSec=0

[Service]
ExecStart=/opt/ragon/venv/bin/python3 -m dreamference.vllm_server.psi_watchdog c1
Restart=on-failure
RestartSec=30

[Install]
WantedBy=default.target
"""


def _starts_again(unit, status):
    """What systemd does after an exit with `status`: systemd.service(5), Restart=on-failure."""
    lines = [line.partition("=") for line in unit.splitlines()]
    settings = {name: value for name, _, value in lines}
    assert settings["Restart"] == "on-failure" and settings["StartLimitIntervalSec"] == "0"
    clean = {"0", *settings.get("SuccessExitStatus", "").split()}
    return str(status) not in clean | {*settings.get("RestartPreventExitStatus", "").split()}


@pytest.mark.parametrize("unit", ["released", "today"])
@pytest.mark.parametrize("missing", [True, False], ids=["no-psi", "unreadable-now"])
def test_only_a_kernel_without_psi_ends_the_units_restarts(
    monkeypatch, tmp_path, capsys, missing, unit
):
    """Bug #1660: a kernel without PSI never gets it, so no unit may start the guard for ever.

    After an update and a reboot systemd starts today's guard from the unit file of the old release,
    and on such a kernel nothing writes that file again.
    """
    # A folder stands for a file that is there and cannot be read this time.
    pressure = tmp_path / "memory"
    if not missing:
        pressure.mkdir()
    monkeypatch.setattr(psi_watchdog, "PSI_MEMORY_PATH", str(pressure))
    monkeypatch.setattr(psi_watchdog.signal, "signal", lambda *_: None)
    text = RELEASED_UNIT if unit == "released" else PsiGuardUnit.unit_text("c1")

    status = psi_watchdog.main(["c1"])

    assert _starts_again(text, status) is not missing
    assert "does not expose /proc/pressure/memory" in capsys.readouterr().out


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
