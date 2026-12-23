"""The node's web server as the public page's commands see it: its two loopback ports, its restart.

Both listeners want the route's secret in a PROXY header before anything else. A port may be held by
any local program, so a probe first asks the kernel whether the other end of its connection belongs to
the web unit's main process, and sends the secret on that connection only. On macOS launchd names the
process and `lsof` its connections.
"""

import os
import secrets
import shutil
import socket
import ssl
import subprocess
import sys
import time
from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.remote.remote_public_route import (
    NODE_HTTP_PORT,
    NODE_PUBLIC_PORT,
    RemotePublicRoute,
)
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_launchd import WEB_LABEL, PublicWebLaunchd
from dreamference.remote.remote_public_web_store import PublicWebStore

LOOPBACK: Final[str] = "127.0.0.1"
WEB_UNIT: Final[str] = "ragon-web.service"
RESTART_TIMEOUT_S: Final[int] = 120  # the page's own shutdown may take 30 s
CONNECT_TIMEOUT_S: Final[float] = 1.0
QUERY_TIMEOUT_S: Final[int] = 5
READY_WAIT_S: Final[float] = 30.0
READY_PAUSE_S: Final[float] = 0.5
EXCHANGE_TIMEOUT_S: Final[float] = 3.0
ACCEPT_WAIT_S: Final[float] = 0.25
MAX_ANSWER: Final[int] = 4096
PROBE_SOURCE: Final[tuple[str, int]] = ("192.0.2.1", 40000)  # a documentation address
INODE_COLUMN: Final[int] = 9
ESTABLISHED: Final[str] = "01"
NO_INODE: Final[str] = "0"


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
        if PublicWebLaunchd.here() and PublicWebLaunchd.path(WEB_LABEL).is_file():
            return PublicWebLaunchd.reload(WEB_LABEL)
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

    # -- is the page there ------------------------------------------------------------------------

    @classmethod
    def answers_challenge(cls, name: str, store: PublicWebStore) -> bool:
        """Whether the page's port 80 side serves a fresh answer of the challenge folder for `name`."""
        token, answer = secrets.token_hex(24), secrets.token_hex(32)
        request = (
            f"GET /.well-known/acme-challenge/{token} HTTP/1.1\r\n"
            f"Host: {name}\r\nConnection: close\r\n\r\n"
        ).encode("ascii")

        def ask(connection: socket.socket) -> bool:
            connection.sendall(request)
            data = bytearray()
            while len(data) <= MAX_ANSWER and (chunk := connection.recv(MAX_ANSWER)):
                data.extend(chunk)
            head, _, body = bytes(data).partition(b"\r\n\r\n")
            return head.startswith(b"HTTP/1.1 200 ") and body == answer.encode("ascii")

        store.put_challenge(token, answer)
        try:
            return cls._ready(NODE_HTTP_PORT, ask)
        finally:
            store.drop_challenge(token)

    @classmethod
    def presents(cls, name: str, pem: bytes) -> bool:
        """Whether the page's TLS side presents the first certificate of `pem` for `name`.

        Only identity counts: a staging certificate is not one this node trusts.
        """
        begin, end = "-----BEGIN CERTIFICATE-----", "-----END CERTIFICATE-----"
        text = pem.decode("ascii", errors="replace")
        leaf = begin + text.partition(begin)[2].partition(end)[0] + end + "\n"
        try:
            expected = ssl.PEM_cert_to_DER_cert(leaf)
        except ValueError:
            return False
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        context.check_hostname = False
        context.verify_mode = ssl.CERT_NONE

        def ask(connection: socket.socket) -> bool:
            with context.wrap_socket(connection, server_hostname=name) as tls:
                return tls.getpeercert(binary_form=True) == expected

        return cls._ready(NODE_PUBLIC_PORT, ask)

    @classmethod
    def _ready(cls, port: int, ask: Callable[[socket.socket], bool]) -> bool:
        """Asks on new connections until the answer is right or the time is over."""
        secret = RemotePublicRoute.read_route_secret()
        if secret is None:
            return False
        try:
            header = RemotePublicRoute.proxy_v2(PROBE_SOURCE, (LOOPBACK, port), secret)
        except PublicRouteError:
            return False
        deadline = time.monotonic() + READY_WAIT_S
        while not cls._asked(port, header, ask):
            if time.monotonic() >= deadline:
                return False
            time.sleep(READY_PAUSE_S)
        return True

    @classmethod
    def _asked(cls, port: int, header: bytes, ask: Callable[[socket.socket], bool]) -> bool:
        """One connection: the header and the question, only when the web server is at its other end."""
        try:
            with socket.create_connection((LOOPBACK, port), CONNECT_TIMEOUT_S) as connection:
                connection.settimeout(EXCHANGE_TIMEOUT_S)
                if not cls.owns_peer(connection):
                    return False
                connection.sendall(header)
                return ask(connection)
        except (OSError, ValueError):
            return False

    # -- whose port is it -------------------------------------------------------------------------

    @classmethod
    def main_pid(cls) -> int:
        """The web unit's main process; 0 when it does not run."""
        if PublicWebLaunchd.here():
            return PublicWebLaunchd.web_pid()
        argv = ["systemctl", "--user", "show", WEB_UNIT, "--property=MainPID", "--value"]
        text = (cls._run(argv, QUERY_TIMEOUT_S) or "").strip()
        return int(text) if text.isdigit() else 0

    @classmethod
    def owns_peer(cls, connection: socket.socket) -> bool:
        """Whether the other end of this connection is a socket of the web unit's main process."""
        known = PublicWebLaunchd.here() or sys.platform.startswith("linux")
        pid = cls.main_pid() if known else 0
        if pid <= 0:
            return False
        if PublicWebLaunchd.here():
            return cls._agent_holds(pid, connection) and cls.main_pid() == pid
        try:
            # connect() may return before accept(): a connection still in the queue has no inode.
            deadline = time.monotonic() + ACCEPT_WAIT_S
            while (expected := cls._peer_inode(connection)) is None:
                if time.monotonic() >= deadline:
                    return False
                time.sleep(0.01)
            # The open folder names the process even when its number is used again.
            folder = os.open(f"/proc/{pid}/fd", os.O_RDONLY | os.O_DIRECTORY)
            try:
                held = cls._has_socket(Path(f"/proc/self/fd/{folder}"), expected)
            finally:
                os.close(folder)
        except OSError:
            return False
        return held and cls.main_pid() == pid

    @staticmethod
    def _agent_holds(pid: int, connection: socket.socket) -> bool:
        near, far = connection.getpeername(), connection.getsockname()
        deadline = time.monotonic() + EXCHANGE_TIMEOUT_S
        while not PublicWebLaunchd.holds(pid, near, far):  # not accepted yet, or not its own
            if time.monotonic() >= deadline:
                return False
            time.sleep(ACCEPT_WAIT_S)
        return True

    @staticmethod
    def _endpoint(address: tuple[str, int]) -> str:
        """An IPv4 endpoint as the kernel's TCP table writes it."""
        packed = int.from_bytes(socket.inet_aton(address[0]), sys.byteorder)
        return f"{packed:08X}:{address[1]:04X}"

    @classmethod
    def _peer_inode(cls, connection: socket.socket) -> str | None:
        ends = [cls._endpoint(connection.getpeername()), cls._endpoint(connection.getsockname())]
        with Path("/proc/self/net/tcp").open(encoding="ascii") as table:
            for line in table:
                fields = line.split()
                if fields[1:4] == [*ends, ESTABLISHED] and fields[INODE_COLUMN] != NO_INODE:
                    return f"socket:[{fields[INODE_COLUMN]}]"
        return None

    @staticmethod
    def _has_socket(descriptors: Path, expected: str) -> bool:
        for descriptor in descriptors.iterdir():
            try:
                if str(descriptor.readlink()) == expected:
                    return True
            except FileNotFoundError:
                continue
        return False


__all__ = ["PublicWebService"]
