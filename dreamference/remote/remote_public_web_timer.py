"""The renewal timer of the public page's certificate (PW-23, PW-24).

A user timer runs `ragon-admin web public renew` every six hours, so a notice due "once a day" after expiry
goes out within a day and a quarter at the latest; a failing run starts the alert unit, as the control
plane's renewal does. On macOS a launch agent runs it as often. Every `systemctl`
call goes through `_run`, the seam the tests replace.
"""

import os
import subprocess
import tempfile
from pathlib import Path
from typing import Final

from dreamference.config.unit_log_directives import UnitLogDirectives
from dreamference.remote.remote_public_web_launchd import RENEW_LABEL, PublicWebLaunchd

SERVICE_UNIT: Final[str] = "ragon-web-public-renew.service"
ALERT_UNIT: Final[str] = "ragon-web-public-renew-alert.service"
TIMER_UNIT: Final[str] = "ragon-web-public-renew.timer"
HEADER: Final[str] = "# Written by `ragon-admin web public enable` (PUBLIC_WEB PW3).\n"
TIMEOUT_S: Final[int] = 60
AGENT_EVERY_S: Final[int] = 6 * 3600
# `sh -c` with the two programs as $0 and $1: the alert the unit's OnFailure sends on Linux.
AGENT_SCRIPT: Final[str] = (
    '"$0" web public renew || "$1" notice-add --text "Public page: the certificate renewal failed. '
    'See: ragon-admin web public status."'
)


class PublicWebTimer:
    """The three user units and the systemd calls that install them."""

    @staticmethod
    def name() -> str:
        """What this node's service manager calls the timer."""
        return RENEW_LABEL if PublicWebLaunchd.here() else TIMER_UNIT

    @staticmethod
    def unit_dir() -> Path:
        """The user's systemd unit folder, computed at call time (tests move `HOME`)."""
        return Path.home() / ".config" / "systemd" / "user"

    @staticmethod
    def _run(argv: list[str]) -> subprocess.CompletedProcess[str]:
        try:
            return subprocess.run(
                argv, capture_output=True, text=True, timeout=TIMEOUT_S, check=False
            )
        except (OSError, subprocess.SubprocessError) as error:
            return subprocess.CompletedProcess(argv, 127, "", str(error))

    @classmethod
    def units(cls) -> dict[str, str]:
        """Unit file name → text: the renewal, the alert on failure, the timer."""
        logs = UnitLogDirectives.block("remote")
        slice_lines = "Type=oneshot\nSlice=ragon-batch.slice\nNice=10\n"
        service = (
            HEADER
            + "[Unit]\nDescription=Ragon public page: renew the certificate when due\n"
            + f"Wants=network-online.target\nAfter=network-online.target\nOnFailure={ALERT_UNIT}\n\n"
            + f"[Service]\n{logs}{slice_lines}"
            + "ExecStart=%h/.local/bin/ragon-admin web public renew\n"
        )
        alert = (
            HEADER
            + "[Unit]\nDescription=Ragon public page: tell the owner the certificate renewal failed\n\n"
            + f"[Service]\n{logs}{slice_lines}"
            + "ExecStart=%h/.local/bin/ragon-node-monitor notice-add --text "
            + "'Public page: the certificate renewal failed. "
            + f"See: journalctl --user -u {SERVICE_UNIT}; ragon-admin web public status.'\n"
        )
        timer = (
            HEADER
            + "[Unit]\nDescription=Ragon public page: renew the certificate when due, every six hours\n\n"
            + "[Timer]\nOnCalendar=*-*-* 00/6:41:00 UTC\nRandomizedDelaySec=15min\nPersistent=true\n\n"
            + "[Install]\nWantedBy=timers.target\n"
        )
        return {SERVICE_UNIT: service, ALERT_UNIT: alert, TIMER_UNIT: timer}

    @classmethod
    def install(cls) -> bool:
        """Writes the units and enables the timer; True when systemd took them."""
        if PublicWebLaunchd.here():
            programs = Path.home() / ".local" / "bin"
            names = [str(programs / name) for name in ("ragon-admin", "ragon-node-monitor")]
            job = {
                "ProgramArguments": ["/bin/sh", "-c", AGENT_SCRIPT, *names],
                "StartInterval": AGENT_EVERY_S,
                "Nice": 10,
            }
            return PublicWebLaunchd.install(RENEW_LABEL, job)
        folder = cls.unit_dir()
        folder.mkdir(parents=True, exist_ok=True)
        for name, text in cls.units().items():
            fd, temp = tempfile.mkstemp(dir=folder)
            try:
                with os.fdopen(fd, "w", encoding="utf-8") as file:
                    file.write(text)
                Path(temp).replace(folder / name)
            finally:
                Path(temp).unlink(missing_ok=True)
        steps = [
            ["systemctl", "--user", "daemon-reload"],
            ["systemctl", "--user", "enable", "--now", TIMER_UNIT],
        ]
        return all(cls._run(step).returncode == 0 for step in steps)

    @classmethod
    def state(cls) -> str:
        """`systemctl --user is-active`'s word for the timer, `unknown` when it says none."""
        if PublicWebLaunchd.here():
            return PublicWebLaunchd.state(RENEW_LABEL)
        return (
            cls._run(["systemctl", "--user", "is-active", TIMER_UNIT]).stdout.strip() or "unknown"
        )
