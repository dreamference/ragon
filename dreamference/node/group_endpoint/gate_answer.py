"""The answer of a node to a request that the gate made itself (`ModelGateNodes.opened`)."""

import asyncio
from typing import Final

LAST_CHUNK: Final[bytes] = b"0\r\n\r\n"


class GateAnswer:
    """The writing end of an answer that the gate reads itself, as a client's connection is written."""

    def __init__(self) -> None:
        """Start with nothing written."""
        self.reader = asyncio.StreamReader()
        self.ended = False

    def write(self, data: bytes) -> None:
        """Takes a part of the answer; the empty chunk is the end of its body."""
        self.reader.feed_data(data)
        self.ended = data == LAST_CHUNK

    async def drain(self) -> None:
        """Lets the reader have its turn; an answer is small beside the engine's own memory."""
        await asyncio.sleep(0)
