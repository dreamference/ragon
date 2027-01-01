"""Bind a release browser journey's TCP connections to the launched Linux process."""

from __future__ import annotations

import contextlib
import hashlib
import ipaddress
import json
import os
import select
import socket
import socketserver
import struct
import subprocess
import threading
import time
from pathlib import Path
from urllib.parse import urlsplit


def origin(url: str) -> tuple[str, str, int]:
    """The browser origin, with explicit defaults for the two HTTP schemes."""
    parts = urlsplit(url)
    if parts.scheme not in ("http", "https") or not parts.hostname or parts.username is not None:
        raise ValueError("the candidate browser origin must be an HTTP(S) address")
    return parts.scheme, parts.hostname, parts.port or (443 if parts.scheme == "https" else 80)


def address(host: str) -> str:
    """Compare IPv4 and its mapped IPv6 spelling as one address."""
    ip = ipaddress.ip_address(host)
    return str(getattr(ip, "ipv4_mapped", None) or ip)


def endpoint(encoded: str) -> tuple[str, int]:
    """Decode an endpoint from Linux's native-endian proc TCP tables."""
    host, port = encoded.split(":")
    words = (int(host[i : i + 8], 16) for i in range(0, len(host), 8))
    return address(
        str(ipaddress.ip_address(b"".join(struct.pack("=I", word) for word in words)))
    ), int(port, 16)


class Candidate:
    """The process recorded by the disposable fixture's reset command."""

    def __init__(self, binary: Path, home: Path) -> None:
        pid, started = json.loads(home.with_name(f"{home.name}.pid").read_text())
        self.process = Path("/proc") / str(int(pid))
        self.start_tick = self.tick()
        launch = subprocess.check_output(["ps", "-o", "lstart=", "-p", str(pid)], text=True)
        executable = self.process / "exe"
        with executable.open("rb") as running, binary.open("rb") as packaged:
            self.executable = os.fstat(running.fileno())
            matches = (
                hashlib.file_digest(running, "sha256").digest()
                == hashlib.file_digest(packaged, "sha256").digest()
            )
        if not started or launch.strip() != started or not matches or not self.still_launched():
            raise ValueError("the reset did not launch the candidate executable")

    def tick(self) -> str:
        """The process birth time, including on an exec in place."""
        return (self.process / "stat").read_text().rsplit(")", 1)[1].split()[19]

    def still_launched(self) -> bool:
        """Check the same process and executable across ownership observations."""
        executable = (self.process / "exe").stat()
        return self.tick() == self.start_tick and (executable.st_dev, executable.st_ino) == (
            self.executable.st_dev,
            self.executable.st_ino,
        )

    def accepts(self, connection: socket.socket) -> bool:
        """Wait for this connection's accepted fd, before giving it any browser data."""
        local_host, local_port, *_ = connection.getsockname()
        peer_host, peer_port, *_ = connection.getpeername()
        local = address(local_host), local_port
        peer = address(peer_host), peer_port
        until = time.monotonic() + 2
        while self.still_launched():
            if self.holds(self.accepted_sockets(peer, local)):
                return self.still_launched()
            if time.monotonic() >= until:
                return False
            time.sleep(0.01)
        return False

    def holds(self, sockets: set[str]) -> bool:
        """A socket is evidence only when the launched process holds its accepted fd."""
        for fd in (self.process / "fd").iterdir() if sockets else ():
            with contextlib.suppress(FileNotFoundError):
                if str(fd.readlink()) in sockets:
                    return True
        return False

    def accepted_sockets(self, peer: tuple[str, int], local: tuple[str, int]) -> set[str]:
        """Match both ends of the upstream TCP connection, with the server as the local end."""
        sockets = set()
        for table in ("tcp", "tcp6"):
            for line in (self.process / "net" / table).read_text().splitlines()[1:]:
                row = line.split()
                if row[3] == "01" and endpoint(row[1]) == peer and endpoint(row[2]) == local:
                    sockets.add(f"socket:[{row[9]}]")
        return sockets


class _Tunnel(socketserver.StreamRequestHandler):
    """The small SOCKS5 CONNECT subset used by Chromium, with no arbitrary destinations."""

    rbufsize = 0

    def read_exact(self, size: int) -> bytes:
        data = bytearray()
        while len(data) < size:
            part = self.rfile.read(size - len(data))
            if not part:
                raise ValueError("incomplete SOCKS request")
            data.extend(part)
        return bytes(data)

    def destination(self) -> tuple[str, int]:
        self.connection.settimeout(5)
        version, count = self.read_exact(2)
        methods = self.read_exact(count)
        if version != 5 or 0 not in methods:
            raise ValueError("unsupported SOCKS negotiation")
        self.connection.sendall(b"\x05\x00")
        version, command, reserved, kind = self.read_exact(4)
        if (version, command, reserved) != (5, 1, 0):
            raise ValueError("expected SOCKS CONNECT")
        if kind == 3:
            host = self.read_exact(self.read_exact(1)[0]).decode("ascii").lower()
        else:
            size = {1: 4, 4: 16}[kind]
            host = str(ipaddress.ip_address(self.read_exact(size)))
        return host, int.from_bytes(self.read_exact(2))

    def handle(self) -> None:
        relay: BrowserRelay = self.server
        try:
            target = self.destination()
        except (OSError, ValueError, IndexError, KeyError):
            return
        if target not in relay.targets:
            self.reply(2)
            return
        with contextlib.suppress(OSError), socket.create_connection(target, timeout=5) as upstream:
            accepted = False
            with contextlib.suppress(OSError):
                accepted = relay.candidate.accepts(upstream)
            if not accepted:
                relay.refused = True
                self.reply(2)
                return
            self.reply(0)
            self.forward(upstream, target == relay.expected)

    def forward(self, upstream: socket.socket, expected: bool) -> None:
        """Forward data only after authentication, recording bytes from the selected origin."""
        relay: BrowserRelay = self.server
        self.connection.settimeout(10)
        channels = {self.connection: upstream, upstream: self.connection}
        while readable := select.select(list(channels), [], [], 180)[0]:
            for source in readable:
                data = source.recv(65536)
                if not data:
                    return
                if source is upstream and expected:
                    relay.served = True
                channels[source].sendall(data)

    def reply(self, status: int) -> None:
        self.connection.sendall(bytes([5, status, 0, 1, 0, 0, 0, 0, 0, 0]))


class BrowserRelay(socketserver.ThreadingTCPServer):
    """A fresh forwarding endpoint and receipt for one browser journey."""

    daemon_threads = True

    def __init__(
        self, candidate: Candidate, targets: set[tuple[str, int]], expected: tuple[str, int]
    ) -> None:
        self.candidate, self.targets, self.expected = candidate, targets, expected
        self.served = self.refused = False
        super().__init__(("127.0.0.1", 0), _Tunnel)

    def __enter__(self) -> BrowserRelay:
        self.worker = threading.Thread(target=self.serve_forever, kwargs={"poll_interval": 0.02})
        self.worker.start()
        return self

    def __exit__(self, *_error: object) -> None:
        self.shutdown()
        self.worker.join()
        self.server_close()
