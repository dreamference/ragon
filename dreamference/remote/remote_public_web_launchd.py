"""The public page's units on macOS: launch agents of the node's user (PW-66, row PW16).

launchd takes the place of `systemctl --user`: the route's tunnel and the renewal are agents in
`~/Library/LaunchAgents`, started at sign-in; the web server is the agent `ragon web start` writes. A
Mac that sleeps closes the page until it wakes, and after a restart the page returns once the user
signs in. Every program goes through `_run`, the seam the tests replace.
"""

import os
import plistlib
import re
import subprocess
import sys
import time
from pathlib import Path
from typing import Final

from dreamference.remote.remote_public_web_settings import replace_private_file

MACOS: Final[str] = "darwin"
PREFIX: Final[str] = "ai.dreamference."
TUNNEL_LABEL: Final[str] = PREFIX + "ragon-public-tunnel"
RENEW_LABEL: Final[str] = PREFIX + "ragon-web-public-renew"
WEB_LABEL: Final[str] = PREFIX + "ragon-web"  # `LAUNCHD_LABEL` of ragon-rs/web
STATE_ABSENT: Final[str] = "absent"
ABSENT: Final[int] = 113  # `launchctl print` for a service the domain does not have
# The same for a user who is not signed in at the screen, whose domain does not exist: "Could not find
# domain" and "Domain does not support specified action". An agent lives only in that domain.
NO_DOMAIN: Final[tuple[int, ...]] = (112, 125)
TIMEOUT_S: Final[int] = 60
UNLOAD_WAIT_S: Final[float] = 40.0  # the web server's own shutdown may take 30 s
UNLOAD_PAUSE_S: Final[float] = 0.2
LOG_MODE: Final[int] = 0o600
SLEEP_NOTE: Final[str] = (
    "on a Mac the page is unreachable while the Mac sleeps, and after a restart until you sign in"
)
_TOOLS: Final = {"launchctl": "/bin/launchctl", "lsof": "/usr/sbin/lsof"}
_PID: Final[re.Pattern[str]] = re.compile(r"^\tpid = ([1-9][0-9]*)[ \t]*$", re.MULTILINE)
_STATE: Final[re.Pattern[str]] = re.compile(r"^\tstate = (.+?)[ \t]*$", re.MULTILINE)


class PublicWebLaunchd:
    """Agents of the signed-in user: define, load, unload and read."""

    @staticmethod
    def here() -> bool:
        """Whether this node's units are launchd's."""
        return sys.platform == MACOS

    @staticmethod
    def _run(argv: list[str]) -> subprocess.CompletedProcess[str]:
        try:
            return subprocess.run(
                [_TOOLS[argv[0]], *argv[1:]],
                capture_output=True,
                text=True,
                timeout=TIMEOUT_S,
                check=False,
            )
        except (OSError, subprocess.SubprocessError) as error:
            return subprocess.CompletedProcess(argv, 127, "", str(error))

    @staticmethod
    def path(label: str) -> Path:
        """The agent's property list, computed at call time (tests move `HOME`)."""
        return Path.home() / "Library" / "LaunchAgents" / f"{label}.plist"

    @staticmethod
    def domain() -> str:
        """The signed-in user's domain, the one an agent of a non-root caller can be loaded in."""
        return f"gui/{os.getuid()}"

    @classmethod
    def _print(cls, label: str) -> subprocess.CompletedProcess[str]:
        return cls._run(["launchctl", "print", f"{cls.domain()}/{label}"])

    @staticmethod
    def _absent(printed: subprocess.CompletedProcess[str]) -> bool:
        """Whether launchd said for certain that the user has no such agent.

        Root has no domain of its own here, so a missing one tells root nothing about the user's agent.
        """
        no_domain = printed.returncode in NO_DOMAIN and os.getuid() != 0
        return printed.returncode == ABSENT or no_domain

    @classmethod
    def install(cls, label: str, job: dict[str, object]) -> bool:
        """Installs the agent; retains an unchanged renewal agent already loaded by launchd."""
        log = Path.home() / "Library" / "Logs" / f"{label.removeprefix(PREFIX)}.log"
        path = cls.path(label)
        for folder in (log.parent, path.parent):
            folder.mkdir(parents=True, exist_ok=True)
        whole = {
            "Label": label,
            "EnvironmentVariables": {"HOME": str(Path.home())},
            "StandardOutPath": str(log),
            "StandardErrorPath": str(log),
            **job,
        }
        plist = plistlib.dumps(whole)
        if label == RENEW_LABEL:
            return cls._install_renewal(path, plist, log)
        log.touch(LOG_MODE)
        replace_private_file(path, plist.decode("utf-8"))
        return cls.reload(label)

    @staticmethod
    def _same_plist(path: Path, plist: bytes) -> bool:
        try:
            return path.read_bytes() == plist
        except FileNotFoundError:
            return False

    @classmethod
    def _install_renewal(cls, path: Path, plist: bytes, log: Path) -> bool:
        log.touch(LOG_MODE)  # also before a retained agent: a deleted log comes back owner-only
        status = cls._print(RENEW_LABEL).returncode
        if status == 0:
            if cls._same_plist(path, plist):
                return True
            if not cls.unload(RENEW_LABEL):
                return False
        elif status != ABSENT:
            return False

        replace_private_file(path, plist.decode("utf-8"))
        if cls._bootstrap(RENEW_LABEL):
            return True
        # The web start and enable can both see an absent agent and race to load it.
        return cls._print(RENEW_LABEL).returncode == 0 and cls._same_plist(path, plist)

    @classmethod
    def reload(cls, label: str) -> bool:
        """Ends the agent with its own shutdown and starts it from its property list again."""
        if not cls.unload(label):
            return False
        return cls._bootstrap(label)

    @classmethod
    def _bootstrap(cls, label: str) -> bool:
        loaded = cls._run(["launchctl", "bootstrap", cls.domain(), str(cls.path(label))])
        return loaded.returncode == 0

    @classmethod
    def unload(cls, label: str) -> bool:
        """Stops the agent; True only once launchd says that it has no such service."""
        if cls._absent(cls._print(label)):
            return True
        cls._run(["launchctl", "bootout", f"{cls.domain()}/{label}"])
        deadline = time.monotonic() + UNLOAD_WAIT_S
        while not cls._absent(cls._print(label)):
            if time.monotonic() >= deadline:
                return False
            time.sleep(UNLOAD_PAUSE_S)
        return True

    @classmethod
    def remove(cls, label: str) -> bool:
        """Stops the agent and deletes its property list, so no sign-in starts it again."""
        stopped = cls.unload(label)
        cls.path(label).unlink(missing_ok=True)
        return stopped

    @classmethod
    def state(cls, label: str) -> str:
        """Launchd's word (`running`, `not running`, …); `absent` when it does not have the agent."""
        printed = cls._print(label)
        if cls._absent(printed):
            return STATE_ABSENT
        found = _STATE.search(printed.stdout or "")
        return found[1] if printed.returncode == 0 and found else "unknown"

    @classmethod
    def web_pid(cls) -> int:
        """The web server's process as launchd started it; 0 when it does not run."""
        printed = cls._print(WEB_LABEL)
        pids = _PID.findall(printed.stdout or "")
        return int(pids[0]) if printed.returncode == 0 and len(pids) == 1 else 0

    @classmethod
    def holds(cls, pid: int, near: tuple[str, int], far: tuple[str, int]) -> bool:
        """Whether process `pid` holds the end `near` of the connection to `far`."""
        scan = cls._run(
            ["lsof", "-nP", "-a", "-p", str(pid), f"-iTCP:{near[1]}", "-sTCP:ESTABLISHED", "-Fpn"]
        )
        lines = (scan.stdout or "").splitlines()
        wanted = f"n{near[0]}:{near[1]}->{far[0]}:{far[1]}"
        return [line for line in lines if line.startswith("p")] == [f"p{pid}"] and wanted in lines


__all__ = [
    "MACOS",
    "RENEW_LABEL",
    "SLEEP_NOTE",
    "STATE_ABSENT",
    "TUNNEL_LABEL",
    "WEB_LABEL",
    "PublicWebLaunchd",
]
