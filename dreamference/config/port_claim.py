"""One rule for a port that another program holds: say which one and what to do, and stop there.

Every service takes its ports through this module before it starts or writes anything. A start that
cannot have one of them undoes what it did itself, ends with a code other than 0 and leaves every
service that already runs alone.

The model gate's container runs a copy of this file and of port_taken_error.py: standard library only.
"""

import contextlib
import errno
import importlib
import ipaddress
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

# What `ss -e` prints for an IPv6 socket that takes no IPv4.
V6ONLY: Final[str] = "v6only:1"
TCP_ESTABLISHED: Final[str] = "01"
TCP_LISTEN: Final[str] = "0A"
SERVING: Final[frozenset[str]] = frozenset({TCP_LISTEN, TCP_ESTABLISHED})
# What `docker run` says when it made the container and could not publish its port.
UNPUBLISHED: Final[re.Pattern[str]] = re.compile(
    r"port is already allocated|address already in use|ports are not available", re.I
)
CONTAINER_ID: Final[re.Pattern[str]] = re.compile(r"^[0-9a-f]{64}$", re.M)
REMOVE_WAIT_S: Final[float] = 60.0
WINDOWS: Final[str] = "win"  # how `sys.platform` begins there
MACOS: Final[str] = "darwin"
EVERY_IPV4: Final[str] = "0.0.0.0"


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
            if not PortClaim._in_use(error):
                raise
            raise PortTakenError(port) from error

    @staticmethod
    def _in_use(error: OSError) -> bool:
        """Whether a bind failed for another program's port; Windows denies one held exclusively."""
        denied = isinstance(error, PermissionError) and sys.platform.startswith(WINDOWS)
        return denied or error.errno == errno.EADDRINUSE

    @staticmethod
    def taken(address: str, port: int) -> bool:
        """Whether a program listens there now; an address this machine lacks is not taken."""
        # Darwin lets a reusable wildcard probe bind beside an existing loopback listener.
        if sys.platform == MACOS and address == EVERY_IPV4 and PortClaim.taken("127.0.0.1", port):
            return True

        family = socket.AF_INET6 if address.count(":") else socket.AF_INET
        with socket.socket(family, socket.SOCK_STREAM) as probe:
            # On Windows it would share the port of a running server.
            if not sys.platform.startswith(WINDOWS):
                probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            try:
                probe.bind((address, port))
            except OSError as error:
                return PortClaim._in_use(error)
        return False

    @staticmethod
    def sockets(pid: int) -> set[str]:
        """The inode numbers of the sockets that process `pid` itself holds (Linux).

        Raises:
            OSError: The process is gone, or is another user's.
        """
        found = set()
        for fd in Path(f"/proc/{pid}/fd").iterdir():
            with contextlib.suppress(FileNotFoundError):
                found |= PortClaim.inodes(str(fd.readlink()))
        return found

    @staticmethod
    def inodes(text: str) -> set[str]:
        """The socket numbers in what /proc says of open files."""
        return set(re.findall(r"socket:\[(\d+)\]", text))

    @staticmethod
    def _table(process: int | str, port: int) -> Iterator[tuple[str, str, str]]:
        """The local address, state and inode of each TCP socket on `port` in the process's network."""
        for table in ("tcp", "tcp6"):
            try:
                text = Path(f"/proc/{process}/net/{table}").read_text(encoding="ascii")
            except FileNotFoundError:
                continue  # IPv6 may be disabled, and only Linux has these files
            for fields in map(str.split, text.splitlines()[1:]):
                local, _, number = fields[1].partition(":")
                if int(number, 16) == port:
                    yield local, fields[3], fields[9]

    @staticmethod
    def states(pid: int, port: int) -> set[str]:
        """The states of the TCP sockets process `pid` itself holds on local port `port` (Linux).

        Raises:
            OSError: The process is gone, or is another user's.
        """
        held = PortClaim.sockets(pid)
        return {state for _, state, inode in PortClaim._table(pid, port) if inode in held}

    @staticmethod
    def _v6only(port: int) -> set[str]:
        """Inodes of the IPv6 listeners on `port` that `ss` shows as taking no IPv4 (Linux).

        /proc does not show this. Without `ss`, or without its answer, the set is empty.
        """
        look = ["ss", "-H", "-l", "-t", "-n", "-e", "-6", f"sport = :{port}"]
        try:
            ran = subprocess.run(look, capture_output=True, text=True, timeout=10, check=False)
        except (OSError, subprocess.SubprocessError):
            return set()
        if ran.returncode != 0:
            return set()
        lines = [line for line in ran.stdout.splitlines() if V6ONLY in line.split()]
        return {number for line in lines for number in re.findall(r"\bino:(\d+)\b", line)}

    @staticmethod
    def held_only_by(sockets: set[str], address: str, port: int) -> bool:
        """Whether `sockets` are proven to be all that keeps this program from `address` and `port`.

        Every listener of this program's own network that the address meets must be one of them. A
        machine that does not show its listeners (macOS, Windows, a closed /proc) proves nothing: False.

        Args:
            sockets: Inode numbers, as `sockets` gives them.
            address: The local address that is wanted.
            port: The port there.
        """
        wanted = ipaddress.ip_address(address)
        found = set()
        try:
            rows = list(PortClaim._table("self", port))
        except OSError:
            return False
        for local, state, inode in rows:
            # The kernel writes the address as 32-bit words in this machine's byte order.
            raw = bytes.fromhex(local)
            words = [int.from_bytes(raw[at : at + 4], "big") for at in range(0, len(raw), 4)]
            here = ipaddress.ip_address(b"".join(word.to_bytes(4, sys.byteorder) for word in words))
            here = getattr(here, "ipv4_mapped", None) or here
            meets = here == wanted or here.is_unspecified or wanted.is_unspecified
            if state == TCP_LISTEN and (
                isinstance(wanted, ipaddress.IPv4Address)
                and isinstance(here, ipaddress.IPv6Address)
            ):
                # An IPv6 address takes no IPv4 one, unless it is `::` and dual-stack.
                v6only = PortClaim._v6only(port) if here.is_unspecified else set()
                meets = here.is_unspecified and inode not in v6only
            if state == TCP_LISTEN and meets:
                found.add(inode)
        return bool(found) and found <= sockets

    @staticmethod
    def remove_made(ran: subprocess.CompletedProcess[str]) -> None:
        """Removes the container that this `docker run -d` made, by the id it printed.

        Never by name: another start may have taken the name since. A run that made none printed none.
        """
        made = CONTAINER_ID.search(ran.stdout or "")
        if made:
            subprocess.run(
                ["docker", "rm", "-f", made.group()],
                capture_output=True,
                timeout=REMOVE_WAIT_S,
                check=False,
            )

    @staticmethod
    def published(
        ran: subprocess.CompletedProcess[str], port: int
    ) -> subprocess.CompletedProcess[str]:
        """The result of a `docker run -d -p`, with nothing left of it when the port was taken.

        Docker makes the container first and publishes its port after that, so a failure leaves one.

        Args:
            ran: What `docker run` ended with, its output included.
            port: The port on this machine.

        Returns:
            subprocess.CompletedProcess[str]: `ran`; for a taken port its error is the sentence of
            `advice`, and the id of the removed container is gone from its output.
        """
        if ran.returncode == 0 or not UNPUBLISHED.search(ran.stderr or ""):
            return ran
        PortClaim.remove_made(ran)
        return subprocess.CompletedProcess(ran.args, ran.returncode, "", PortClaim.advice(port))
