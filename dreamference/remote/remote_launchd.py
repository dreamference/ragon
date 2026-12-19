"""The macOS serving path: the reverse tunnel as a launchd agent (PUBLIC_WEB spec PW-66, row PW16).

On a macOS primary the tunnel to the relay box, which carries the public page's loopback ports, is a
launchd agent of the node's user: started at sign-in (`RunAtLoad`), kept alive by launchd
(`KeepAlive`), never a daemon of root. This module generates the agent's property list, checks the
tunnel key's file mode, installs and removes the agent, reads its state, and reads the macOS
listening-socket scan for the PW-9 check ("the node opens no port").

Fail closed: a name that is not a plain DNS name, a key that is not a regular file of mode 0600 owned
by this user in a folder of mode 0700, or a plist path that is a symlink, stops the install before
anything is written or loaded. Nothing here runs `launchctl`, `lsof` or `pmset` except through `_run`,
the seam the tests replace; the Apple-silicon run is a later box row.
"""

import os
import plistlib
import re
import shutil
import stat
import subprocess
from pathlib import Path
from typing import Final

from dreamference.remote.remote_public_route import RemotePublicRoute
from dreamference.remote.remote_settings import BOX_TUNNEL_USER
from dreamference.remote.remote_tunnel import RemoteTunnel

LABEL: Final[str] = "ai.dreamference.ragon-remote-tunnel"
KEY_MODE: Final[int] = 0o600
FOLDER_MODE: Final[int] = 0o700
THROTTLE_SECONDS: Final[int] = 10
STATE_RUNNING: Final[str] = "running"
STATE_ABSENT: Final[str] = "absent"
STATE_ASLEEP: Final[str] = "asleep"

_LISTEN_LINE: Final[re.Pattern[str]] = re.compile(
    r"^\S+\s+\d+\s+\S+\s+.*\bTCP\s+(?P<name>\S+)\s+\(LISTEN\)\s*$"
)
_STATE_LINE: Final[re.Pattern[str]] = re.compile(
    r"^\s*state\s*=\s*(?P<state>\S+)\s*$", re.MULTILINE
)
_POWER_EVENT: Final[re.Pattern[str]] = re.compile(r"\s(Sleep|Wake|DarkWake)\b")
_SLEEP: Final[str] = "Sleep"
_LISTEN: Final[str] = "LISTEN"
_LOOPBACK: Final[frozenset[str]] = frozenset({"127.0.0.1", "[::1]", "localhost"})


class LaunchdError(Exception):
    """The agent cannot be written or loaded safely; nothing was changed."""


class RemoteLaunchd:
    """The tunnel's launchd agent."""

    @classmethod
    def _run(cls, argv: list[str]) -> subprocess.CompletedProcess:
        try:
            return subprocess.run(argv, capture_output=True, text=True, timeout=60, check=False)
        except (FileNotFoundError, subprocess.TimeoutExpired) as error:
            return subprocess.CompletedProcess(argv, 127, "", str(error))

    @staticmethod
    def plist_path() -> Path:
        """Where the agent's property list is written.

        Returns:
            Path: `~/Library/LaunchAgents/<label>.plist`, computed at call time.
        """
        return Path.home() / "Library" / "LaunchAgents" / f"{LABEL}.plist"

    @staticmethod
    def log_path() -> Path:
        """The agent's log file, in the user's library, never the repository.

        Returns:
            Path: `~/Library/Logs/ragon-remote-tunnel.log`.
        """
        return Path.home() / "Library" / "Logs" / "ragon-remote-tunnel.log"

    @staticmethod
    def domain() -> str:
        """The launchd domain of the signed-in user's agents.

        Returns:
            str: `gui/<uid>`.
        """
        return f"gui/{os.getuid()}"

    # -- the key's mode ---------------------------------------------------------------------------

    @classmethod
    def key_problem(cls, key: Path | None = None) -> str | None:
        """Why the tunnel key may not be used, or None when it may.

        Args:
            key: The key file; the tunnel's own key by default.

        Returns:
            str | None: A sentence, or None. The key must be a regular file (not a link) of mode 0600 owned
            by this user, in a folder of mode 0700 owned by this user.
        """
        path = key or RemoteTunnel.key()
        try:
            info = path.lstat()
            folder = path.parent.lstat()
        except OSError:
            return "the tunnel key is missing"
        me = os.getuid()
        return cls._mode_problem(info, folder, me)

    @staticmethod
    def _mode_problem(info: os.stat_result, folder: os.stat_result, me: int) -> str | None:
        if not stat.S_ISREG(info.st_mode):
            return "the tunnel key is not a regular file"
        if stat.S_IMODE(info.st_mode) != KEY_MODE:
            return f"the tunnel key has mode {stat.S_IMODE(info.st_mode):04o}, not 0600"
        if info.st_uid != me or folder.st_uid != me:
            return "the tunnel key or its folder belongs to another user"
        if not stat.S_ISDIR(folder.st_mode) or stat.S_IMODE(folder.st_mode) != FOLDER_MODE:
            return "the key's folder is not a directory of mode 0700"
        return None

    # -- the plist --------------------------------------------------------------------------------

    @classmethod
    def arguments(cls, dns_name: str) -> list[str]:
        """The `ssh` command line the agent keeps running.

        Args:
            dns_name: The box's public DNS name.

        Returns:
            list[str]: The argument vector: the public page's two loopback forwards (TLS and the
            certificate's HTTP challenge) and nothing else; a Mac hosts no control plane (PW-62).

        Raises:
            LaunchdError: The name is not a plain lower-case DNS name.
        """
        try:
            name = RemotePublicRoute.server_name(dns_name)
        except Exception as error:
            raise LaunchdError(str(error)) from error
        ssh = shutil.which("ssh") or "/usr/bin/ssh"
        words = [
            ssh,
            "-N",
            "-i",
            str(RemoteTunnel.key()),
            "-F",
            "/dev/null",
            "-o",
            "BatchMode=yes",
            "-o",
            "IdentitiesOnly=yes",
            "-o",
            "ExitOnForwardFailure=yes",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=3",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            f"UserKnownHostsFile={RemoteTunnel.known_hosts()}",
        ]
        for forward in RemotePublicRoute.forwards():
            words += ["-R", forward]
        words.append(f"{BOX_TUNNEL_USER}@{name}")
        return words

    @classmethod
    def render_plist(cls, dns_name: str) -> bytes:
        """The agent's property list.

        Args:
            dns_name: The box's public DNS name.

        Returns:
            bytes: The XML property list. `RunAtLoad` starts it at sign-in, `KeepAlive` restarts it
            when ssh exits (a sleep closes the tunnel and ssh ends on wake; PW-66), the session type
            is `Aqua` so it runs in the user's login session only, never as root.

        Raises:
            LaunchdError: The name is not a plain lower-case DNS name.
        """
        log = str(cls.log_path())
        record = {
            "Label": LABEL,
            "ProgramArguments": cls.arguments(dns_name),
            "RunAtLoad": True,
            "KeepAlive": True,
            "ThrottleInterval": THROTTLE_SECONDS,
            "ProcessType": "Background",
            "LimitLoadToSessionType": "Aqua",
            "StandardOutPath": log,
            "StandardErrorPath": log,
        }
        return plistlib.dumps(record, fmt=plistlib.FMT_XML, sort_keys=True)

    # -- install, remove, state -------------------------------------------------------------------

    @classmethod
    def install(cls, dns_name: str) -> bool:
        """Writes the plist and loads the agent.

        Args:
            dns_name: The box's public DNS name.

        Returns:
            bool: True when launchd loaded and started it.

        Raises:
            LaunchdError: The name, the key's mode or the plist's path is unsafe; nothing was written.
        """
        data = cls.render_plist(dns_name)
        problem = cls.key_problem()
        if problem:
            raise LaunchdError(problem)
        path = cls.plist_path()
        path.parent.mkdir(parents=True, exist_ok=True)
        if path.is_symlink() or (path.exists() and not path.is_file()):
            raise LaunchdError("the agent's plist path is not a plain file")
        descriptor = os.open(
            path.with_suffix(".plist.new"),
            os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW,
            0o644,
        )
        with os.fdopen(descriptor, "wb") as handle:
            handle.write(data)
        path.with_suffix(".plist.new").replace(path)
        cls._run(["launchctl", "bootout", f"{cls.domain()}/{LABEL}"])
        loaded = cls._run(["launchctl", "bootstrap", cls.domain(), str(path)])
        started = cls._run(["launchctl", "kickstart", "-k", f"{cls.domain()}/{LABEL}"])
        return loaded.returncode == 0 and started.returncode == 0

    @classmethod
    def remove(cls) -> None:
        """Unloads the agent and deletes its plist; the key stays."""
        cls._run(["launchctl", "bootout", f"{cls.domain()}/{LABEL}"])
        cls.plist_path().unlink(missing_ok=True)

    @classmethod
    def state(cls) -> str:
        """The agent's state.

        Returns:
            str: `absent` without a plist; otherwise launchd's state word (`running`, `waiting`, …);
            `not loaded` when launchd does not know the label; `unknown` when it said nothing.
        """
        if not cls.plist_path().is_file():
            return STATE_ABSENT
        result = cls._run(["launchctl", "print", f"{cls.domain()}/{LABEL}"])
        if result.returncode != 0:
            return "not loaded"
        found = _STATE_LINE.search(result.stdout)
        return found.group("state") if found else "unknown"

    # -- status, sleep and wake -------------------------------------------------------------------

    @classmethod
    def asleep(cls, log: str) -> bool:
        """Whether the Mac slept more recently than it woke, from `pmset -g log` text.

        Args:
            log: The text of `pmset -g log`.

        Returns:
            bool: True when the last Sleep or Wake event is a sleep.
        """
        last = ""
        for line in log.splitlines():
            event = _POWER_EVENT.search(line)
            if event:
                last = event.group(1)
        return last == _SLEEP

    @classmethod
    def status_lines(cls, state: str, asleep: bool) -> list[str]:
        """What `ragon web public status` says on macOS.

        Args:
            state: `state()`.
            asleep: Whether the Mac is asleep (`asleep`).

        Returns:
            list[str]: Lines. The page is unreachable while the Mac sleeps and answers again on wake;
            after a reboot the listener returns only once the user signs in (PW-66). A state other
            than running is never reported as reachable.
        """
        lines = []
        if state == STATE_ABSENT:
            lines.append("the page is not served: no launchd agent is installed")
        elif asleep:
            lines.append("the page is unreachable while this Mac sleeps; it answers again on wake")
        elif state == STATE_RUNNING:
            lines.append("the page is reachable: the launchd agent is running")
        else:
            lines.append(f"the page is unreachable: the launchd agent is {state}")
        lines.append(
            "after a reboot the page returns only once you sign in: a launchd agent starts at sign-in, not at boot"
        )
        return lines

    # -- the PW-9 socket scan ---------------------------------------------------------------------

    @staticmethod
    def listeners(text: str) -> set[tuple[str, int]]:
        """The listening TCP sockets in `lsof -nP -iTCP -sTCP:LISTEN` output.

        Args:
            text: The tool's output.

        Returns:
            set[tuple[str, int]]: (address, port) pairs; `*` is every address. A line that cannot be
            read raises, so a changed format fails the check instead of hiding a socket.

        Raises:
            LaunchdError: A line mentions LISTEN but not in the expected form.
        """
        found: set[tuple[str, int]] = set()
        for line in text.splitlines():
            if _LISTEN not in line or line.startswith("COMMAND"):
                continue
            match = _LISTEN_LINE.match(line)
            if match is None:
                raise LaunchdError(f"cannot read a listening socket line: {line[:80]!r}")
            address, _, port = match.group("name").rpartition(":")
            if not port.isdigit() or not address:
                raise LaunchdError(f"cannot read a listening socket address: {line[:80]!r}")
            found.add((address, int(port)))
        return found

    @classmethod
    def new_exposed(cls, before: str, after: str) -> list[tuple[str, int]]:
        """Listeners that appeared on a non-loopback address between two scans.

        Args:
            before: The scan before the public listener was on.
            after: The scan with it on.

        Returns:
            list[tuple[str, int]]: Sorted new pairs whose address is not loopback; empty means PW-9 holds.

        Raises:
            LaunchdError: A scan cannot be read.
        """
        old = cls.listeners(before)
        return sorted(pair for pair in cls.listeners(after) - old if pair[0] not in _LOOPBACK)

    @classmethod
    def scan(cls) -> str:
        """Runs the macOS tool for listening sockets.

        Returns:
            str: Its output.

        Raises:
            LaunchdError: The tool failed; a scan that did not run is never a clean scan.
        """
        result = cls._run(["lsof", "-nP", "-iTCP", "-sTCP:LISTEN"])
        if result.returncode not in (0, 1):
            raise LaunchdError("the socket scan did not run")
        return result.stdout
