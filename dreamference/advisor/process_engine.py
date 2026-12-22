"""The real advisor engine: one detached `ragon-glm53-pair` stage process per box."""

import os
import signal
import subprocess
import time
from collections.abc import Callable
from pathlib import Path
from typing import Final

ENGINE_BINARY: Final[str] = "ragon-glm53-pair"
FIRST_LAYER_OF_HALF_1: Final[int] = 24
LAST_LAYER: Final[int] = 44
LINK_PORT: Final[int] = 7611
STOP_WAIT_S: Final[float] = 10.0
ZOMBIE: Final[str] = "Z"
PID_NAME: Final[str] = "engine.pid"
LOG_NAME: Final[str] = "engine.log"
KEY_NAME: Final[str] = "link.key"
PEERS_NAME: Final[str] = "link.peers"
IDENTITY_FIELD: Final[int] = 19  # starttime, counted from the field after the command name
PS_TIMEOUT_S: Final[int] = 5


class ProcessAdvisorEngine:
    """Starts this box's stage as a detached process and finds it again by its pid file.

    Setup, status and remove are separate commands, so the engine's identity lives in
    `<root>/engine.pid`, not in this object. Half 1 listens, half 0 dials the peer.
    """

    def __init__(
        self,
        root: Path,
        peer_address: Callable[[], str | None],
        binary: str = ENGINE_BINARY,
        spawn: Callable[[list[str], Path], int] | None = None,
        alive: Callable[[int], bool] | None = None,
        identity: Callable[[int], str | None] | None = None,
    ) -> None:
        """Binds the state directory and the seams.

        Args:
            root (Path): The advisor state directory.
            peer_address (Callable[[], str | None]): The address the peer answers at now.
            binary (str): The engine's stage program.
            spawn (Callable | None): Starts argv, logging to a path; returns the pid.
            alive (Callable | None): Whether a pid is a running process.
            identity (Callable | None): The process's start identity (None when it is gone).
        """
        self.root = root
        self.peer_address = peer_address
        self.binary = binary
        self._spawn = spawn or self._spawn_detached
        self._alive = alive or self._pid_alive
        self._identity = identity or self._start_identity

    @staticmethod
    def _spawn_detached(argv: list[str], log: Path) -> int:
        with log.open("ab") as out:
            child = subprocess.Popen(
                argv,
                stdin=subprocess.DEVNULL,
                stdout=out,
                stderr=out,
                start_new_session=True,
            )
        return child.pid

    @staticmethod
    def _pid_alive(pid: int) -> bool:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return False
        except PermissionError:
            return True
        try:  # a zombie of ours is not running
            return Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0] != ZOMBIE
        except (OSError, IndexError):
            return True

    @staticmethod
    def _start_identity(pid: int) -> str | None:
        """The process's start time as the system reports it; a reused pid has another one."""
        try:
            return Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[IDENTITY_FIELD]
        except (OSError, IndexError):
            pass
        try:
            done = subprocess.run(
                ["ps", "-o", "lstart=", "-p", str(pid)],
                capture_output=True,
                text=True,
                timeout=PS_TIMEOUT_S,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            return None
        return done.stdout.strip() or None

    def argv(self, model_dir: Path, half: int) -> list[str]:
        """The stage command of `half`.

        Raises:
            RuntimeError: The link key files are missing, or half 0 has no peer address.
        """
        key, peers = self.root / KEY_NAME, self.root / PEERS_NAME
        if not (key.is_file() and peers.is_file()):
            raise RuntimeError(f"the pair link files {KEY_NAME} and {PEERS_NAME} are missing")
        link = ["--link-key", str(key), "--link-peers", str(peers)]
        base = [self.binary, "--ckpt", str(model_dir), "--stage", str(half)]
        if half == 1:
            layers = f"{FIRST_LAYER_OF_HALF_1}-{LAST_LAYER}"
            return [*base, "--layers", layers, "--listen", str(LINK_PORT), *link]
        address = self.peer_address()
        if not address:
            raise RuntimeError("the peer is not on the network")
        layers = f"0-{FIRST_LAYER_OF_HALF_1 - 1}"
        return [*base, "--layers", layers, "--peer", f"{address}:{LINK_PORT}", *link]

    def _pid(self) -> int | None:
        """The saved pid, only while it is still the process this engine started.

        The pid file holds `<pid> <start identity>`; a pid that now names another process (the
        engine died and the number was reused), or a file without an identity, is stale: it is
        never signalled and never counts as healthy.
        """
        try:
            pid_text, _, saved = (self.root / PID_NAME).read_text().strip().partition(" ")
            pid = int(pid_text)
        except (OSError, ValueError):
            return None
        if not saved or self._identity(pid) != saved:
            return None
        return pid

    def load(self, model_dir: Path, half: int) -> None:
        """Starts this box's half; an engine already running is stopped first.

        Raises:
            RuntimeError: The command could not be built or the process died at once.
        """
        argv = self.argv(model_dir, half)
        self.unload()
        self.root.mkdir(parents=True, exist_ok=True, mode=0o700)
        pid = self._spawn(argv, self.root / LOG_NAME)
        started = self._identity(pid) or ""
        (self.root / PID_NAME).write_text(f"{pid} {started}".strip(), encoding="utf-8")
        if not self._alive(pid):
            raise RuntimeError(f"the engine stopped at start; see {self.root / LOG_NAME}")

    def unload(self) -> None:
        """Stops the engine process, if any, and forgets its pid."""
        pid = self._pid()
        if pid is not None and self._alive(pid):
            os.kill(pid, signal.SIGTERM)
            deadline = time.monotonic() + STOP_WAIT_S
            while self._alive(pid) and time.monotonic() < deadline:
                time.sleep(0.1)
            if self._alive(pid) and self._pid() == pid:
                os.kill(pid, signal.SIGKILL)
        (self.root / PID_NAME).unlink(missing_ok=True)

    def healthy(self) -> bool:
        """True while the engine process runs."""
        pid = self._pid()
        return pid is not None and self._alive(pid)
