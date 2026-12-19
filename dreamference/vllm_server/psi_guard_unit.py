"""The memory-pressure watchdog as its own user unit, `ragon-psi-guard`.

A thread inside `ragon-admin` dies with it; a user unit keeps guarding the resident model server
after `server start` has returned. The unit is installed and enabled (`WantedBy=default.target`),
so it comes back after a reboot together with the resident server; `server stop` stops, disables
and removes it with the container.
"""

import contextlib
import subprocess
import sys
from pathlib import Path
from typing import Final

PSI_GUARD_UNIT: Final[str] = "ragon-psi-guard"
SYSTEMD_TIMEOUT_S: Final[float] = 15.0


class PsiGuardUnit:
    """Starts and stops the `ragon-psi-guard` user unit."""

    @staticmethod
    def unit_path() -> Path:
        """Path: the unit file, `~/.config/systemd/user/ragon-psi-guard.service`."""
        return Path("~/.config/systemd/user").expanduser() / f"{PSI_GUARD_UNIT}.service"

    @staticmethod
    def unit_text(container_name: str) -> str:
        """Renders the unit file: the watchdog module on one container, started at boot.

        Args:
            container_name (str): The container the watchdog kills on sustained pressure.

        Returns:
            str: The unit file text.
        """
        argv = [sys.executable, "-m", "dreamference.vllm_server.psi_watchdog", container_name]
        exec_start = " ".join(f'"{a}"' for a in argv)
        return (
            "[Unit]\nDescription=Ragon memory-pressure guard for the model server\n\n"
            f"[Service]\nExecStart={exec_start}\nRestart=on-failure\nRestartSec=5\n\n"
            "[Install]\nWantedBy=default.target\n"
        )

    @classmethod
    def start(cls, container_name: str) -> bool:
        """Installs and enables the unit for one container, replacing a stale unit.

        Args:
            container_name (str): The container the watchdog kills on sustained pressure.

        Returns:
            bool: True if systemd accepted and started the unit, False otherwise.
        """
        cls.stop()
        try:
            path = cls.unit_path()
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(cls.unit_text(container_name), encoding="utf-8")
            for args in (["daemon-reload"], ["enable", PSI_GUARD_UNIT], ["restart", PSI_GUARD_UNIT]):
                result = subprocess.run(
                    ["systemctl", "--user", *args],
                    capture_output=True,
                    timeout=SYSTEMD_TIMEOUT_S,
                    check=False,
                )
                if result.returncode != 0:
                    return False
        except (OSError, subprocess.SubprocessError):
            return False
        return True

    @classmethod
    def stop(cls) -> None:
        """Stops, disables and removes the unit; a no-op when it is not installed."""
        with contextlib.suppress(OSError, subprocess.SubprocessError):
            for args in (["stop", PSI_GUARD_UNIT], ["disable", PSI_GUARD_UNIT]):
                subprocess.run(
                    ["systemctl", "--user", *args],
                    capture_output=True,
                    timeout=SYSTEMD_TIMEOUT_S,
                    check=False,
                )
        with contextlib.suppress(OSError):
            if cls.unit_path().exists():
                cls.unit_path().unlink()
                subprocess.run(
                    ["systemctl", "--user", "daemon-reload"],
                    capture_output=True,
                    timeout=SYSTEMD_TIMEOUT_S,
                    check=False,
                )
