"""What decides, piece by piece, how much of a streamed answer a client gets."""

from typing import Protocol


class Meter(Protocol):
    """Reads a streamed answer along and keeps back what the client did not ask for."""

    def feed(self, piece: bytes) -> bytes:
        """What of a piece goes to the client."""

    def rest(self) -> bytes:
        """What of it was held back until the end."""
