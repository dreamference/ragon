"""A client whose answer the gate reads along, for its line of used tokens."""

import asyncio
from collections.abc import Callable, Iterable

from dreamference.node.group_endpoint.forward_client import ForwardClient


class TappedClient(ForwardClient):
    """`ForwardClient` that shows each piece it wrote to somebody else as well."""

    def __init__(
        self,
        writer: asyncio.StreamWriter,
        extra: Iterable[tuple[str, str]] = (),
        tap: Callable[[bytes], None] | None = None,
    ) -> None:
        """Start with nothing written.

        Args:
            writer: The client's connection.
            extra: Headers the primary adds to every answer.
            tap: Gets each piece of the body after it was written.
        """
        super().__init__(writer, extra)
        self._tap = tap

    async def data(self, piece: bytes) -> None:
        """Write a piece of the body."""
        await super().data(piece)
        if self._tap is not None:
            self._tap(piece)
