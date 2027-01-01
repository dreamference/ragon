"""An update on Linux leaves no running service of this user on the old program (tracker #6911)."""

from __future__ import annotations

import functools
import shutil
import subprocess
import sys
from collections.abc import Iterator
from pathlib import Path

import pytest

from tests import test_release_install as release
from tests.test_linux_node_update import (
    CHAT,
    INSTALL_OPTIONS,
    SYNC,
    WEB,
    UserUnits,
    _node_bundle,
    _OfflineRelease,
    _place,
    program_bytes,
)
from tests.test_release_install import release_keys  # noqa: F401 - installer fixture

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="systemd user units")

ROLES = {"node": INSTALL_OPTIONS, "client": ("--role", "client", "--no-app")}


class _Machine(UserUnits):
    """A home whose services run the old program, and a bundle with the new one."""

    def __init__(self, tmp_path: Path) -> None:
        self.home = tmp_path / "home"
        self.real_bin = tmp_path / "real-bin"
        self.real_bin.mkdir()
        (self.real_bin / "python3").symlink_to(sys.executable)
        super().__init__(tmp_path / "units", self.real_bin, self.home)
        _place(self.programs / "ragon", program_bytes("old"))
        self.system_programs = tmp_path / "system-programs"
        self.system_programs.mkdir()
        self.env = {
            "PATH": f"{self.real_bin}:{self.home / 'fakebin'}:/usr/bin:/bin",
            "RAGON_SYSTEM_PROGRAMS": str(self.system_programs),
        }
        self.bundle = _node_bundle(tmp_path / "bundle", "9.9.9")

    def install(self, role: str = "client") -> subprocess.CompletedProcess[str]:
        return release.run_install(
            self.home,
            _OfflineRelease(),
            "--from",
            str(self.bundle),
            *ROLES[role],
            env_extra=self.env,
        )


@pytest.fixture
def machine(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[_Machine]:
    new = functools.partial(release.binaries, launcher=program_bytes("new"))
    monkeypatch.setattr(release, "binaries", new)
    made = _Machine(tmp_path)
    yield made
    made.end()


@pytest.mark.parametrize("role", ROLES)
def test_the_installer_restarts_the_running_services_in_order(machine: _Machine, role: str) -> None:
    for unit in (SYNC, CHAT, WEB):
        machine.add(unit)
    result = machine.install(role)
    assert result.returncode == 0, result.stdout + result.stderr
    assert machine.restarted() == [WEB, CHAT, SYNC], result.stdout
    # The person hears that an answer is cut before it is, and at the end what was restarted.
    said, _, summary = result.stdout.partition("An answer being written there right now stops")
    assert "✅ services:" not in said
    assert f"✅ services: started again on the new programs: {WEB} {CHAT} {SYNC}" in summary
    assert all(machine.runs_installed(unit) for unit in (WEB, CHAT, SYNC))


def test_the_installer_renews_a_service_that_started_before_the_swap(machine: _Machine) -> None:
    """It starts from the old program when the installer, which has looked around, takes its lock."""
    machine.add(WEB, start=False)
    flock = shutil.which("flock")
    assert flock
    (machine.real_bin / "flock").write_text(
        f"#!/bin/sh\nif [ \"$*\" = '-n 7' ] && [ ! -e '{machine.state}/late' ]; then\n"
        f"    : > '{machine.state}/late'; '{machine.systemctl}' --user start {WEB}\nfi\n"
        f'exec {flock} "$@"\n',
        encoding="utf-8",
    )
    (machine.real_bin / "flock").chmod(0o755)
    result = machine.install()
    assert result.returncode == 0, result.stdout + result.stderr
    assert (machine.state / "late").exists()
    assert machine.restarted() == [WEB], result.stdout
    assert machine.runs_installed(WEB)


def test_the_installer_keeps_other_updaters_out_until_the_services_are_checked(
    machine: _Machine,
) -> None:
    machine.add(WEB)
    result = machine.install()
    assert machine.restarted() == [WEB], result.stdout + result.stderr
    assert set(machine.lines("locks")) == {"held"}
    again = machine.install()
    assert machine.restarted() == [WEB], again.stdout + again.stderr


def test_the_installer_leaves_a_stopped_service_stopped(machine: _Machine) -> None:
    machine.add(WEB)
    machine.add(CHAT, start=False)
    machine.add(SYNC)
    machine.mark(SYNC, "user-stops")
    result = machine.install()
    assert result.returncode == 0, result.stdout + result.stderr
    assert machine.restarted() == [WEB, SYNC], result.stdout
    assert f"stopped meanwhile and left so: {SYNC};" in result.stdout


def test_the_installer_names_a_service_of_another_copy(machine: _Machine, tmp_path: Path) -> None:
    """A restart would not renew it, so none is made and none is claimed."""
    other = tmp_path / "ragon"
    _place(other, program_bytes("older"))
    machine.add(CHAT, other)
    result = machine.install()
    assert result.returncode == 0, result.stdout + result.stderr
    assert machine.restarted() == []
    assert "started again on the new programs" not in result.stdout
    assert f"{CHAT} runs {other}" in result.stdout
    assert f"`{machine.programs}/ragon chat start`" in result.stdout


@pytest.mark.parametrize("fault", ["fails", "broken"])
@pytest.mark.parametrize("role", ROLES)
def test_a_service_that_does_not_come_back_fails_the_install(
    machine: _Machine, role: str, fault: str
) -> None:
    for unit in (WEB, CHAT):
        machine.add(unit)
    machine.mark(CHAT, fault)
    result = machine.install(role)
    assert result.returncode == 1, result.stdout + result.stderr
    said = result.stdout + result.stderr
    assert f"❌ services: did not start again on the new programs: {CHAT}" in said
    assert f"systemctl --user restart {CHAT}" in said
    assert f"✅ services: started again on the new programs: {WEB}\n" in result.stdout


@pytest.mark.parametrize("fault", ["no-bus", "garbled"])
def test_when_it_cannot_look_the_installer_names_the_command(machine: _Machine, fault: str) -> None:
    for unit in (WEB, SYNC):
        machine.add(unit)
        machine.mark(unit, fault)
    if fault == "no-bus":
        (machine.state / fault).touch()
    result = machine.install()
    assert result.returncode == 0, result.stdout + result.stderr
    assert machine.restarted() == []
    assert f"systemctl --user try-restart {WEB} {SYNC}" in result.stdout


def test_the_installer_names_the_commands_of_the_system_services(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """What only root can renew: Signal's copy and the watchdog's, each only when it differs."""
    copied = ("ragon-signal", "ragon-primary-watchdog")
    names = ("ragon", "codex-code-mode-host", *copied)
    monkeypatch.setattr(release, "binaries", functools.partial(release.binaries, names))
    machine = _Machine(tmp_path)
    for name in copied:
        (machine.system_programs / name).write_text("the version before\n", encoding="utf-8")
    result = machine.install()
    assert result.returncode == 0, result.stdout + result.stderr
    assert "`ragon signal setup --refresh`" in result.stdout
    assert f"`sudo {machine.programs}/ragon-primary-watchdog install`" in result.stdout

    for name in copied:
        shutil.copy2(machine.programs / name, machine.system_programs / name)
    renewed = machine.install()
    assert renewed.returncode == 0, renewed.stdout + renewed.stderr
    assert "services:" not in renewed.stdout


def test_an_install_with_nothing_running_says_nothing_of_services(machine: _Machine) -> None:
    result = machine.install()
    assert result.returncode == 0, result.stdout + result.stderr
    assert "services:" not in result.stdout
