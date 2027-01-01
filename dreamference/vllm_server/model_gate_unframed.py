"""The plain body in the bytes of an HTTP answer, for the gate's meter (USAGE_LIMITS §4.1).

Copied beside `model_gate_key_meter.py` into the gate's container (standard library only).
"""

from typing import Final

CONTENT_LENGTH: Final[bytes] = b"content-length"
TRANSFER_ENCODING: Final[bytes] = b"transfer-encoding"
CHUNKED: Final[bytes] = b"chunked"
LINE_END: Final[bytes] = b"\r\n"
LINE_LIMIT: Final[int] = 1 << 16  # of the line with a chunk's size


class ModelGateUnframed:
    """Takes an answer's body as it was sent and gives it without the sizes of its chunks.

    The answer itself goes on as it is: this one reads a copy.
    """

    def __init__(self, headers: list[tuple[bytes, bytes]]) -> None:
        """Set up for one body.

        Args:
            headers: The answer's headers, names lowercased.
        """
        values = dict(headers)
        self.chunked = CHUNKED in values.get(TRANSFER_ENCODING, b"").lower()
        length = values.get(CONTENT_LENGTH, b"")
        # What is left of the body, or of the chunk; None for a body that the connection ends.
        self.left = 0 if self.chunked else int(length) if length.isdigit() else None
        self.line = bytearray()  # a chunk's size, as far as it came
        self.over = False
        self.trailers_done = False

    @property
    def short(self) -> bool:
        """Whether more of the body was to come."""
        return not self.trailers_done if self.chunked else bool(self.left)

    @property
    def complete(self) -> bool:
        """Whether the framing establishes that the answer is whole before EOF."""
        return (self.chunked or self.left is not None) and not self.short

    def feed(self, data: bytes) -> bytes:
        """The part of the body that is in a piece of the answer.

        Raises:
            ValueError: The size of a chunk cannot be read.
        """
        if not self.chunked:
            if self.left is None:
                return data
            part = data[: self.left]
            self.left -= len(part)
            return part
        parts = bytearray()
        at = 0
        while at < len(data) and not self.trailers_done:
            if self.left:
                part = data[at : at + self.left]
                parts += part
                at += len(part)
                self.left -= len(part)
                continue
            end = data.find(b"\n", at)
            stop = len(data) if end < 0 else end + 1
            self.line += data[at:stop]
            at = stop
            if len(self.line) > LINE_LIMIT:
                raise ValueError("the line with a chunk's size is too long")
            if end >= 0:
                self.next_chunk()
        return bytes(parts)

    def next_chunk(self) -> None:
        """Reads the size line that is whole now; the empty line after a chunk is passed over."""
        line = bytes(self.line).strip()
        self.line.clear()
        if self.over:
            self.trailers_done = not line
        elif line:
            self.left = int(line.split(b";", 1)[0], 16)
            self.over = self.left == 0
