"""The memory-pressure watchdog as its own user unit, `ragon-psi-guard`.

A thread inside `ragon-admin` dies with it; a user unit keeps guarding the resident model server
after `server start` has returned, and `server stop` takes it down with the container.
"""

import contextlib
import subprocess
import sys
from pathlib import Path
from typing import Final

PSI_GUARD_UNIT: Final[str] = "ragon-psi-guard"
SYSTEMD_TIMEOUT_S: Final[float] = 15.0
QUOTED: Final[str] = "\"'\\"


class PsiGuardUnit:
    """Starts and stops the `ragon-psi-guard` user unit.

    The unit is a file in the user's systemd folder and is enabled, so it comes back at boot
    (the node's user lingers) beside the model container, which docker restarts by policy. A
    transient `systemd-run` unit did not survive a reboot.

    `KillMode=mixed`: a stop signals the watchdog alone, not the `docker kill` or the inbox command
    it may have running; those end with it, once the trip is recorded.
    """

    @staticmethod
    def unit_file() -> Path:
        """Where the unit file lives.

        Returns:
            Path: `~/.config/systemd/user/ragon-psi-guard.service`.
        """
        return Path("~/.config/systemd/user").expanduser() / f"{PSI_GUARD_UNIT}.service"

    @staticmethod
    def unit_text(container_name: str) -> str:
        """The unit file for one container.

        Args:
            container_name (str): The container the watchdog kills on sustained pressure.

        Returns:
            str: The unit file.
        """
        words = [
            sys.executable,
            "-u",
            "-m",
            "dreamference.vllm_server.psi_watchdog",
            container_name,
        ]
        command = " ".join(
            '"' + w.replace("\\", "\\\\").replace('"', '\\"') + '"'
            if any(c.isspace() or c in QUOTED for c in w)
            else w
            for w in (x.replace("%", "%%").replace("$", "$$") for x in words)
        )
        return (
            "[Unit]\n"
            "Description=Ragon memory-pressure guard for the model server\n"
            "StartLimitIntervalSec=0\n\n"
            "[Service]\n"
            f"ExecStart={command}\n"
            "KillMode=mixed\n"
            "Restart=on-failure\n"
            "RestartSec=30\n\n"
            "[Install]\n"
            "WantedBy=default.target\n"
        )

    @classmethod
    def _systemctl(cls, *args: str) -> bool:
        try:
            result = subprocess.run(
                ["systemctl", "--user", *args],
                capture_output=True,
                timeout=SYSTEMD_TIMEOUT_S,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            return False
        return result.returncode == 0

    @classmethod
    def start(cls, container_name: str) -> bool:
        """Writes and enables the unit watching one container, replacing a stale one.

        Args:
            container_name (str): The container the watchdog kills on sustained pressure.

        Returns:
            bool: True if systemd accepted the unit, False if it could not be started.
        """
        cls.stop()
        path = cls.unit_file()
        try:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(cls.unit_text(container_name))
        except OSError:
            return False
        return (
            cls._systemctl("daemon-reload")
            and cls._systemctl("enable", PSI_GUARD_UNIT)
            and cls._systemctl("start", PSI_GUARD_UNIT)
        )

    @classmethod
    def stop(cls) -> None:
        """Stops and disables the unit and removes its file; a no-op when it is not there."""
        cls._systemctl("stop", PSI_GUARD_UNIT)
        path = cls.unit_file()
        if path.exists():
            cls._systemctl("disable", PSI_GUARD_UNIT)
            with contextlib.suppress(OSError):
                path.unlink()
            cls._systemctl("daemon-reload")
