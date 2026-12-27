"""One rule for a port that another program holds: say which one and what to do, and stop there.

Every service takes its ports through this module before it starts or writes anything. A start that
cannot have one of them undoes what it did itself, ends with a code other than 0 and leaves every
service that already runs alone.

The model gate's container runs a copy of this file and of port_taken_error.py: standard library only.
"""

import contextlib
import errno
import importlib
import re
import socket
import subprocess
import sys
from collections.abc import Iterator
from pathlib import Path
from typing import Final

try:
    port_taken_error = importlib.import_module("dreamference.config.port_taken_error")
except ImportError:  # in the model gate's container the files lie beside each other
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    port_taken_error = importlib.import_module("port_taken_error")

PortTakenError = port_taken_error.PortTakenError

TCP_ESTABLISHED: Final[str] = "01"
TCP_LISTEN: Final[str] = "0A"
SERVING: Final[frozenset[str]] = frozenset({TCP_LISTEN, TCP_ESTABLISHED})
# What `docker run` says when it made the container and could not publish its port.
UNPUBLISHED: Final[re.Pattern[str]] = re.compile(
    r"port is already allocated|address already in use|ports are not available", re.I
)
REMOVE_WAIT_S: Final[float] = 60.0


class PortClaim:
    """Takes a port, or says who must let go of it."""

    @staticmethod
    def advice(port: int) -> str:
        """The sentence for a port that cannot be had."""
        return str(PortTakenError(port))

    @staticmethod
    @contextlib.contextmanager
    def named(port: int) -> Iterator[None]:
        """Turns the system's "address in use" for a bind in this block into `PortTakenError`."""
        try:
            yield
        except OSError as error:
            if error.errno != errno.EADDRINUSE:
                raise
            raise PortTakenError(port) from error

    @staticmethod
    def taken(address: str, port: int) -> bool:
        """Whether a program listens there now; an address this machine lacks is not taken."""
        family = socket.AF_INET6 if address.count(":") else socket.AF_INET
        with socket.socket(family, socket.SOCK_STREAM) as probe:
            if not sys.platform.startswith(
                "win"
            ):  # there it would share the port of a running server
                probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            try:
                probe.bind((address, port))
            except OSError as error:
                return error.errno == errno.EADDRINUSE
        return False

    @staticmethod
    def states(pid: int, port: int) -> set[str]:
        """The states of the TCP sockets process `pid` itself holds on local port `port` (Linux).

        Raises:
            OSError: The process is gone, or is another user's.
        """
        proc = Path(f"/proc/{pid}")
        sockets = set()
        for fd in (proc / "fd").iterdir():
            try:
                target = str(fd.readlink())
            except FileNotFoundError:
                continue
            if target.startswith("socket:["):
                sockets.add(target[8:-1])
        states = set()
        for table in ("tcp", "tcp6"):
            try:
                rows = (proc / "net" / table).read_text(encoding="ascii").splitlines()[1:]
            except FileNotFoundError:
                continue  # IPv6 may be disabled
            for fields in map(str.split, rows):
                if fields[9] in sockets and fields[1].endswith(f":{port:04X}"):
                    states.add(fields[3])
        return states

    @staticmethod
    def published(
        ran: subprocess.CompletedProcess[str], container: str, port: int
    ) -> subprocess.CompletedProcess[str]:
        """The result of a `docker run -p`, with nothing left of it when the port was taken.

        Docker makes the container first and publishes its port after that. So this failure proves
        that the container is this run's own; one of another run fails by its name instead, and stays.

        Args:
            ran: What `docker run` ended with.
            container: The container's name.
            port: The port on this machine.

        Returns:
            subprocess.CompletedProcess[str]: `ran`; for a taken port its error is the sentence of `advice`.
        """
        if ran.returncode == 0 or not UNPUBLISHED.search(ran.stderr or ""):
            return ran
        subprocess.run(
            ["docker", "rm", "-f", container],
            capture_output=True,
            timeout=REMOVE_WAIT_S,
            check=False,
        )
        return subprocess.CompletedProcess(
            ran.args, ran.returncode, ran.stdout, PortClaim.advice(port)
        )
