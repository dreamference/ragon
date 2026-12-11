"""`ragon relay-forward`: the loopback forwarder for an unmodified Codex host (spec §7.4, D3).

Codex's remote-control client accepts only the vendor's hosts and loopback (`protocol.rs:193-212`),
so an unmodified Codex cannot be pointed at the primary. It can be pointed at `http://localhost:PORT`.
This listener takes that connection on 127.0.0.1 and copies it, byte for byte, to the primary over
TLS under the primary's own CA, so the host's enrolment, pairing and `/server` WebSocket reach the
relay as they would a vendor's.

It adds no trust: it listens on loopback only, refuses a peer that is not loopback, verifies the
primary's certificate and name against the pinned CA (never the system store, never a fallback to
plain), bounds the connections it holds, and copies nothing it has not been given. A Ragon build
needs no forwarder (its patched host check accepts the primary directly).
"""

import asyncio
import contextlib
import ipaddress
import ssl
from pathlib import Path
from typing import Final

LOOPBACK: Final[str] = "127.0.0.1"
CONNECT_TIMEOUT_S: Final[float] = 10.0
CONNECTIONS_MAX: Final[int] = 32
CHUNK: Final[int] = 65536


class RelayForward:
    """One loopback listener that forwards to one primary."""

    def __init__(
        self, primary: tuple[str, int], ca_file: str | Path, server_name: str, port: int = 0
    ) -> None:
        """Set up.

        Args:
            primary: The primary's host and port.
            ca_file: The primary's CA certificate (PEM), the only trust root used.
            server_name: The name the primary's certificate must carry.
            port: The loopback port to listen on; 0 picks one.
        """
        self.primary = primary
        self.server_name = server_name
        self.port = port
        self.context = ssl.create_default_context(cafile=str(ca_file))
        self.context.minimum_version = ssl.TLSVersion.TLSv1_2
        self.server: asyncio.AbstractServer | None = None
        self.held = 0

    async def start(self) -> int:
        """Starts listening on 127.0.0.1 and returns the port."""
        self.server = await asyncio.start_server(self.handle, LOOPBACK, self.port)
        self.port = self.server.sockets[0].getsockname()[1]
        return self.port

    def stop(self) -> None:
        """Stops listening."""
        if self.server is not None:
            self.server.close()

    @classmethod
    def is_loopback(cls, address: str) -> bool:
        """True for a loopback peer address."""
        try:
            return ipaddress.ip_address(address).is_loopback
        except ValueError:
            return False

    async def handle(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        """Copies one connection to the primary and back; any failure closes both ends."""
        peer = writer.get_extra_info("peername")
        if not peer or not self.is_loopback(str(peer[0])) or self.held >= CONNECTIONS_MAX:
            writer.close()
            return
        self.held += 1
        upstream: asyncio.StreamWriter | None = None
        try:
            opened = await self.open_primary()
            if opened is not None:
                upstream = opened[1]
                await self.bridge((reader, writer), opened)
        finally:
            self.held -= 1
            self.shut(writer, upstream)

    @classmethod
    def shut(cls, *ends: asyncio.StreamWriter | None) -> None:
        """Closes what is open."""
        for end in ends:
            if end is not None:
                with contextlib.suppress(OSError, RuntimeError):
                    end.close()

    async def open_primary(self) -> tuple[asyncio.StreamReader, asyncio.StreamWriter] | None:
        """TLS to the primary under the pinned CA; None when it cannot be done (no fallback)."""
        try:
            return await asyncio.wait_for(
                asyncio.open_connection(
                    *self.primary, ssl=self.context, server_hostname=self.server_name
                ),
                CONNECT_TIMEOUT_S,
            )
        except (TimeoutError, OSError, ssl.SSLError):
            return None

    async def bridge(
        self,
        near: tuple[asyncio.StreamReader, asyncio.StreamWriter],
        far: tuple[asyncio.StreamReader, asyncio.StreamWriter],
    ) -> None:
        """Copies both ways until either side ends."""
        tasks = [
            asyncio.ensure_future(self.copy(near[0], far[1])),
            asyncio.ensure_future(self.copy(far[0], near[1])),
        ]
        await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
        for task in tasks:
            task.cancel()
        for task in tasks:
            with contextlib.suppress(BaseException):
                await task

    @classmethod
    async def copy(cls, source: asyncio.StreamReader, sink: asyncio.StreamWriter) -> None:
        """Copies until the source ends, with the sink's backpressure."""
        with contextlib.suppress(ConnectionError, OSError, asyncio.IncompleteReadError):
            while data := await source.read(CHUNK):
                sink.write(data)
                await sink.drain()
