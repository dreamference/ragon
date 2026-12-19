"""The text-only switch: the host's default boot target, changed reversibly (rulings 22, 40)."""

import subprocess
from typing import Final, Protocol

TEXT_TARGET: Final[str] = "multi-user.target"
DESKTOP_TARGET: Final[str] = "graphical.target"


class HostSystem(Protocol):
    """The host's boot target."""

    def default_target(self) -> str:
        """The current default target."""

    def set_default_target(self, target: str) -> None:
        """Sets the default target."""


class SystemdHost:
    """The real host: systemctl."""

    def default_target(self) -> str:
        """Asks systemctl."""
        done = subprocess.run(
            ["systemctl", "get-default"],
            capture_output=True,
            text=True,
            check=True,
            timeout=30,
        )
        return done.stdout.strip()

    def set_default_target(self, target: str) -> None:
        """Sets it through sudo systemctl."""
        subprocess.run(
            ["sudo", "-n", "systemctl", "set-default", target],
            check=True,
            timeout=60,
        )
