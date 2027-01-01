"""Forwards a model request to a node: streaming, cancel, one retry (specs/DREAMFERENCE_FRONTDOOR.md).

The answer is held back until the node's first token, so a node that fails before it is replaced
and the client notices nothing (OP12). What the node sent is held no longer than `HOLD_S`: then the
client gets it, and the node's progress marks as they come, because its own idle limit would end
the request otherwise. A failure after that ends as one after the first token does, with an error
the client can retry. When no other node is left for a retry, the client gets what the node itself
answered, for example a 503 with its `Retry-After`; without such an answer, a 502.

A running answer has no time limit (R30). A node counts as stalled after `STALL_S` without a mark
or a token (OP11), but only a node that promises marks for the whole of a streamed answer
(`ForwardNode.marks_every_s`). For any other a long prompt or a long tool call looks the same as a
stall, so only a dead connection, `ForwardNode.lost` or `ForwardNode.hung` ends the wait. A node that is
hung ends only the requests that brought nothing for `STALL_S`.
"""

import asyncio
import contextlib
import ssl
import time
from collections.abc import Awaitable, Callable
from pathlib import Path
from typing import Final

from dreamference.node.cluster_tls import ClusterTls, ClusterTlsError, Generation
from dreamference.node.group_endpoint.errors import GroupEndpointError
from dreamference.node.group_endpoint.forward_client import ForwardClient
from dreamference.node.group_endpoint.forward_events import ForwardEvents
from dreamference.node.group_endpoint.forward_node import ForwardNode
from dreamference.node.group_endpoint.forward_request import TOKENIZE_PATH, ForwardRequest
from dreamference.node.group_endpoint.forward_result import (
    CLIENT_GONE,
    CUT,
    FAILED,
    FINISHED,
    NO_LINK,
    ForwardResult,
)
from dreamference.node.group_endpoint.forward_stream import ForwardStream
from dreamference.node.group_endpoint.node_failed_error import (
    NO_COUNT,
    NODE_ERROR,
    REFUSED,
    NodeAnswer,
    NodeFailedError,
)
from dreamference.node.group_endpoint.node_link import NodeLink

CONNECT_S: Final[float] = 5.0
STALL_S: Final[float] = 30.0
HOLD_S: Final[float] = 45.0  # below the 60 s after which common proxies give up on a silent server
RETRIES: Final[int] = 1  # OP13
MARKS_PER_STALL: Final[int] = 2  # one late mark is no stall
WHOLE_LIMIT: Final[int] = 64 << 20
# A node's error answer is short and comes at once.
ERROR_LIMIT: Final[int] = 64 << 10
ERROR_S: Final[float] = 5.0
REFUSED_STATUSES: Final[tuple[int, ...]] = (
    401,
    403,
)  # the link's; the client's own were checked here
HTTP_OK: Final[int] = 200
NOT_FOUND: Final[int] = 404
FIRST_NODE_ERROR: Final[int] = 500
ANSWER_HEADERS: Final[tuple[str, ...]] = (
    "content-type",
    "cache-control",
    "retry-after",
    "x-ragon-drafter",
)
# Called with the node that failed and the kind of the failure: the next node, the error to give the
# client, or None when no other node is left.
Another = Callable[[ForwardNode, str], Awaitable[ForwardNode | GroupEndpointError | None]]


class Forwarder:
    """Sends requests to nodes over the cluster's mutual TLS."""

    def __init__(
        self,
        folder: Path | None = None,
        *,
        connect_s: float = CONNECT_S,
        stall_s: float = STALL_S,
        hold_s: float = HOLD_S,
        clock: Callable[[], float] = time.monotonic,
        held: Callable[[], str] | None = None,
    ) -> None:
        """Create a forwarder; it opens nothing yet.

        Args:
            folder: The folder of the primary's certificates; the usual one unless named.
            connect_s: The limit on connecting to a node.
            stall_s: The time without a mark or a token after which a node counts as stalled.
            hold_s: How long an answer without a token is held back.
            clock: Seconds source for the stall time on a hung node.
            held: Why the local engine is held, or an empty string.
        """
        self._folder = folder
        self._connect_s = connect_s
        self._stall_s = stall_s
        self._hold_s = hold_s
        self._clock = clock
        self._held = held
        self._tls: tuple[Generation, ssl.SSLContext] | None = None

    async def run(
        self,
        request: ForwardRequest,
        node: ForwardNode,
        client: ForwardClient,
        gone: Awaitable[None],
        another: Another,
    ) -> ForwardResult:
        """Forward one request and answer its client.

        Args:
            request: The request, already without anything about the user.
            node: The node chosen for it.
            client: Where the answer goes.
            gone: Ends when the client leaves. The node's connection is then closed at once,
                whatever the node is doing, and so it is when this call is cancelled.
            another: Chooses the node for the retry. It may wait for a seat.

        Returns:
            ForwardResult: How it ended. The client has had its answer or its error.
        """
        result = ForwardResult(node.node_id)
        work = asyncio.ensure_future(self._work(result, request, node, client, another))
        left = asyncio.ensure_future(gone)
        try:
            await asyncio.wait({work, left}, return_when=asyncio.FIRST_COMPLETED)
            if work.done():
                work.result()
        except ConnectionResetError:  # writing to the client failed
            result.outcome = CLIENT_GONE
        finally:
            work.cancel()
            left.cancel()
            await asyncio.gather(work, left, return_exceptions=True)
            result.status = client.status
        return result

    async def _work(
        self,
        result: ForwardResult,
        request: ForwardRequest,
        node: ForwardNode,
        client: ForwardClient,
        another: Another,
    ) -> None:
        error = GroupEndpointError.unreachable()
        answer: NodeAnswer | None = None
        until = time.monotonic() + self._hold_s
        for retry in range(RETRIES + 1):
            result.node_id = node.node_id
            try:
                await self._attempt(request, node, client, until)
            except NodeFailedError as failure:
                # What a count meets says nothing about the answers of the node: its checks do.
                kind = NO_COUNT if request.path == TOKENIZE_PATH else failure.kind
                result.failures.append((node.node_id, kind))
                answer = failure.answer or answer
            except ClusterTlsError:
                await client.error(error)
                result.outcome = NO_LINK
                return
            else:
                result.outcome = FINISHED
                return
            if client.opened:
                result.outcome = CUT
                return
            if retry < RETRIES:
                found = await another(node, kind)
                if found is None:
                    break
                if isinstance(found, GroupEndpointError):
                    error, answer = found, None
                    break
                node = found
        if answer is None:
            await client.error(error)
        else:
            await self._give(client, answer)
        result.outcome = FAILED

    async def _attempt(
        self, request: ForwardRequest, node: ForwardNode, client: ForwardClient, until: float
    ) -> None:
        link = NodeLink(node, None if node.local else self._context(), self._stall_s, self._clock)
        watches = [
            asyncio.ensure_future(self._drop_when_lost(node, link)),
            asyncio.ensure_future(self._drop_when_hung(node, link)),
        ]
        try:
            await link.open(self._connect_s)
            if request.path == TOKENIZE_PATH and node.local and self._held and self._held():
                raise NodeFailedError(NO_COUNT)
            await link.send(request)
            link.limit = self._mark_limit(request, node)
            status, headers = await link.head()
            if status in REFUSED_STATUSES:
                raise NodeFailedError(REFUSED)
            passed = [(name, headers[name]) for name in ANSWER_HEADERS if name in headers]
            if status >= FIRST_NODE_ERROR or (
                request.path == TOKENIZE_PATH and status == NOT_FOUND
            ):  # an older node has no such path
                raise NodeFailedError(NODE_ERROR, await self._said(link, (status, passed)))
            if request.count_in is None and headers.get("content-type", "").startswith(
                "text/event-stream"
            ):
                events = ForwardEvents(request.path)
                await ForwardStream(link, client, events, (status, passed), until).run()
            else:
                await self._whole(link, client, (status, passed), request.count_in)
        finally:
            link.drop()
            for watch in watches:
                watch.cancel()

    @staticmethod
    async def _whole(
        link: NodeLink,
        client: ForwardClient,
        head: tuple[int, list[tuple[str, str]]],
        count_in: Callable[[int, bytes], int | None] | None,
    ) -> None:
        """Pass on a whole answer, retrying a successful reply without a usable count."""
        status, _ = head
        body = await Forwarder._read(link, WHOLE_LIMIT)
        answer = (*head, body)
        if count_in is not None and status == HTTP_OK and count_in(status, body) is None:
            raise NodeFailedError(NO_COUNT, answer)
        await Forwarder._give(client, answer)

    @staticmethod
    async def _said(link: NodeLink, head: tuple[int, list[tuple[str, str]]]) -> NodeAnswer | None:
        """Return a node's own error answer; None when it is cut, slow or too long."""
        with contextlib.suppress(NodeFailedError, TimeoutError):
            async with asyncio.timeout(ERROR_S):
                return (*head, await Forwarder._read(link, ERROR_LIMIT))
        return None

    @staticmethod
    async def _read(link: NodeLink, limit: int) -> bytes:
        answer = bytearray()
        async for piece in link.body():
            answer += piece
            if len(answer) > limit:
                raise NodeFailedError(NODE_ERROR)
        return bytes(answer)

    @staticmethod
    async def _give(client: ForwardClient, answer: NodeAnswer) -> None:
        status, headers, body = answer
        await client.start(status, headers)
        await client.data(body)
        await client.end()

    def _mark_limit(self, request: ForwardRequest, node: ForwardNode) -> float | None:
        """Return the stall limit of a streamed answer, None when the node promises no marks."""
        every = node.marks_every_s
        if not request.stream or not every or every * MARKS_PER_STALL > self._stall_s:
            return None
        return self._stall_s

    @staticmethod
    async def _drop_when_lost(node: ForwardNode, link: NodeLink) -> None:
        if node.lost is not None:
            await node.lost.wait()
            link.drop()

    async def _drop_when_hung(self, node: ForwardNode, link: NodeLink) -> None:
        while node.hung is not None:
            await node.hung.wait()
            left = self._stall_s - link.quiet_s
            if left <= 0:
                link.drop()
                return
            await asyncio.sleep(left)

    def _context(self) -> ssl.SSLContext:
        """Return the primary's TLS context, a new one when its certificate or the trust changed."""
        generation = ClusterTls.generation(self._folder)
        if self._tls is None or self._tls[0] != generation:
            self._tls = (generation, ClusterTls.primary_client_context(self._folder))
        return self._tls[1]
