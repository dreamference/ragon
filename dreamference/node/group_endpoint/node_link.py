"""One request on one connection to a node: mutual TLS, HTTP/1.1, and every failure by its name."""

import asyncio
import re
import socket
import ssl
import time
from collections.abc import AsyncIterator, Awaitable, Callable
from typing import Final, TypeVar

from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.group_endpoint.forward_node import ForwardNode
from dreamference.node.group_endpoint.forward_request import ForwardRequest
from dreamference.node.group_endpoint.node_failed_error import (
    LOST,
    NODE_ERROR,
    REFUSED,
    STALLED,
    UNREACHABLE,
    NodeFailedError,
)

T = TypeVar("T")

BUFFER: Final[int] = 1 << 16
UPLOAD_PIECE: Final[int] = 1 << 20
CHUNKED: Final[str] = "chunked"
CONTENT_LENGTH: Final[str] = "content-length"
HEAD_END: Final[bytes] = b"\r\n\r\n"
FIRST_FINAL_STATUS: Final[int] = 200
# Plain digits only: `int` also takes a sign, a "_" and the digits of other scripts.
STATUS: Final[re.Pattern[str]] = re.compile(r"[1-9][0-9]{2}")
DECIMAL: Final[re.Pattern[str]] = re.compile(r"[0-9]{1,18}")
HEXADECIMAL: Final[re.Pattern[str]] = re.compile(r"[0-9a-fA-F]{1,15}")
# The kernel asks a silent node's machine whether it is still there. A machine without power is
# found in about 25 s, and a long prompt is never cut, because a living machine answers.
PROBES: Final[tuple[tuple[str, int], ...]] = (
    ("TCP_KEEPIDLE", 10),
    ("TCP_KEEPALIVE", 10),  # the same on macOS
    ("TCP_KEEPINTVL", 5),
    ("TCP_KEEPCNT", 3),
    ("TCP_USER_TIMEOUT", 25_000),
)


class NodeLink:
    """A connection that serves one request and is then dropped."""

    def __init__(
        self,
        node: ForwardNode,
        context: ssl.SSLContext | None,
        stall_s: float,
        clock: Callable[[], float] = time.monotonic,
    ) -> None:
        """Prepare a connection without opening it.

        Args:
            node: The node.
            context: The primary's TLS context; None only for a local node.
            stall_s: How long the upload of the request may stand still.
            clock: Seconds source that never goes back.
        """
        self._node = node
        self._context = context
        self._stall_s = stall_s
        self._streams: tuple[asyncio.StreamReader, asyncio.StreamWriter] | None = None
        self._dropped = False
        self._headers: dict[str, str] = {}
        # How long a read may wait; None for ever. The caller changes it as the answer goes on.
        self.limit: float | None = None
        self._clock = clock
        # Since when the node owes the next piece of the answer, a token or a mark.
        self._owed = clock()
        # The client still takes the last piece, so nothing is read and the node owes nothing.
        self._held = False
        # Whether HTTP itself says where the body ends.
        self.framed = True

    @property
    def quiet_s(self) -> float:
        """How long the node has brought nothing while the primary waited for it."""
        return 0.0 if self._held else self._clock() - self._owed

    async def open(self, connect_s: float) -> None:
        """Connect and shake hands.

        Raises:
            NodeFailedError: The node is not reached, or a certificate is refused.
        """
        name = None if self._context is None else ClusterTls.node_name(self._node.node_id)
        try:
            async with asyncio.timeout(connect_s):
                self._streams = await asyncio.open_connection(
                    self._node.host, self._node.port, ssl=self._context, server_hostname=name
                )
        except ssl.SSLError as error:
            raise NodeFailedError(REFUSED) from error
        except OSError as error:
            raise NodeFailedError(UNREACHABLE) from error
        connection = self._streams[1].get_extra_info("socket")
        connection.setsockopt(socket.SOL_SOCKET, socket.SO_KEEPALIVE, 1)
        for option, value in PROBES:
            if hasattr(socket, option):
                connection.setsockopt(socket.IPPROTO_TCP, getattr(socket, option), value)

    async def send(self, request: ForwardRequest) -> None:
        """Send the request.

        Raises:
            NodeFailedError: The connection ended, or the node takes no more bytes.
        """
        lines = [f"{request.method} {request.path} HTTP/1.1", f"host: {self._node.host}"]
        lines += [f"{name}: {value}" for name, value in request.headers]
        if self._node.engine_key:
            lines.append(f"authorization: Bearer {self._node.engine_key}")
        lines += [f"content-length: {len(request.body)}", "connection: close", "", ""]
        _, writer = self._open_streams()
        writer.write("\r\n".join(lines).encode("latin-1"))
        body = memoryview(request.body)
        for start in range(0, len(body), UPLOAD_PIECE):
            writer.write(body[start : start + UPLOAD_PIECE])
            await self._guard(writer.drain(), self._stall_s)

    async def head(self) -> tuple[int, dict[str, str]]:
        """Read the head of the answer: its status and its headers, names in lower case.

        Raises:
            NodeFailedError: There is none, or it is not HTTP.
        """
        reader, _ = self._open_streams()
        status = 0
        while status < FIRST_FINAL_STATUS:  # 1xx heads come before the real one
            head = await self._guard(reader.readuntil(HEAD_END), self.limit)
            first, *lines = head.decode("latin-1").rstrip("\r\n").split("\r\n")
            parts = first.split(" ")
            if len(parts) < len(("HTTP/1.1", "200")) or not STATUS.fullmatch(parts[1]):
                raise NodeFailedError(NODE_ERROR)
            status = int(parts[1])
        pairs = (line.partition(":") for line in lines)
        self._headers = {name.strip().lower(): value.strip() for name, _, value in pairs}
        return status, self._headers

    async def body(self) -> AsyncIterator[bytes]:
        """Read the body in pieces, as they arrive and without the framing.

        Raises:
            NodeFailedError: The connection ended before the body did, or the node stalled.
        """
        if CHUNKED in self._headers.get("transfer-encoding", "").lower():
            async for piece in self._chunks():
                yield piece
        elif CONTENT_LENGTH in self._headers:
            async for piece in self._exactly(
                self._number(self._headers[CONTENT_LENGTH], DECIMAL, 10)
            ):
                yield piece
        else:
            self.framed = False
            reader, _ = self._open_streams()
            while piece := await self._guard(reader.read(BUFFER), self.limit):
                self._held = True
                yield piece
                self._owed, self._held = self._clock(), False
            if self._dropped:
                raise NodeFailedError(LOST)

    async def _chunks(self) -> AsyncIterator[bytes]:
        reader, _ = self._open_streams()
        while True:
            line = await self._guard(reader.readuntil(b"\r\n"), self.limit)
            size = self._number(line.split(b";", 1)[0].decode("latin-1"), HEXADECIMAL, 16)
            if size == 0:
                return
            async for piece in self._exactly(size):
                yield piece
            await self._guard(reader.readexactly(2), self.limit)

    async def _exactly(self, size: int) -> AsyncIterator[bytes]:
        reader, _ = self._open_streams()
        while size > 0:
            piece = await self._guard(reader.read(min(BUFFER, size)), self.limit)
            if not piece:
                raise NodeFailedError(LOST)
            size -= len(piece)
            self._held = True
            yield piece
            self._owed, self._held = self._clock(), False

    @staticmethod
    def _number(text: str, form: re.Pattern[str], base: int) -> int:
        digits = text.strip(" \t\r\n")
        if not form.fullmatch(digits):
            raise NodeFailedError(NODE_ERROR)
        return int(digits, base)

    def drop(self) -> None:
        """Close the connection now, without a farewell: the node sees it and stops generating."""
        self._dropped = True
        if self._streams is not None:
            self._streams[1].transport.abort()

    def _open_streams(self) -> tuple[asyncio.StreamReader, asyncio.StreamWriter]:
        if self._streams is None or self._dropped:
            raise NodeFailedError(LOST)
        return self._streams

    @staticmethod
    async def _guard(step: Awaitable[T], limit: float | None) -> T:
        """Wait for one step on the connection and give its failure a name."""
        try:
            async with asyncio.timeout(limit):
                return await step
        except TimeoutError as error:
            # The kernel's own time-out has a number: the machine is gone, not slow.
            raise NodeFailedError(STALLED if error.errno is None else LOST) from error
        except asyncio.LimitOverrunError as error:
            raise NodeFailedError(NODE_ERROR) from error
        except (ssl.SSLEOFError, ConnectionError, asyncio.IncompleteReadError) as error:
            raise NodeFailedError(LOST) from error
        except ssl.SSLError as error:
            # In TLS 1.3 a node refuses the primary's certificate only after the handshake.
            raise NodeFailedError(REFUSED) from error
        except OSError as error:
            raise NodeFailedError(LOST) from error
