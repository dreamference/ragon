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
# A stop during a trip: the guard itself waits up to 14.5 s for the last kill action and the reports.
# systemd ends whatever is left of the unit after UNIT_STOP_LIMIT_S, and the caller stops waiting for
# `systemctl stop` after STOP_CALL_LIMIT_S. The 5 s between them are for a host that is slow to
# deliver a signal, schedule the guard or take the process down.
UNIT_STOP_LIMIT_S: Final[float] = 20.0
STOP_CALL_LIMIT_S: Final[float] = 25.0
QUOTED: Final[str] = "\"'\\"
DOCKER_TIMEOUT_S: Final[float] = 15.0
RUNNING_SERVERS: Final = (
    "docker", "ps", "--filter", "name=^dreamference-vllm-[0-9]+$", "--format", "{{.Names}}"
)  # fmt: skip


class PsiGuardUnit:
    """Starts and stops the `ragon-psi-guard` user unit.

    The unit is a file in the user's systemd folder and is enabled, so it comes back at boot
    (the node's user lingers) beside the model container, which docker restarts by policy. A
    transient `systemd-run` unit did not survive a reboot.

    `KillMode=mixed`: a stop signals the watchdog alone, not the `docker kill` or the inbox command
    it may have running; those end with it, once the trip is recorded or `TimeoutStopSec` is over.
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
            f"TimeoutStopSec={UNIT_STOP_LIMIT_S:g}\n"
            "Restart=on-failure\n"
            "RestartSec=30\n\n"
            "[Install]\n"
            "WantedBy=default.target\n"
        )

    @classmethod
    def _systemctl(cls, *args: str, limit_s: float = SYSTEMD_TIMEOUT_S) -> bool:
        try:
            result = subprocess.run(
                ["systemctl", "--user", *args],
                capture_output=True,
                timeout=limit_s,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            return False
        return result.returncode == 0

    @classmethod
    def start(cls, container_name: str) -> bool:
        """Writes and enables the unit watching one container, in place of one for another container.

        The old unit is replaced and never removed first: a start that is cut off, or that systemd
        refuses, leaves a unit for the next boot.

        Args:
            container_name (str): The container the watchdog kills on sustained pressure.

        Returns:
            bool: True if systemd accepted the unit, False if it could not be started.
        """
        path = cls.unit_file()
        try:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(cls.unit_text(container_name))
        except OSError:
            return False
        return (
            cls._systemctl("daemon-reload")
            and cls._systemctl("enable", PSI_GUARD_UNIT)
            and cls._systemctl("restart", PSI_GUARD_UNIT, limit_s=STOP_CALL_LIMIT_S)
        )

    @classmethod
    def guard_what_runs(cls) -> list[str] | None:
        """After an attempt to stop a model server: keeps one that still runs guarded, on any port.

        The one way the guard goes: docker says that no model server runs. Without an answer the unit
        stays as it is, because one that watches nothing does no harm and a server without it can
        freeze the machine. There is one unit for all servers. One that watches a running server goes
        on; else it gets the server created last, as after its start.

        Returns:
            list[str] | None: The model servers that run; None when docker did not say.
        """
        # Not at the top: the unit runs that module with `python -m`.
        from dreamference.vllm_server.psi_watchdog import PSI_MEMORY_PATH

        try:
            asked = subprocess.run(
                RUNNING_SERVERS,
                capture_output=True,
                text=True,
                timeout=DOCKER_TIMEOUT_S,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            return None
        if asked.returncode != 0:
            return None
        names = asked.stdout.split()
        if not names:
            cls.stop()
        elif Path(PSI_MEMORY_PATH).exists() and not cls._watches_one_of(names):
            cls.start(names[0])
        return names

    @classmethod
    def _watches_one_of(cls, names: list[str]) -> bool:
        """Whether the unit is active and written for one of these containers."""
        try:
            text = cls.unit_file().read_text()
        except OSError:
            return False
        return text in map(cls.unit_text, names) and cls._systemctl("is-active", PSI_GUARD_UNIT)

    @classmethod
    def stop(cls) -> None:
        """Stops and disables the unit and removes its file; a no-op when it is not there."""
        cls._systemctl("stop", PSI_GUARD_UNIT, limit_s=STOP_CALL_LIMIT_S)
        path = cls.unit_file()
        if path.exists():
            cls._systemctl("disable", PSI_GUARD_UNIT)
            with contextlib.suppress(OSError):
                path.unlink()
            cls._systemctl("daemon-reload")
