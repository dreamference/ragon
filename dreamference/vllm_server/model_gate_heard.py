"""Reads along what goes over an upgraded WebSocket, and changes none of it.

The gate learns so which turns an account begins (`model_gate_turns.py`). Only the standard library:
the gate's container has nothing else.
"""

from collections.abc import Callable
from typing import Any, Final

# What is kept of one message. The answers the gate looks for are far smaller.
MAX_TEXT: Final[int] = 1 << 16
TEXT: Final[int] = 0x1
FINAL: Final[int] = 0x80
SHORT: Final[int] = 126
LONG: Final[int] = 127

Heard = Callable[[bytes], None]


class ModelGateHeard:
    """One direction of a WebSocket: the stream's own calls, whose bytes are read along.

    The bytes go by as they are. It takes the place of a stream's reader or of its writer.
    """

    def __init__(self, stream: Any, heard: Heard) -> None:  # noqa: ANN401 - either half of a stream
        """Set up at the first byte behind the handshake.

        Args:
            stream: The `asyncio.StreamReader` or the `asyncio.StreamWriter`.
            heard: Gets each text message, or its first `MAX_TEXT` bytes.
        """
        self.stream = stream
        self.heard = heard
        self.head = bytearray()
        self.left = 0  # bytes of the current frame's payload still to come
        self.key = b""
        self.at = 0  # the place in that payload
        self.flags = 0
        self.is_text = False
        self.text = bytearray()

    async def read(self, size: int = -1) -> bytes:
        """As the reader's own."""
        data: bytes = await self.stream.read(size)
        self.feed(data)
        return data

    async def readexactly(self, size: int) -> bytes:
        """As the reader's own."""
        data: bytes = await self.stream.readexactly(size)
        self.feed(data)
        return data

    def write(self, data: bytes) -> None:
        """As the writer's own."""
        self.feed(data)
        self.stream.write(data)

    async def drain(self) -> None:
        """As the writer's own."""
        await self.stream.drain()

    def close(self) -> None:
        """As the writer's own."""
        self.stream.close()

    def head_size(self) -> int:
        """How long the current frame's head is, as far as it is known."""
        if len(self.head) < 2:  # noqa: PLR2004 - the two bytes every frame begins with
            return 2
        size = self.head[1] & LONG
        return 2 + {SHORT: 2, LONG: 8}.get(size, 0) + (4 if self.head[1] & FINAL else 0)

    def feed(self, data: bytes) -> None:
        """Read the next bytes."""
        view = memoryview(data)
        while view:
            if self.left:
                piece = view[: self.left]
                self.keep(piece)
                self.left -= len(piece)
                ended = not self.left
            else:
                piece = view[: self.head_size() - len(self.head)]
                self.head += piece
                ended = len(self.head) == self.head_size() and self.begin()
            view = view[len(piece) :]
            if ended:
                self.end()

    def begin(self) -> bool:
        """Take in a whole head; True when the frame has no payload."""
        self.flags, second = self.head[0], self.head[1]
        rest = bytes(self.head[2:])
        self.key = rest[-4:] if second & FINAL else b""
        size = second & LONG
        length = rest[: len(rest) - len(self.key)]
        self.left = int.from_bytes(length, "big") if size >= SHORT else size
        self.at = 0
        self.head.clear()
        opcode = self.flags & 0xF
        if 0 < opcode < 8:  # noqa: PLR2004 - a new message; from 8 on it is a control frame
            self.is_text = opcode == TEXT
            self.text.clear()
        return not self.left

    def keep(self, piece: memoryview) -> None:
        """Keep a piece of a text message's payload, while there is room."""
        if self.is_text and self.flags & 0xF < 8:  # noqa: PLR2004 - as in `begin`
            kept = piece[: MAX_TEXT - len(self.text)]
            if self.key:
                self.text += bytes(
                    byte ^ self.key[(self.at + place) % 4] for place, byte in enumerate(kept)
                )
            else:
                self.text += kept
        self.at += len(piece)

    def end(self) -> None:
        """The frame is over; with a message's last one, the message is."""
        if self.is_text and self.flags & FINAL and self.flags & 0xF < 8:  # noqa: PLR2004 - as above
            self.is_text = False
            self.heard(bytes(self.text))
