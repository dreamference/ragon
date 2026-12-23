"""The real host: systemctl."""

import subprocess

from dreamference.advisor.state import valid_target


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
        """Sets it through sudo systemctl; refuses anything that is not a target unit name."""
        if not valid_target(target):
            raise ValueError(f"not a systemd target name: {target!r}")
        subprocess.run(
            ["sudo", "-n", "systemctl", "set-default", "--", target],
            check=True,
            timeout=60,
        )
