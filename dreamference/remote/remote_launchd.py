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
import socket
import stat
import subprocess
import tempfile
import time
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Final

from dreamference.node.node_settings import ROLE_PRIMARY, NodeSettings
from dreamference.remote.remote_launchd_error import LaunchdError
from dreamference.remote.remote_public_route import (
    NODE_HTTP_PORT,
    NODE_PUBLIC_PORT,
    RemotePublicRoute,
)
from dreamference.remote.remote_settings import BOX_TUNNEL_USER
from dreamference.remote.remote_tunnel import RemoteTunnel

MAX_PLIST_BYTES: Final[int] = 1 << 20

MACOS: Final[str] = "darwin"
CLOSE_TUNNEL: Final[str] = "close-tunnel"
LABEL: Final[str] = "ai.dreamference.ragon-remote-tunnel"
LISTENER_LABEL: Final[str] = "ai.dreamference.ragon-web-public"
RENEW_LABEL: Final[str] = "ai.dreamference.ragon-web-public-renew"
LISTENER_COMMAND: Final[tuple[str, ...]] = ("ragon", "web", "public", "serve")
LAUNCHCTL_NOT_FOUND: Final[int] = 113
_TOOLS: Final = {"launchctl": "/bin/launchctl", "lsof": "/usr/sbin/lsof", "pmset": "/usr/bin/pmset"}
READY_TIMEOUT_SECONDS: Final[float] = 2.0
SIGN_IN_NOTE: Final[str] = (
    "after a reboot the page returns only once you sign in: a launchd agent starts at sign-in, not at boot"
)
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
    r"^\t?state[ \t]*=[ \t]*(?P<state>\S+(?: \S+)*)[ \t]*$", re.MULTILINE
)
_POWER_EVENT: Final[re.Pattern[str]] = re.compile(r"\s(Sleep|Wake|DarkWake)\b")
_SLEEP: Final[str] = "Sleep"
_LSOF_HEADER: Final[str] = "COMMAND PID USER FD TYPE DEVICE SIZE/OFF NODE NAME"
_LOOPBACK: Final[frozenset[str]] = frozenset({"127.0.0.1", "[::1]", "localhost"})


class RemoteLaunchd:
    """The tunnel's launchd agent."""

    @classmethod
    def _run(cls, argv: list[str]) -> subprocess.CompletedProcess:
        try:
            return subprocess.run(
                [_TOOLS[argv[0]], *argv[1:]],
                capture_output=True,
                text=True,
                timeout=60,
                check=False,
            )
        except (OSError, subprocess.SubprocessError) as error:
            return subprocess.CompletedProcess(argv, 127, "", str(error))

    @classmethod
    def _connect(cls, port: int) -> bool:
        """Whether something accepts a TCP connection on 127.0.0.1:port; the seam the tests replace."""
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=READY_TIMEOUT_SECONDS):
                return True
        except OSError:
            return False

    @classmethod
    def ready(cls) -> bool:
        """The local readiness check: the loopback listener accepts connections.

        Returns:
            bool: True only when the public listener's loopback port answers now.
        """
        return cls.owns_listener(NODE_PUBLIC_PORT) and cls._connect(NODE_PUBLIC_PORT)

    @classmethod
    def listener_pid(cls) -> str | None:
        """The PID reported by launchd for its running public listener."""
        job = cls._run(["launchctl", "print", f"{cls.domain()}/{LISTENER_LABEL}"])
        state = _STATE_LINE.search(job.stdout or "")
        pids = re.findall(r"^\t?pid = ([1-9][0-9]*)[ \t]*$", job.stdout or "", re.MULTILINE)
        return (
            pids[0]
            if not job.returncode and state and state["state"] == STATE_RUNNING and len(pids) == 1
            else None
        )

    @classmethod
    def owns_listener(cls, port: int) -> bool:
        """Checks that the running launchd job owns exactly the expected loopback socket."""
        pid = cls.listener_pid()
        if pid is None:
            return False
        scan = cls._run(["lsof", "-nP", "-a", "-p", pid, f"-iTCP:{port}", "-sTCP:LISTEN", "-Fpn"])
        if scan.returncode or scan.stderr:
            return False
        fields = scan.stdout.splitlines()
        processes = [field for field in fields if field.startswith("p")]
        endpoints = [field for field in fields if field.startswith("n")]
        return (
            processes == [f"p{pid}"]
            and endpoints == [f"n127.0.0.1:{port}"]
            and all(field.startswith(("p", "n", "f")) for field in fields)
            and cls.listener_pid() == pid
        )

    @classmethod
    def wait_for_listener(cls, port: int) -> bool:
        """Wait briefly for launchd to start the process and for that process to bind."""
        deadline = time.monotonic() + 10
        while not cls.owns_listener(port):
            if time.monotonic() >= deadline:
                return False
            time.sleep(0.2)
        return True

    @staticmethod
    def plist_path(label: str = LABEL) -> Path:
        """Where an agent's property list is written.

        Args:
            label: The agent's label; the tunnel's by default.

        Returns:
            Path: `~/Library/LaunchAgents/<label>.plist`, computed at call time.
        """
        return Path.home() / "Library" / "LaunchAgents" / f"{label}.plist"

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
    def arguments(cls, dns_name: str, *, challenge_only: bool = False) -> list[str]:
        """The `ssh` command line the agent keeps running.

        Args:
            dns_name: The box's public DNS name.
            challenge_only: Forward only the HTTP challenge until the issued certificate is ready.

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
        ssh = "/usr/bin/ssh"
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
        tls, challenge = RemotePublicRoute.forwards()
        for forward in (challenge,) if challenge_only else (tls, challenge):
            words += ["-R", forward]
        words.append(f"{BOX_TUNNEL_USER}@{name}")
        return words

    @classmethod
    def render_plist(cls, dns_name: str, *, challenge_only: bool = False) -> bytes:
        """The agent's property list.

        Args:
            dns_name: The box's public DNS name.
            challenge_only: Forward only the HTTP challenge until the issued certificate is ready.

        Returns:
            bytes: The XML property list. `RunAtLoad` starts it at sign-in, `KeepAlive` restarts it
            when ssh exits (a sleep closes the tunnel and ssh ends on wake; PW-66), the session type
            is `Aqua` so it runs in the user's login session only, never as root.

        Raises:
            LaunchdError: The name is not a plain lower-case DNS name.
        """
        name = RemotePublicRoute.server_name(dns_name)
        activation = [
            str(Path.home() / ".local/bin/ragon-admin"),
            "web",
            "public",
            "activate-tunnel",
            name,
        ]
        if challenge_only:
            activation.append("--challenge-only")
        log = str(cls.log_path())
        record = {
            "Label": LABEL,
            "ProgramArguments": activation,
            "RunAtLoad": True,
            "KeepAlive": True,
            "ThrottleInterval": THROTTLE_SECONDS,
            "ProcessType": "Background",
            "LimitLoadToSessionType": "Aqua",
            "StandardOutPath": log,
            "StandardErrorPath": log,
        }
        return plistlib.dumps(record, fmt=plistlib.FMT_XML, sort_keys=True)

    @classmethod
    def listener_arguments(cls, public_name: str) -> list[str]:
        """The command the listener's agent keeps running: the foreground public server on loopback.

        Args:
            public_name: The public page's configured name.

        Returns:
            list[str]: `ragon web public serve <name>`, the program
            resolved to its full path. The port is the one the tunnel forwards to and `ready` checks.

        Raises:
            LaunchdError: The name is not a plain lower-case DNS name.
        """
        try:
            name = RemotePublicRoute.server_name(public_name)
        except Exception as error:
            raise LaunchdError(str(error)) from error
        program, *rest = LISTENER_COMMAND
        return [
            str(Path.home() / ".local/bin" / program),
            *rest,
            name,
            str(NODE_PUBLIC_PORT),
        ]

    @classmethod
    def render_listener_plist(cls, public_name: str) -> bytes:
        """The listener agent's property list: same user session, started at sign-in, kept alive.

        Args:
            public_name: The public page's configured name.

        Returns:
            bytes: The XML property list.
        """
        log = str(cls.log_path())
        record = {
            "Label": LISTENER_LABEL,
            "ProgramArguments": cls.listener_arguments(public_name),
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

    @staticmethod
    def _write_plist(path: Path, data: bytes) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as handle:
            temporary = Path(handle.name)
            try:
                handle.write(data)
                handle.flush()
                temporary.replace(path)
            finally:
                temporary.unlink(missing_ok=True)

    @classmethod
    def _install_one(cls, label: str, data: bytes) -> bool:
        path = cls.plist_path(label)
        cls._write_plist(path, data)
        loaded = cls._run(["launchctl", "bootstrap", cls.domain(), str(path)])
        if loaded.returncode != 0:
            return False
        if label == RENEW_LABEL:
            return True
        started = cls._run(["launchctl", "kickstart", "-k", f"{cls.domain()}/{label}"])
        return started.returncode == 0

    @classmethod
    def _snapshot(cls, labels: tuple[str, ...]) -> dict[str, tuple[str, bytes | None, bool]]:
        previous = {}
        for label in labels:
            path = cls.plist_path(label)
            if path.is_symlink() or (path.exists() and not path.is_file()):
                raise LaunchdError("the agent's plist path is not a plain file")
            from dreamference.remote.remote_public_web_settings import read_plain_file

            try:
                data = read_plain_file(path, MAX_PLIST_BYTES)
            except FileNotFoundError:
                data = None
            except (OSError, ValueError) as error:
                raise LaunchdError(
                    f"the agent's plist cannot be read as a plain file ({error})"
                ) from error
            loaded = cls._is_loaded(label)
            if loaded and data is None:
                raise LaunchdError(f"the loaded job {label} has no plist to restore")
            previous[label] = (label, data, loaded)
        return previous

    @classmethod
    def install(cls, dns_name: str, public_name: str, *, challenge_only: bool = False) -> bool:
        """Writes both plists (the listener's and the tunnel's) and loads and starts both agents.

        The listener goes first and the tunnel is not started when it failed. When either fails, or
        anything raises, this attempt's jobs are unloaded and its plists removed (or the earlier
        ones restored), so no RunAtLoad plist of a failed pair stays behind.

        Args:
            dns_name: The box's public DNS name.
            challenge_only: Forward only the HTTP challenge until the issued certificate is ready.
            public_name: The public page's configured name; it must differ from the box's.

        Returns:
            bool: True when launchd loaded and started both; False after a failed attempt was undone.

        Raises:
            LaunchdError: The names, the key's mode or a plist's path is unsafe (nothing was written),
            or a failed attempt could not be undone.
        """
        try:
            RemotePublicRoute.names(dns_name, public_name)
        except Exception as error:
            raise LaunchdError(str(error)) from error
        if NodeSettings.role() != ROLE_PRIMARY:
            raise LaunchdError("only a primary node can serve the public page")
        tunnel = cls.render_plist(dns_name, challenge_only=challenge_only)
        listener = cls.render_listener_plist(public_name)
        problem = cls.key_problem()
        if problem:
            raise LaunchdError(problem)
        return cls._install_jobs(((LISTENER_LABEL, listener), (LABEL, tunnel)))

    @classmethod
    @contextmanager
    def _plist_lock(cls) -> Iterator[None]:
        """Serializes the snapshot, launchctl updates and rollback in the user's agent directory."""
        import fcntl

        folder = cls.plist_path().parent
        folder.mkdir(parents=True, mode=0o700, exist_ok=True)
        descriptor = os.open(folder, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            info = os.fstat(descriptor)
            if info.st_uid != os.getuid() or stat.S_IMODE(info.st_mode) & 0o022:
                raise LaunchdError("the launch agent directory is writable by another user")
            fcntl.flock(descriptor, fcntl.LOCK_EX)
            yield
        finally:
            os.close(descriptor)

    @classmethod
    def _install_jobs(cls, jobs: tuple[tuple[str, bytes], ...]) -> bool:
        with cls._plist_lock():
            return cls._replace_jobs(jobs)

    @classmethod
    def _replace_jobs(cls, jobs: tuple[tuple[str, bytes], ...]) -> bool:
        previous = cls._snapshot(tuple(label for label, _ in jobs))
        touched: list[tuple[str, bytes | None, bool]] = []
        failed = False
        try:
            for label, data in jobs:
                if previous[label][2]:
                    cls._unload(label)
                touched.append(previous[label])
                if not cls._install_one(label, data) or (
                    label == LISTENER_LABEL and not cls.wait_for_listener(NODE_HTTP_PORT)
                ):
                    failed = True
                    break
        except BaseException:
            # one rollback per attempt; an undo failure replaces the error and is not repeated
            cls._undo(touched)
            raise
        if failed:
            cls._undo(touched)
            return False
        return True

    @classmethod
    def _restore(cls, path: Path, previous: bytes | None, loaded_before: bool) -> bool:
        if previous is None:
            path.unlink(missing_ok=True)
            return True
        cls._write_plist(path, previous)
        if not loaded_before:
            return True
        return cls._run(["launchctl", "bootstrap", cls.domain(), str(path)]).returncode == 0

    @classmethod
    def _undo(cls, touched: list[tuple[str, bytes | None, bool]]) -> None:
        """Takes back an attempt: unloads each job, then restores its earlier plist and loaded state.

        Args:
            touched: (label, the plist it had before or None, whether it was loaded before) for every
            job the attempt reached.

        Raises:
            LaunchdError: A job could not be unloaded and is still loaded (its plist was kept), or a
            job that was loaded before could not be loaded again.
        """
        stuck = []
        lost = []
        damaged = []
        for label, previous, loaded_before in reversed(touched):
            path = cls.plist_path(label)
            try:
                cls._unload(label)
            except LaunchdError:
                stuck.append(label)
                continue
            try:
                if not cls._restore(path, previous, loaded_before):
                    lost.append(label)
            except OSError:
                damaged.append(label)
        problems = []
        if stuck:
            problems.append(f"could not unload {', '.join(stuck)}; its plist was kept")
        if damaged:
            problems.append(f"could not restore the plist for {', '.join(damaged)}")
        if lost:
            problems.append(f"could not load {', '.join(lost)} again")
        if problems:
            raise LaunchdError(f"the failed install {'; and '.join(problems)}")

    @staticmethod
    def _not_found(result: subprocess.CompletedProcess, label: str) -> bool:
        diagnostic = f'Could not find service "{label}" in domain for user gui: {os.getuid()}'
        return (
            result.returncode == LAUNCHCTL_NOT_FOUND
            and not (result.stdout or "").strip()
            and (result.stderr or "").strip() in (diagnostic, f"Bad request.\n{diagnostic}")
        )

    @classmethod
    def _is_loaded(cls, label: str) -> bool:
        """Whether launchd has the job loaded.

        Raises:
            LaunchdError: `launchctl print` failed for any reason other than the explicit
            service-not-found result.
        """
        found = cls._run(["launchctl", "print", f"{cls.domain()}/{label}"])
        if found.returncode == 0:
            return True
        if cls._not_found(found, label):
            return False
        raise LaunchdError(f"launchd could not tell whether {label} is loaded")

    @classmethod
    def _unload(cls, label: str) -> None:
        """Unloads one agent; a failure stands unless launchd explicitly says the job is not there.

        Raises:
            LaunchdError: bootout failed and the job is still loaded, or `launchctl print` failed for
            any reason other than the explicit service-not-found result (a permission or domain error).
        """
        target = f"{cls.domain()}/{label}"
        result = cls._run(["launchctl", "bootout", target])
        if result.returncode == 0:
            return
        found = cls._run(["launchctl", "print", target])
        if found.returncode == 0:
            raise LaunchdError(f"launchd did not unload {label}; its plist was kept")
        if cls._not_found(found, label):
            return
        raise LaunchdError(f"launchd could not tell whether {label} is loaded; its plist was kept")

    @classmethod
    def remove_tunnel(cls) -> None:
        """Stops the route when the public listener closes under the air-gap policy."""
        with cls._plist_lock():
            cls._unload(LABEL)
            cls.plist_path(LABEL).unlink(missing_ok=True)

    @classmethod
    def remove(cls) -> None:
        """Unloads both agents, then deletes their plists; the key stays.

        Raises:
            LaunchdError: An agent could not be unloaded and is still loaded; no plist was deleted.
        """
        with cls._plist_lock():
            for label in (LABEL, LISTENER_LABEL):
                cls._unload(label)
            for label in (LABEL, LISTENER_LABEL):
                cls.plist_path(label).unlink(missing_ok=True)

    @classmethod
    def state(cls, label: str = LABEL) -> str:
        """An agent's state.

        Args:
            label: The agent's label; the tunnel's by default.

        Returns:
            str: The loaded job state, or `unknown` when it cannot be read. An explicitly missing
            job is `not loaded` with an installed plist and `absent` otherwise.
        """
        result = cls._run(["launchctl", "print", f"{cls.domain()}/{label}"])
        if cls._not_found(result, label):
            return "not loaded" if cls.plist_path(label).is_file() else STATE_ABSENT
        if result.returncode != 0:
            return "unknown"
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
    def status_lines(
        cls, state: str, asleep: bool, *, listener_state: str, ready: bool
    ) -> list[str]:
        """What `ragon web public status` says on macOS.

        Args:
            state: `state()`, the tunnel's.
            asleep: Whether the Mac is asleep (`asleep`).
            listener_state: `state(LISTENER_LABEL)`.
            ready: `ready()`, the loopback listener answered a connection.

        Returns:
            list[str]: Lines. The page is unreachable while the Mac sleeps and answers again on wake;
            after a reboot the listener returns only once the user signs in (PW-66). A state other
            than running, a listener that is not running or does not answer locally is never reported
            as reachable.
        """
        lines = []
        if state == STATE_ABSENT:
            lines.append("the page is not served: no launchd agent is installed")
        elif asleep:
            lines.append("the page is unreachable while this Mac sleeps; it answers again on wake")
        elif state != STATE_RUNNING:
            lines.append(f"the page is unreachable: the launchd agent is {state}")
        elif listener_state != STATE_RUNNING:
            lines.append(
                f"the page is unreachable: the listener's launchd agent is {listener_state}"
            )
        elif not ready:
            lines.append("the page is unreachable: the local listener does not answer on loopback")
        else:
            lines.append(
                "the page is reachable: the launchd agents are running and the listener answers"
            )
        lines.append(SIGN_IN_NOTE)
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
            if not line.strip() or line.split() == _LSOF_HEADER.split():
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
            LaunchdError: The tool failed, wrote diagnostics or gave partial output; only exit 0
            without diagnostics, or exit 1 with nothing at all (no listener), is a clean scan.
        """
        result = cls._run(["lsof", "-nP", "-iTCP", "-sTCP:LISTEN"])
        if result.returncode not in (0, 1):
            raise LaunchdError("the socket scan did not run")
        if (result.stderr or "").strip():
            raise LaunchdError("the socket scan reported errors: its result is incomplete")
        if result.returncode == 1 and result.stdout.strip():
            raise LaunchdError(
                "the socket scan failed with partial output: its result is incomplete"
            )
        if result.returncode == 0 and not cls.listeners(result.stdout):
            raise LaunchdError(
                "the successful socket scan returned no records: its result is incomplete"
            )
        return result.stdout
