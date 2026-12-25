"""The primary's way to its advisor machines, a pool of its own (FRONTDOOR R34, tracker #1122).

`frontdoor-nodes.json` names them beside the nodes, not among them:

    {"version": 1, "nodes": {...}, "advisors": {"<node id>": {"host": "<address>", "port": 18930}}}

So a coder request finds no advisor machine to go to, and an advisor request goes to nothing else.
The advisor's own HTTP front answers there (`dreamference/advisor/advisor_link_server.py`), one
question at a time. Its 429 goes on to the client, which waits and asks again as it does with an
advisor on its own machine; so the primary keeps no queue here.
"""

import asyncio
import json
from collections import Counter
from collections.abc import Awaitable
from pathlib import Path
from typing import Any, Final

from dreamference.node.cluster_tls import ClusterTls, ClusterTlsError
from dreamference.node.group_endpoint.errors import GroupEndpointError
from dreamference.node.group_endpoint.forward import Forwarder
from dreamference.node.group_endpoint.forward_client import ForwardClient
from dreamference.node.group_endpoint.forward_node import ForwardNode
from dreamference.node.group_endpoint.forward_request import ForwardRequest
from dreamference.node.group_endpoint.forward_result import ForwardResult
from dreamference.node.group_endpoint.node_failed_error import NODE_ERROR, NodeFailedError
from dreamference.node.group_endpoint.node_link import NodeLink

MODELS_PATH: Final[str] = "/v1/models"
CHAT_PATH: Final[str] = "/v1/chat/completions"
# Below the 2 s a client gives its probe (`Env::probe_timeout` in ragon-rs/advise/src/hook.rs).
PROBE_S: Final[float] = 1.5
# What the advisor's front reads (`MAX_BODY` of `dreamference/advisor/http_constants.py`).
BODY_LIMIT: Final[int] = 4 << 20
ANSWER_LIMIT: Final[int] = 64 << 10
OK: Final[int] = 200
READY: Final[str] = "ready"
PROBE: Final[ForwardRequest] = ForwardRequest(MODELS_PATH, (), b"", False, (), "GET")

Advisors = dict[str, tuple[str, int]]


class AdvisorPool:
    """Sends the clients' questions to the advisor machines."""

    def __init__(self, folder: Path | None = None) -> None:
        """Create the pool; it opens nothing yet.

        Args:
            folder: The folder of the primary's cluster certificates; the usual one unless named.
        """
        self._folder = folder
        self._forwarder = Forwarder(folder, connect_s=PROBE_S)
        self._running: Counter[str] = Counter()
        self._asked: list[str] = []  # the one asked last at the end

    @staticmethod
    def listed(rows: dict[str, Any]) -> Advisors:
        """Return the address of each advisor machine; a row that names none counts for nothing."""
        return {
            name: (row["host"], row["port"])
            for name, row in rows.items()
            if isinstance(row, dict)
            and isinstance(row.get("host"), str)
            and type(row.get("port")) is int
        }

    async def model(self, advisors: Advisors) -> dict[str, Any] | None:
        """Return what an advisor says of its model, a ready one's first; None when none answers."""
        asked = (self._said(name, *place) for name, place in advisors.items())
        said = [model for model in await asyncio.gather(*asked) if model is not None]
        return next((model for model in said if model.get("state") == READY), *said[:1] or [None])

    async def _said(self, name: str, host: str, port: int) -> dict[str, Any] | None:
        try:
            model = (await self.look(self._folder, name, host, port))["data"][0]
        except (NodeFailedError, ClusterTlsError, ValueError, LookupError, TypeError):
            return None
        return model if isinstance(model, dict) else None

    @staticmethod
    async def look(folder: Path | None, name: str, host: str, port: int) -> dict[str, Any]:
        """Ask one machine for its advisor's model list.

        Args:
            folder: The folder of the primary's cluster certificates.
            name: The machine's node id; its certificate must carry it.
            host: Its address.
            port: The port of its advisor for the primary.

        Raises:
            NodeFailedError: No advisor of this machine answers there in `PROBE_S`.
            ClusterTlsError: This primary has no usable certificate.
            ValueError: The answer is no JSON object.
        """
        context = ClusterTls.primary_client_context(folder)
        link = NodeLink(ForwardNode(name, host, port, None), context, PROBE_S)
        answer = bytearray()
        try:
            async with asyncio.timeout(PROBE_S):
                await link.open(PROBE_S)
                await link.send(PROBE)
                status, _ = await link.head()
                async for piece in link.body():
                    answer += piece
                    if len(answer) > ANSWER_LIMIT:
                        raise NodeFailedError(NODE_ERROR)
        except TimeoutError as error:
            raise NodeFailedError(NODE_ERROR) from error
        finally:
            link.drop()
        said = json.loads(bytes(answer))
        if status != OK or not isinstance(said, dict):
            raise ValueError("no model list")
        return said

    async def ask(
        self,
        advisors: Advisors,
        request: ForwardRequest,
        client: ForwardClient,
        gone: Awaitable[None],
    ) -> ForwardResult:
        """Send a question to the least busy advisor, and to another one when that one fails.

        Args:
            advisors: The advisor machines, at least one.
            request: The question, already without anything about the user.
            client: Where the answer goes.
            gone: Ends when the client leaves; the advisor then stops its work.
        """
        order = sorted(advisors, key=lambda name: (self._running[name], self._turn(name)))
        taken: list[str] = []

        def take() -> ForwardNode:
            name = order.pop(0)
            self._running[name] += 1
            taken.append(name)
            self._asked = [*(each for each in self._asked if each != name), name]
            return ForwardNode(name, *advisors[name], None)

        async def another(_node: ForwardNode, _kind: str) -> ForwardNode | GroupEndpointError | None:
            return take() if order else None

        try:
            return await self._forwarder.run(request, take(), client, gone, another)
        finally:
            self._running.subtract(taken)

    def _turn(self, name: str) -> int:
        return self._asked.index(name) if name in self._asked else -1
