"""The node's web server as the public page's commands see it: its two loopback ports, its restart."""

import shutil
import socket
import subprocess
from pathlib import Path
from typing import Final

LOOPBACK: Final[str] = "127.0.0.1"
WEB_UNIT: Final[str] = "ragon-web.service"
RESTART_TIMEOUT_S: Final[int] = 120  # the page's own shutdown may take 30 s
CONNECT_TIMEOUT_S: Final[float] = 1.0


class PublicWebService:
    """`ragon-web.service`, which holds the public page's listeners."""

    @staticmethod
    def _run(argv: list[str], timeout: int) -> str | None:
        """The program's output; None when it failed, timed out or is missing."""
        try:
            done = subprocess.run(
                argv, capture_output=True, text=True, timeout=timeout, check=False
            )
        except (OSError, subprocess.SubprocessError):
            return None
        return done.stdout if done.returncode == 0 else None

    @classmethod
    def restart(cls) -> bool:
        """Restarts the web server with the arguments its unit already has.

        `ragon web start` would write the unit again with the defaults and drop a LAN listener or a
        port of the user's, so it runs only when there is no unit yet.
        """
        if (Path.home() / ".config" / "systemd" / "user" / WEB_UNIT).is_file():
            argv = ["systemctl", "--user", "restart", WEB_UNIT]
        else:
            ragon = shutil.which("ragon")
            if ragon is None:
                return False
            argv = [ragon, "web", "start"]
        return cls._run(argv, RESTART_TIMEOUT_S) is not None

    @staticmethod
    def answers(port: int) -> bool:
        """Whether anything listens on this loopback port."""
        try:
            with socket.create_connection((LOOPBACK, port), timeout=CONNECT_TIMEOUT_S):
                return True
        except OSError:
            return False


__all__ = ["PublicWebService"]
