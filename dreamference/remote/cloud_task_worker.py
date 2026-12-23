"""The container runtime a Linux cloud task runs in, and its one way out (tracker #1337).

The worker is an ordinary user and changes nothing on the machine: no root, no system unit, no sudo
rule. A task's container comes from rootless podman, or from the machine's docker where this user may
use it. Many nodes have an AppArmor rule that lets an ordinary program make no user namespace; docker
needs none, and podman has a profile for it.

A task's container has no network at all, only its own loopback. In place of one it gets a folder with
a socket, where `ModelRelay` answers from this process: that is the only thing outside the container a
task can talk to, and it ends with the worker, however that ends.
"""

import contextlib
import os
import shutil
import socket
import subprocess
import tempfile
from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.remote.cloud_task_relay import CONNECTIONS, ModelRelay
from dreamference.remote.cloud_task_rules import STEP_TIMEOUT_S, TASK_LABEL

PODMAN: Final[str] = "podman"
DOCKER: Final[str] = "docker"
ROOT: Final[str] = "root"  # what refuses in place of a runtime
RUNTIMES: Final[tuple[str, ...]] = (PODMAN, DOCKER)
RELAY_PORT: Final[int] = 8000  # on the container's loopback
RELAY_DIR: Final[str] = "/relay"
SOCKET_NAME: Final[str] = "gate.sock"
NO_DNS: Final[str] = "resolv.conf"  # empty: docker would put the machine's own in
ASK_TIMEOUT_S: Final[float] = 30.0
STOP_TIMEOUT_S: Final[float] = 60.0
ERROR_LIMIT: Final[int] = 400
KEPT_ENV: Final[tuple[str, ...]] = ("PATH", "HOME", "XDG_RUNTIME_DIR", "USER", "LOGNAME")
# Neither runtime reads this user's settings for a task: docker's could name another machine or put a
# proxy with its password in the container, podman's could mount folders or pass the environment on.
OWN_SETTINGS: Final[dict[str, str]] = {
    "DOCKER_CONFIG": "/nonexistent",
    "DOCKER_CONTEXT": "default",
    "CONTAINERS_CONF": os.devnull,
}
NO_ROUTE: Final[int] = 43
INNER_TIMEOUT_S: Final[float] = STEP_TIMEOUT_S + 60.0
# The first process of every container of a task: it joins the loopback port `ragon` is told to the
# socket, then runs the command. The time limit is for a worker that was killed: docker's containers
# do not end with the program that started them. It is later than the worker's own, which says why.
ENTRY: Final[str] = f"""
socat TCP-LISTEN:{RELAY_PORT},bind=127.0.0.1,fork,max-children={CONNECTIONS} \
UNIX-CONNECT:{RELAY_DIR}/{SOCKET_NAME} < /dev/null > /dev/null 2>&1 &
tries=0
until grep -q ' 0100007F:{RELAY_PORT:04X} 00000000:0000 0A ' /proc/net/tcp; do
  tries=$((tries + 1))
  if [ "$tries" -gt 100 ]; then echo "no way to the model" >&2; exit {NO_ROUTE}; fi
  sleep 0.05
done
exec timeout --kill-after=10 {INNER_TIMEOUT_S:.0f} "$@"
"""


def client_environment() -> dict[str, str]:
    """What the runtime's own program is started with; none of it reaches the container."""
    kept = {name: os.environ[name] for name in KEPT_ENV if name in os.environ}
    return {**kept, **OWN_SETTINGS}


def run_short(command: list[str]) -> subprocess.CompletedProcess[str]:
    """Run one short command of a runtime; one that does not start or end has the code 1."""
    try:
        return subprocess.run(
            command,
            env=client_environment(),
            cwd="/",
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            errors="replace",
            timeout=ASK_TIMEOUT_S,
            check=False,
        )
    except (OSError, subprocess.SubprocessError) as error:
        return subprocess.CompletedProcess(command, 1, "", type(error).__name__)


def ask(command: list[str]) -> tuple[int, str]:
    """Run one short command of a runtime: its exit code and what it said on stderr."""
    done = run_short(command)
    return done.returncode, " ".join(done.stderr.split())[-ERROR_LIMIT:]


def clear_containers(task_id: str, runtime: str) -> bool:
    """End the containers of a task whose worker is gone, by the task's label.

    Args:
        task_id: The task.
        runtime: The one it was claimed with: only when that one has answered is nothing left.

    Returns:
        bool: True when no container of the task is left.
    """
    cleared = True
    for program in filter(shutil.which, RUNTIMES):
        wanted = f"label={TASK_LABEL}={task_id}"
        listed = run_short([program, "ps", "--all", "--quiet", "--filter", wanted])
        if listed.returncode:
            cleared = cleared and program != runtime
        for name in listed.stdout.split() if listed.returncode == 0 else ():
            cleared = ask([program, "rm", "--force", "--volumes", name])[0] == 0 and cleared
    return cleared


def find_runtime(
    which: Callable[[str], str | None] = shutil.which,
) -> tuple[str | None, dict[str, str]]:
    """The runtime this user can use, or None with what each installed one said.

    Root is refused: docker would then run a task as the machine's root.
    """
    if os.getuid() == 0:
        return None, {ROOT: "Cloud tasks do not run as root."}
    said = {}
    for program in RUNTIMES:
        if which(program) is None:
            continue
        code, error = ask([program, "ps", "--quiet"])
        if code == 0:
            return program, {}
        said[program] = error or f"exit code {code}"
    return None, said


class TaskWorker:
    """One task's runtime and relay, from `start` to `stop`."""

    def __init__(self, gate: tuple[str, int], folder: Path) -> None:
        """Set up.

        Args:
            gate: The primary's gate on this machine's loopback, for the relay.
            folder: A private folder of this user, where the relay's own folder is made.
        """
        self.gate = gate
        self.folder = folder
        self.runtime: str | None = None
        self.relay: ModelRelay | None = None
        self.relay_folder: Path | None = None
        self.error: OSError | None = None  # why the relay did not open

    @staticmethod
    def relay_prefix(name: str) -> str:
        """How the relay's folder of a container starts; no task's id has a dot in it."""
        return f".relay-{name}."

    def start(self, name: str = "") -> bool:
        """Find the runtime and open the relay; False when a task cannot be isolated here.

        Args:
            name: The task's container, by which the relay's folder is found if this worker dies.
        """
        self.runtime, _ = find_runtime()
        if self.runtime is None:
            return False
        try:
            self._listen(name)
        except OSError as error:
            self.error = error
            self._close()
            return False
        return True

    def _listen(self, name: str) -> None:
        self.relay_folder = Path(tempfile.mkdtemp(prefix=self.relay_prefix(name), dir=self.folder))
        (self.relay_folder / NO_DNS).touch(mode=0o444)
        listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        handle = os.open(self.relay_folder, os.O_RDONLY | os.O_DIRECTORY)
        try:
            # Through the open folder: a socket's path may only be about 100 bytes long.
            listener.bind(f"/proc/self/fd/{handle}/{SOCKET_NAME}")
            listener.listen()
        except OSError:
            listener.close()
            raise
        finally:
            os.close(handle)
        self.relay = ModelRelay(listener, self.gate)
        self.relay.start()

    def sign_in(self, token: str) -> None:
        """Let the task's model calls through, with its own token, which only the relay has.

        Raises:
            ValueError: When the worker has not started.
        """
        if self.relay is None:
            raise ValueError("The worker has not started.")
        self.relay.token = token

    def container(self) -> tuple[str, Path]:
        """The runtime and the relay's folder.

        Raises:
            ValueError: When there is none: nothing may run on the machine itself in its place.
        """
        if self.runtime is None or self.relay_folder is None:
            raise ValueError("The worker has not started.")
        return self.runtime, self.relay_folder

    def stop(self, name: str) -> None:
        """Close the task's way out and end its container, if a step left one."""
        runtime, self.runtime = self.runtime, None
        self._close()
        if runtime is None:
            return
        with contextlib.suppress(OSError, subprocess.SubprocessError):
            subprocess.run(
                [runtime, "rm", "--force", "--volumes", name],
                env=client_environment(),
                cwd="/",
                stdin=subprocess.DEVNULL,
                capture_output=True,
                timeout=STOP_TIMEOUT_S,
                check=False,
            )

    def _close(self) -> None:
        relay, self.relay = self.relay, None
        if relay is not None:
            relay.stop()
        folder, self.relay_folder = self.relay_folder, None
        if folder is not None:
            shutil.rmtree(folder, ignore_errors=True)
