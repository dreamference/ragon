"""The real advisor engine: one detached `ragon-glm53-pair` stage process per box."""

import json
import os
import signal
import socket
import subprocess
import sys
import time
import urllib.request
from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.advisor.state import AdvisorState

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
        identity: Callable[[int], str] | None = None,
    ) -> None:
        """Binds the state directory and the seams.

        Args:
            root (Path): The advisor state directory.
            peer_address (Callable[[], str | None]): The address the peer answers at now.
            binary (str): The engine's stage program.
            spawn (Callable | None): Starts argv, logging to a path; returns the pid.
            alive (Callable | None): Whether a pid is a running process.
            identity (Callable | None): A token that names the process behind a pid (its start
                time); the pid file keeps it, so a reused pid is never taken for the engine.
        """
        self.root = root
        self.peer_address = peer_address
        self.binary = binary
        self._spawn = spawn or self._spawn_detached
        self._alive = alive or self._pid_alive
        self._identity = identity or self._process_identity
        self.port = SERVE_PORT  # the loopback port served on; replaceable
        self.link_port = LINK_PORT  # the stage-1 link port; replaceable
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

    @staticmethod
    def _process_identity(pid: int) -> str:
        """The start time of `pid` ("" when it cannot be read): fixed for the life of a process."""
        try:
            return Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[19]
        except (OSError, IndexError):
            pass
        try:
            done = subprocess.run(
                ["ps", "-o", "lstart=", "-p", str(pid)],
                capture_output=True, text=True, timeout=5, check=False,
            )  # fmt: skip
        except (OSError, subprocess.SubprocessError):
            return ""
        return done.stdout.strip()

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
            return [*base, "--layers", layers, "--listen", str(self.link_port), *link]
        address = self.peer_address()
        if not address:
            raise RuntimeError("the peer is not on the network")
        layers = f"0-{FIRST_LAYER_OF_HALF_1 - 1}"
        return [*base, "--layers", layers, "--peer", f"{address}:{self.link_port}", *link]

    def command(self, stage_argv: list[str], model_dir: Path, half: int) -> list[str]:
        """What is spawned: half 0 runs the HTTP front over the stage command, half 1 the stage itself."""
        if half == 1:
            return stage_argv
        return [
            sys.executable, "-m", "dreamference.advisor.http_server",
            "--stage-argv", json.dumps(stage_argv),
            "--ckpt", str(model_dir),
            "--port", str(self.port),
        ]  # fmt: skip

    def _pid(self) -> int | None:
        """The saved engine pid, only while it still names the process that was started."""
        try:
            pid_text, _, token = (self.root / PID_NAME).read_text().strip().partition(" ")
            pid = int(pid_text)
        except (OSError, ValueError):
            return None
        return pid if self._identity(pid) == token else None

    def load(self, model_dir: Path, half: int) -> None:
        """Starts this box's half; an engine already running is stopped first.

        Raises:
            RuntimeError: The command could not be built or the process died at once.
        """
        argv = self.argv(model_dir, half)
        self.unload()
        self.root.mkdir(parents=True, exist_ok=True, mode=0o700)
        pid = self._spawn(self.command(argv, model_dir, half), self.root / LOG_NAME)
        (self.root / PID_NAME).write_text(
            f"{pid} {self._identity(pid)}".strip(), encoding="utf-8"
        )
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
        """Half 0 serves HTTP on loopback (no CA); half 1 only listens for the link, so no address."""
        if self.half() == 1:
            return "", ""
        return f"http://{SERVE_HOST}:{self.port}", ""

    def half(self) -> int | None:
        """The half this box runs, from the state file (None when not set up)."""
        half = AdvisorState.read(self.root).half
        return half if half in (0, 1) else None

    def healthy(self) -> bool:
        """True while the process runs AND it is ready: half 0 answers `/v1/models` ready, half 1 listens."""
        pid = self._pid()
        if pid is None or not self._alive(pid):
            return False
        if self.half() == 1:
            return self.serving(SERVE_HOST, self.link_port)
        return self.ready()

    def ready(self) -> bool:
        """Whether GET /v1/models on the endpoint answers 200 with a ready model."""
        try:
            with urllib.request.urlopen(
                f"http://{SERVE_HOST}:{self.port}/v1/models", timeout=PROBE_TIMEOUT_S
            ) as r:
                model = json.load(r)["data"][0]
        except (OSError, ValueError, KeyError, IndexError, TypeError):
            return False
        return model.get("state") in (None, "ready")
