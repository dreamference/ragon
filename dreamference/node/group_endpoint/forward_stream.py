"""Passes a node's streamed answer on to the client, held back until its first token."""

import asyncio
import time
from collections.abc import AsyncIterator, Iterable

from dreamference.node.group_endpoint.forward_client import ForwardClient
from dreamference.node.group_endpoint.forward_events import ForwardEvents
from dreamference.node.group_endpoint.node_failed_error import LOST, NodeFailedError
from dreamference.node.group_endpoint.node_link import NodeLink


class ForwardStream:
    """One streamed answer on its way from a node to a client."""

    def __init__(
        self,
        link: NodeLink,
        client: ForwardClient,
        events: ForwardEvents,
        head: tuple[int, Iterable[tuple[str, str]]],
        until: float,
    ) -> None:
        """Start with nothing passed on.

        Args:
            link: The node's connection, its head read.
            client: Where the answer goes.
            events: The reader of the answer's events.
            head: The status and the headers for the client.
            until: The monotonic time until which an answer without a token is held back.
        """
        self._link = link
        self._client = client
        self._events = events
        self._head = head
        self._until = until
        self._held: list[bytes] = []
        self._begun = False

    async def run(self) -> None:
        """Pass the whole answer on.

        Raises:
            NodeFailedError: The node failed first. A client that already has a part of the
                answer then has its end too: an error it can retry.
        """
        try:
            await self._copy()
        except NodeFailedError:
            if not self._events.ended:
                if self._client.opened:
                    await self._client.data(self._events.interruption())
                    await self._client.end()
                raise
        self._held.append(self._events.rest())
        await self._pass_on()
        await self._client.end()

    async def _copy(self) -> None:
        pieces = self._link.body()
        while piece := await self._next(pieces):
            for event in self._events.feed(piece):
                self._held.append(event)
                self._begun = self._begun or self._events.begins_answer(event)
            if self._held and (self._begun or self._client.opened):
                await self._pass_on()
        if not self._link.framed and not self._events.ended:
            raise NodeFailedError(LOST)

    async def _next(self, pieces: AsyncIterator[bytes]) -> bytes:
        """Return the next piece, empty at the end; open the answer when it was held long enough."""
        if self._client.opened:
            return await anext(pieces, b"")
        coming = asyncio.ensure_future(anext(pieces, b""))
        try:
            await asyncio.wait({coming}, timeout=max(0.0, self._until - time.monotonic()))
            if not coming.done():
                await self._pass_on()
            return await coming
        finally:
            coming.cancel()

    async def _pass_on(self) -> None:
        if not self._client.opened:
            await self._client.start(*self._head)
        for event in self._held:
            self._events.sent(event)
        await self._client.data(b"".join(self._held))
        self._held.clear()
