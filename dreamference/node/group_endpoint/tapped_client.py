"""A client whose answer the gate reads along, for its line of used tokens."""

import asyncio
from collections.abc import Callable, Iterable

from dreamference.node.group_endpoint.forward_client import ForwardClient
from dreamference.node.group_endpoint.meter import Meter


class TappedClient(ForwardClient):
    """`ForwardClient` that shows each piece it wrote to somebody else as well."""

    def __init__(
        self,
        writer: asyncio.StreamWriter,
        extra: Iterable[tuple[str, str]] = (),
        tap: Callable[[bytes], None] | None = None,
        meter: Meter | None = None,
    ) -> None:
        """Start with nothing written.

        Args:
            writer: The client's connection.
            extra: Headers the primary adds to every answer.
            tap: Gets each piece of the body once it goes to the client.
            meter: Reads the body along and says what of it is written; None writes all of it.
        """
        super().__init__(writer, extra)
        self._tap = tap
        self._meter = meter

    async def data(self, piece: bytes) -> None:
        """Write a piece of the body."""
        # Read before it is written: a client that leaves meanwhile had the engine work for it.
        passed = piece if self._meter is None else self._meter.feed(piece)
        if self._tap is not None:
            self._tap(piece)
        await super().data(passed)

    async def end(self) -> None:
        """Write the end of the body."""
        if self._meter is not None:
            await super().data(self._meter.rest())
        await super().end()
