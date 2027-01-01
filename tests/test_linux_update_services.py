"""An update on Linux leaves no running service of this user on the old program (tracker #6911)."""

from __future__ import annotations

import functools
import shlex
import shutil
import subprocess
import sys
import time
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


@pytest.mark.parametrize(
    ("unit", "arguments"),
    [(WEB, "web serve --lan --port 8088"), (CHAT, "chat serve"), (SYNC, "sync agent")],
)
def test_the_installer_names_a_service_of_another_copy(
    machine: _Machine, tmp_path: Path, unit: str, arguments: str
) -> None:
    """The recovery advice preserves the active unit's arguments and custom directives."""
    other = tmp_path / "ragon"
    _place(other, program_bytes("older"))
    machine.add(unit, other)
    fragment = machine.units / unit
    original = f"[Service]\nExecStart={other} {arguments}\nMemoryMax=1G\n"
    fragment.write_text(original, encoding="utf-8")

    result = machine.install()

    assert result.returncode == 0, result.stdout + result.stderr
    assert machine.restarted() == []
    assert "started again on the new programs" not in result.stdout
    assert f"{unit} runs {other}" in result.stdout
    assert f"`systemctl --user cat {unit}`" in result.stdout
    assert f"{machine.programs}/ragon" in result.stdout
    assert "keeping its arguments" in result.stdout
    assert f"`systemctl --user restart {unit}`" in result.stdout
    assert all(
        f"`{machine.programs}/ragon {command}`" not in result.stdout
        for command in ("web start", "chat start", "sync enable")
    )
    assert fragment.read_text(encoding="utf-8") == original


def test_the_installer_edits_no_service_that_the_update_rollback_guards(
    machine: _Machine, tmp_path: Path
) -> None:
    """#6911: the guard starts the version on record, so its unit is never one to edit by hand."""
    rescue, old = tmp_path / "ragon-rescue", tmp_path / "ragon"
    _place(rescue, program_bytes("older"))
    machine.add(WEB, rescue)
    fragment = machine.units / WEB
    drop_in = machine.units / f"{WEB}.d/zz-ragon-rescue.conf"
    drop_in.parent.mkdir()
    command = f"{old} web serve --lan --port 8088"
    unit = f"[Service]\nExecStart={command}\n"
    guard = f"[Service]\nExecStart=\nExecStart={rescue} --start=user.{WEB} -- {command}\n"
    fragment.write_text(unit, encoding="utf-8")
    drop_in.write_text(guard, encoding="utf-8")

    result = machine.install()

    assert result.returncode == 0, result.stdout + result.stderr
    assert machine.restarted() == []
    assert "Change only the executable" not in result.stdout
    assert f"{WEB} is guarded by the update rollback" in result.stdout
    assert "`ragon update`" in result.stdout
    assert fragment.read_text(encoding="utf-8") == unit
    assert drop_in.read_text(encoding="utf-8") == guard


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


def test_user_service_update_omits_system_service_setup_advice(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """System-service setup falls outside the user-service renewal pass."""
    copied = ("ragon-signal", "ragon-primary-watchdog")
    names = ("ragon", "codex-code-mode-host", *copied)
    monkeypatch.setattr(release, "binaries", functools.partial(release.binaries, names))
    machine = _Machine(tmp_path)
    for name in copied:
        (machine.system_programs / name).write_text("the version before\n", encoding="utf-8")
    result = machine.install()
    assert result.returncode == 0, result.stdout + result.stderr
    assert "ragon signal setup --refresh" not in result.stdout
    assert "ragon-primary-watchdog install" not in result.stdout


def test_an_install_with_nothing_running_says_nothing_of_services(machine: _Machine) -> None:
    result = machine.install()
    assert result.returncode == 0, result.stdout + result.stderr
    assert "services:" not in result.stdout


@pytest.mark.xfail(
    strict=True, raises=AssertionError, reason="bug #7003: stale account web omitted"
)
def test_node_install_names_only_account_web_units_on_the_old_program(machine: _Machine) -> None:
    user_systemctl = machine.systemctl.with_name("systemctl-user")
    machine.systemctl.rename(user_systemctl)
    old = time.monotonic_ns() // 1_000
    installed = machine.programs.parent
    machine.systemctl.write_text(
        f"""#!/bin/sh
if [ "$1" = --system ] && [ "$2" = show ]; then
    new=$(python3 -I -c 'import time; print(time.monotonic_ns() // 1000)')
    scope='{installed}:/opt/ragon-node:rbind'
    report() {{
        printf 'Id=ragon-web-acct-%s.service\nActiveState=%s\nMainPID=123\n' "$1" "$2"
        printf 'ExecMainStartTimestampMonotonic=%s\nBindReadOnlyPaths=%s\n' "$3" "$4"
        printf 'ExecStart={{ path=/opt/ragon-node/bin/ragon ; argv[]=/opt/ragon-node/bin/ragon web ; }}\n\n'
    }}
    report old0 active {old} "$scope"
    report new0 active "$new" "$scope"
    report off0 inactive {old} "$scope"
    report else active {old} /other/install:/opt/ragon-node:rbind
    exit 0
fi
exec {shlex.quote(str(user_systemctl))} "$@"
""",
        encoding="utf-8",
    )
    machine.systemctl.chmod(0o755)

    result = machine.install("node")

    if result.returncode != 0:
        pytest.fail(result.stdout + result.stderr)
    assert "`sudo systemctl try-restart ragon-web-acct-old0.service`" in result.stdout
    assert "ragon-web-acct-new0.service" not in result.stdout
    assert "ragon-web-acct-off0.service" not in result.stdout
    assert "ragon-web-acct-else.service" not in result.stdout
