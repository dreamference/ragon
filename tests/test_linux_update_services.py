"""An update on Linux leaves no running service of this user on the old program (tracker #6911)."""

from __future__ import annotations

import functools
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

from tests import test_release_install as release
from tests.test_linux_node_update import INSTALL_OPTIONS, _node_bundle, _OfflineRelease
from tests.test_release_install import release_keys  # noqa: F401 - installer fixture

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="systemd user units")

WEB, CHAT, SYNC = "ragon-web.service", "ragon-chat.service", "ragon-sync.service"
OLD_PID = 4_194_305  # above the kernel's highest process number: no process has it
ROLES = {"node": INSTALL_OPTIONS, "client": ("--role", "client", "--no-app")}

# The user's systemd: one file with the main process number per unit (0: stopped). A unit in
# `broken` ends right after each start, so its number is another one at every look.
SYSTEMCTL = """#!/bin/sh
state="$(dirname "$0")/../units"
for unit; do :; done
[ ! -e "$state/no-bus" ] || { echo 'Failed to connect to bus' >&2; exit 1; }
case "$*" in
    "--user show --property=MainPID --value "*)
        pid="$(cat "$state/$unit" 2>/dev/null || echo 0)"
        echo "$pid"
        if [ -e "$state/broken-$unit" ] && [ "$pid" != {old} ]; then echo $((pid + 1)) > "$state/$unit"; fi ;;
    "--user try-restart "*)
        echo "$unit" >> "$state/restarted"
        [ "$(cat "$state/$unit")" = 0 ] || echo 4200000 > "$state/$unit" ;;
    "list-units "*) cat "$state/system" 2>/dev/null ;;
    "--user is-enabled "*) echo enabled ;;
    *) exit 1 ;;
esac
exit 0
""".replace("{old}", str(OLD_PID))


class _Machine:
    """A home with user units, a stand-in systemd and an installer bundle."""

    def __init__(self, tmp_path: Path, **pids: int) -> None:
        self.home = tmp_path / "home"
        self.state = self.home / "units"
        self.state.mkdir(parents=True)
        self.system_programs = tmp_path / "system-programs"
        self.system_programs.mkdir()
        units = self.home / ".config/systemd/user"
        units.mkdir(parents=True)
        for name, pid in pids.items():
            unit = f"ragon-{name}.service"
            (units / unit).write_text("[Service]\n", encoding="utf-8")
            (self.state / unit).write_text(f"{pid}\n", encoding="utf-8")
        real_bin = tmp_path / "real-bin"
        real_bin.mkdir()
        (real_bin / "python3").symlink_to(sys.executable)
        (real_bin / "systemctl").write_text(
            SYSTEMCTL.replace('$(dirname "$0")/../units', str(self.state))
        )
        (real_bin / "systemctl").chmod(0o755)
        self.env = {
            "PATH": f"{real_bin}:{self.home / 'fakebin'}:/usr/bin:/bin",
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

    def restarted(self) -> list[str]:
        log = self.state / "restarted"
        return log.read_text(encoding="utf-8").split() if log.is_file() else []


@pytest.mark.xfail(strict=True, reason="bug #6911: the running services stay on the old program")
@pytest.mark.parametrize("role", ROLES)
def test_the_installer_restarts_the_running_services_in_order(tmp_path: Path, role: str) -> None:
    machine = _Machine(tmp_path, web=OLD_PID, chat=OLD_PID, sync=OLD_PID)
    result = machine.install(role)
    assert result.returncode == 0, result.stdout + result.stderr
    assert machine.restarted() == [WEB, CHAT, SYNC], result.stdout
    # The person hears that an answer is cut before it is, and at the end what was restarted.
    said, _, summary = result.stdout.partition("An answer being written there right now stops")
    assert "✅ services:" not in said
    assert f"✅ services: started again on the new programs: {WEB} {CHAT} {SYNC}" in summary


@pytest.mark.xfail(strict=True, reason="bug #6911: the running services stay on the old program")
def test_the_installer_leaves_a_stopped_service_stopped(tmp_path: Path) -> None:
    machine = _Machine(tmp_path, web=OLD_PID, chat=0)
    result = machine.install()
    assert result.returncode == 0, result.stdout + result.stderr
    assert machine.restarted() == [WEB], result.stdout


@pytest.mark.xfail(strict=True, reason="bug #6911: the running services stay on the old program")
@pytest.mark.parametrize("role", ROLES)
def test_a_service_that_does_not_come_back_fails_the_install(tmp_path: Path, role: str) -> None:
    machine = _Machine(tmp_path, web=OLD_PID, chat=OLD_PID)
    (machine.state / f"broken-{CHAT}").touch()
    result = machine.install(role)
    assert result.returncode == 1, result.stdout + result.stderr
    said = result.stdout + result.stderr
    assert f"❌ services: did not start again: {CHAT}" in said
    assert f"systemctl --user restart {CHAT}" in said
    assert f"✅ services: started again on the new programs: {WEB}\n" in result.stdout


@pytest.mark.xfail(strict=True, reason="bug #6911: the running services stay on the old program")
def test_without_the_users_systemd_the_installer_names_the_command(tmp_path: Path) -> None:
    machine = _Machine(tmp_path, web=OLD_PID, sync=OLD_PID)
    (machine.state / "no-bus").touch()
    result = machine.install()
    assert result.returncode == 0, result.stdout + result.stderr
    assert machine.restarted() == []
    assert f"systemctl --user try-restart {WEB} {SYNC}" in result.stdout


@pytest.mark.xfail(strict=True, reason="bug #6911: the running services stay on the old program")
def test_the_installer_names_the_commands_of_the_system_services(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """What only root can renew: Signal's copy, the watchdog's, other accounts' web servers."""
    copied = ("ragon-signal", "ragon-primary-watchdog")
    names = ("ragon", "codex-code-mode-host", *copied)
    monkeypatch.setattr(release, "binaries", functools.partial(release.binaries, names))
    machine = _Machine(tmp_path)
    for name in copied:
        (machine.system_programs / name).write_text("the version before\n", encoding="utf-8")
    (machine.state / "system").write_text(
        "ragon-web-acct-1a2b.service loaded active running Ragon web\n", encoding="utf-8"
    )
    result = machine.install()
    assert result.returncode == 0, result.stdout + result.stderr
    assert "`ragon signal setup --refresh`" in result.stdout
    programs = machine.home / ".local/share/dreamference/ragon/bin"
    assert f"`sudo {programs}/ragon-primary-watchdog install`" in result.stdout
    assert "`sudo systemctl try-restart ragon-web-acct-1a2b.service`" in result.stdout

    for name in copied:
        shutil.copy2(programs / name, machine.system_programs / name)
    (machine.state / "system").unlink()
    renewed = machine.install()
    assert renewed.returncode == 0, renewed.stdout + renewed.stderr
    assert "services:" not in renewed.stdout


def test_an_install_with_nothing_running_says_nothing_of_services(tmp_path: Path) -> None:
    result = _Machine(tmp_path).install()
    assert result.returncode == 0, result.stdout + result.stderr
    assert "services:" not in result.stdout
