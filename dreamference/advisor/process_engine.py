"""The real advisor engine: one detached `ragon-glm53-pair` stage process per box."""

import os
import signal
import socket
import subprocess
import time
from collections.abc import Callable
from pathlib import Path
from typing import Final

ENGINE_BINARY: Final[str] = "ragon-glm53-pair"
FIRST_LAYER_OF_HALF_1: Final[int] = 24
LAST_LAYER: Final[int] = 44
LINK_PORT: Final[int] = 7611
SERVE_HOST: Final[str] = "127.0.0.1"
SERVE_PORT: Final[int] = 8730
PROBE_TIMEOUT_S: Final[float] = 2.0
STOP_WAIT_S: Final[float] = 10.0
ZOMBIE: Final[str] = "Z"
PID_NAME: Final[str] = "engine.pid"
LOG_NAME: Final[str] = "engine.log"
KEY_NAME: Final[str] = "link.key"
PEERS_NAME: Final[str] = "link.peers"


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
    ) -> None:
        """Binds the state directory and the seams.

        Args:
            root (Path): The advisor state directory.
            peer_address (Callable[[], str | None]): The address the peer answers at now.
            binary (str): The engine's stage program.
            spawn (Callable | None): Starts argv, logging to a path; returns the pid.
            alive (Callable | None): Whether a pid is a running process.
        """
        self.root = root
        self.peer_address = peer_address
        self.binary = binary
        self._spawn = spawn or self._spawn_detached
        self._alive = alive or self._pid_alive
        self.port = SERVE_PORT  # the loopback port served on; replaceable
        self.serving: Callable[[str, int], bool] = self._port_open  # seam: does (host, port) answer

    @staticmethod
    def _port_open(host: str, port: int) -> bool:
        try:
            with socket.create_connection((host, port), timeout=PROBE_TIMEOUT_S):
                return True
        except OSError:
            return False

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
        try:
            return int((self.root / PID_NAME).read_text().strip())
        except (OSError, ValueError):
            return None

    def load(self, model_dir: Path, half: int) -> None:
        """Starts this box's half; an engine already running is stopped first.

        Raises:
            RuntimeError: The command could not be built or the process died at once.
        """
        argv = self.argv(model_dir, half)
        self.unload()
        self.root.mkdir(parents=True, exist_ok=True, mode=0o700)
        pid = self._spawn(argv, self.root / LOG_NAME)
        (self.root / PID_NAME).write_text(str(pid), encoding="utf-8")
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
            if self._alive(pid):
                os.kill(pid, signal.SIGKILL)
        (self.root / PID_NAME).unlink(missing_ok=True)

    def endpoint(self) -> tuple[str, str]:
        """The local address the engine serves on and no CA (the stage listens on loopback)."""
        return f"http://{SERVE_HOST}:{self.port}", ""

    def healthy(self) -> bool:
        """True while the process runs AND its serving endpoint accepts a connection."""
        pid = self._pid()
        return pid is not None and self._alive(pid) and self.serving(SERVE_HOST, self.port)
