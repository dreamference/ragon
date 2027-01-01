"""The network a first sign-in meets: two primaries announced on this machine, and the way in to one.

The desktop app finds primaries by multicast DNS and a person picks one (tracker #6889). `Announcer`
says what two primaries would; `Front` stands before the fixture's gate and notes each connection of a
real browser, which is how the company row sees the system browser where its address cannot be read.
"""

from __future__ import annotations

import asyncio
import contextlib
import itertools
import socket
import struct
import subprocess
import sys
import threading
import time
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Final

GROUP: Final = ("224.0.0.251", 5353)
SERVICE: Final = "_ragon-node._tcp.local"
ANY: Final = (
    "0.0.0.0"  # the picker drops loopback addresses, so the gate is reached at the machine's own
)
LOOPBACK: Final = "127.0.0.1"
ANNOUNCE_S: Final = 0.15
TLS_HANDSHAKE: Final = 0x16
CLIENT_HELLO: Final = 1
RECORD_HEADER: Final = 5
# In a ClientHello record: the header, the message's type and length, the version and the random.
SESSION_ID_AT: Final = 43
CHUNK: Final = 65536
MAC: Final = "darwin"
# The low half of both bytes of a reserved cipher.
RESERVED: Final = 0x0A


def machine_name() -> str:
    """The label this machine answers to as `<label>.local`."""
    if sys.platform == MAC:
        asked = subprocess.run(
            ["/usr/sbin/scutil", "--get", "LocalHostName"],
            capture_output=True,
            text=True,
            check=True,
        )
        return asked.stdout.strip().lower()
    return socket.gethostname().split(".", 1)[0].lower()


def machine_address() -> str:
    """The address of this machine on its network. No packet is sent."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        probe.connect(("192.0.2.1", 9))
        return str(probe.getsockname()[0])


@contextmanager
def one_row_at_a_time(port: int, wait_s: float) -> Iterator[None]:
    """Hold this machine's name and web port for one row; a second row waits for its turn.

    The holder is a UDP socket at `port`: `ragon web` listens there by TCP, and a program that ends in
    any way lets go of it.
    """
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as turn:
        deadline = time.monotonic() + wait_s
        while not _bound(turn, port):
            if time.monotonic() >= deadline:
                raise RuntimeError("another first sign-in row holds this machine")
            time.sleep(0.2)
        yield


def _bound(turn: socket.socket, port: int) -> bool:
    try:
        turn.bind((LOOPBACK, port))
    except OSError:
        return False
    return True


def _name(text: str) -> bytes:
    return b"".join(bytes([len(part)]) + part.encode() for part in text.split(".")) + b"\0"


def advert(name: str, node: str, address: str, port: int) -> bytes:
    """The multicast DNS answer of a primary that serves a coding model."""
    instance, host = f"{name}.{SERVICE}", f"{name}.local"
    texts = ("proto=1", f"node={node}", "state=ready", "main=1", "auth=primary")
    records = (
        (SERVICE, 12, 1, _name(instance)),
        (instance, 33, 0x8001, struct.pack(">HHH", 0, 0, port) + _name(host)),
        (instance, 16, 0x8001, b"".join(bytes([len(text)]) + text.encode() for text in texts)),
        (host, 1, 0x8001, socket.inet_aton(address)),
    )
    return struct.pack(">6H", 0, 0x8400, 0, len(records), 0, 0) + b"".join(
        _name(owner) + struct.pack(">HHIH", kind, group, 120, len(data)) + data
        for owner, kind, group, data in records
    )


@contextmanager
def announced(address: str, packets: list[bytes]) -> Iterator[None]:
    """Announce `packets` as the local network would. They never leave this machine."""
    over, turn = threading.Event(), itertools.count()
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as out:
        out.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        if hasattr(socket, "SO_REUSEPORT"):
            out.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEPORT, 1)
        out.bind(("", GROUP[1]))
        out.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_TTL, 0)
        out.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_LOOP, 1)
        out.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton(address))

        def announce() -> None:
            while not over.wait(ANNOUNCE_S):
                with contextlib.suppress(OSError):
                    out.sendto(packets[next(turn) % len(packets)], GROUP)

        thread = threading.Thread(target=announce)
        thread.start()
        try:
            yield
        finally:
            over.set()
            thread.join()


def is_browser(hello: bytes, host: str) -> bool:
    """Whether a browser opened this connection to `host`.

    Chromium and WebKit put reserved values (GREASE, RFC 8701) among the ciphers they offer. The
    launcher's and Node's TLS do not, so the app's own requests never count.
    """
    if (
        len(hello) <= SESSION_ID_AT
        or hello[0] != TLS_HANDSHAKE
        or hello[RECORD_HEADER] != CLIENT_HELLO
    ):
        return False
    at = SESSION_ID_AT + 1 + hello[SESSION_ID_AT]
    size = int.from_bytes(hello[at : at + 2], "big")
    ciphers = hello[at + 2 : at + 2 + size]
    reserved = any(
        first == second and first & 0x0F == RESERVED
        for first, second in zip(ciphers[::2], ciphers[1::2], strict=False)
    )
    return reserved and host.encode("ascii") in hello.lower()


class Front:
    """The fixture's address on the network: passes each connection on to the gate, unopened."""

    def __init__(self, host: str, seen: Path) -> None:
        """`seen` gets one line for each connection that a browser opened to `host`."""
        self.host, self.seen = host, seen
        self.gate_port = 0
        self.server: asyncio.Server | None = None
        seen.touch()

    async def start(self) -> int:
        """Listen, before the gate does: the gate's identity holds this port. Returns the port."""
        self.server = await asyncio.start_server(self._pass_on, ANY, 0)
        return int(self.server.sockets[0].getsockname()[1])

    async def _pass_on(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        with contextlib.suppress(OSError, asyncio.IncompleteReadError), contextlib.closing(writer):
            first = await reader.readexactly(RECORD_HEADER)
            if first[0] == TLS_HANDSHAKE:
                first += await reader.readexactly(int.from_bytes(first[3:5], "big"))
            if is_browser(first, self.host):
                with self.seen.open("a", encoding="ascii") as seen:
                    seen.write("browser\n")
            gate_reader, gate_writer = await asyncio.open_connection(LOOPBACK, self.gate_port)
            with contextlib.closing(gate_writer):
                gate_writer.write(first)
                await asyncio.gather(
                    self._copy(reader, gate_writer), self._copy(gate_reader, writer)
                )

    @staticmethod
    async def _copy(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        """Until the reader's side ends; the other side may still have something to say."""
        try:
            while data := await reader.read(CHUNK):
                writer.write(data)
                await writer.drain()
            # A TLS close needs no half-close, and a plain one is understood by both.
            if writer.can_write_eof():
                writer.write_eof()
        except OSError:
            writer.close()
