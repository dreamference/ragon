"""The gate's reader of a streamed answer whose tokens it counts (RAGON_CLAUDE_API §8, CL-47).

Copied beside `model_gate_key_usage.py` into the gate's container (standard library only).
"""

import asyncio
from collections.abc import AsyncGenerator, AsyncIterator, Callable
from typing import Any, Final

HTTP_OK: Final[int] = 200
EVENT_STREAM: Final[bytes] = b"event-stream"
FRAMING: Final[tuple[bytes, ...]] = (b"content-length", b"transfer-encoding")


class ModelGateMeteredAnswer:
    """The engine's streamed answer, read along by a meter; stands in for the stream's reader.

    The body it gives ends with the connection, since its length is no longer the engine's.
    """

    def __init__(
        self,
        source: asyncio.StreamReader,
        pieces: Callable[[asyncio.StreamReader, list[tuple[bytes, bytes]]], AsyncIterator[bytes]],
        meter: Any,  # noqa: ANN401 - a `ModelGateKeyMeter`
    ) -> None:
        """Wrap the engine's answer.

        Args:
            source: The engine's stream.
            pieces: Reads a body however it is delimited, from the stream and its headers.
            meter: What reads it along.
        """
        self.source = source
        self.pieces = pieces
        self.meter = meter
        self.body: AsyncGenerator[bytes, None] | None = None

    async def readuntil(self, separator: bytes) -> bytes:
        """The answer's head, without the lines that delimit the engine's own body."""
        head = await self.source.readuntil(separator)
        lines = head.split(b"\r\n")
        if int(lines[0].split(b" ", 2)[1]) < HTTP_OK:
            return head
        pairs = [
            (name.strip().lower(), value.strip())
            for name, _, value in (line.partition(b":") for line in lines[1:] if line)
        ]
        stream = EVENT_STREAM in dict(pairs).get(b"content-type", b"")
        self.body = self.read_along(self.pieces(self.source, pairs), stream)
        kept = [line for line in lines if line.partition(b":")[0].strip().lower() not in FRAMING]
        return b"\r\n".join([*(line for line in kept if line), b"", b""])

    async def read(self, _size: int = -1) -> bytes:
        """The next part of the body; empty at its end."""
        return b"" if self.body is None else await anext(self.body, b"")

    async def read_along(
        self, pieces: AsyncIterator[bytes], stream: bool
    ) -> AsyncGenerator[bytes, None]:
        """The body as the client gets it."""
        async for piece in pieces:
            passed = self.meter.feed(piece) if stream else piece
            if passed:
                yield passed
        if rest := self.meter.rest():
            yield rest
