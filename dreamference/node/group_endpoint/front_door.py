"""The primary's door: which node runs a request, and its way there (specs/DREAMFERENCE_FRONTDOOR.md).

`FrontDoor` puts the parts together: the placement policy, the session table in it, the checks of
the nodes, the primary's own model, and the forwarding. The gate gives it each model request while
the cluster has nodes (`active`); without nodes the gate works as on a single box.

The policy must be called by one at a time. Everything here runs in the gate's one event loop, and
no call into the policy waits for anything between its start and the end of `_act`, so the loop is
the one lock around the policy. A request that waits, or that is forwarded, only awaits its own
future or its own connections: it holds nothing that another request needs.
"""

import asyncio
import dataclasses
import functools
import logging
import sys
import time
from collections.abc import Callable
from pathlib import Path
from typing import Any, Final

from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.group_endpoint.door_nodes import DoorNode, read_door_nodes
from dreamference.node.group_endpoint.door_request import DoorRequest
from dreamference.node.group_endpoint.errors import GroupEndpointError
from dreamference.node.group_endpoint.forward import Forwarder
from dreamference.node.group_endpoint.forward_client import ForwardClient
from dreamference.node.group_endpoint.forward_node import ForwardNode
from dreamference.node.group_endpoint.forward_result import (
    CLIENT_GONE,
    FINISHED,
    REFUSED,
    ForwardResult,
)
from dreamference.node.group_endpoint.node_state import UNCHECKED
from dreamference.node.group_endpoint.node_states import EVERY_S, LIMIT_S, NodeStates
from dreamference.node.group_endpoint.own_model import OwnModel
from dreamference.node.group_endpoint.own_reader import Ask
from dreamference.node.group_endpoint.placement import Placement
from dreamference.node.group_endpoint.placement_step import PlacementStep
from dreamference.node.group_endpoint.report_reader import ReportReader

LOG: Final[logging.Logger] = logging.getLogger(__name__)

# The cap on a user's sessions comes with ragon-tracker #1105. Until then nobody waits for it.
NO_CAP: Final[int] = sys.maxsize
FIRST_ERROR: Final[int] = 400
LOOK_S: Final[float] = 0.05
# Where a request goes, the error its client gets, or None: no node is left for its retry.
Found = ForwardNode | GroupEndpointError | None
Turn = asyncio.Future[Found]


class FrontDoor:
    """The nodes of the cluster and the requests that wait for them or run on them."""

    def __init__(
        self,
        own: Callable[[], ForwardNode],
        state_dir: Path,
        certificates: Path,
        settings: Callable[[], dict[str, Any] | None],
        ask: Ask,
    ) -> None:
        """Create it without nodes; `follow` starts it.

        Args:
            own: The primary's own engine, as it is to be reached now.
            state_dir: The gate's state, with the list of the nodes (`door_nodes.py`).
            certificates: The folder of the primary's certificates.
            settings: Admin's settings (`GatePlacement.node_settings`).
            ask: The report of this machine's gate (`ModelGateReport.report`).
        """
        self._own_engine = own
        self._primary = own().node_id
        self._state_dir = state_dir
        self._placement = Placement(self._primary, user_sessions=NO_CAP)
        self._states = NodeStates(
            self._placement,
            ReportReader(self._placement, certificates),
            settings,
            self._pool_step,
            certificates=functools.partial(ClusterTls.status, certificates),
        )
        self._own = OwnModel(self._placement, self._primary, ask, self._pool_step)
        self._forwarder = Forwarder(certificates)
        # Set once each node and the own model were asked, so that "no node" can be told.
        self._known = asyncio.Event()
        self._listed: dict[str, DoorNode] = {}
        self._readable = True
        # The requests that are not over, each with the time since which it waits, and what was
        # asked; None for a retry.
        self._turns: dict[int, tuple[Turn, float, DoorRequest | None]] = {}
        self._timer: asyncio.TimerHandle | None = None
        self._tasks: list[asyncio.Task[None]] = []

    @property
    def active(self) -> bool:
        """Whether the cluster has nodes."""
        return bool(self._listed)

    def follow(self) -> None:
        """Read the list of the nodes now and, once there is one, every few seconds."""
        self._read()
        if self.active and not self._tasks:
            self._tasks = [
                asyncio.create_task(self._reading()),
                asyncio.create_task(self._watch_own()),
            ]

    def close(self) -> None:
        """Stop the checks and the timer."""
        self._states.close()
        for task in self._tasks:
            task.cancel()
        if self._timer is not None:
            self._timer.cancel()

    async def run(
        self, asked: DoorRequest, client: ForwardClient, gone: asyncio.Future[None]
    ) -> ForwardResult:
        """Answer one request: wait for its turn, forward it, and retry it once if its node fails.

        Args:
            asked: The request.
            client: Where the answer goes.
            gone: Done when the client has left.

        Returns:
            How it ended. The client has had its answer or its error.
        """
        self._states.follow_settings()
        largest = self._placement.largest()
        if self._known.is_set() and largest is not None and asked.shortest > largest:
            return await self._refuse(client, GroupEndpointError.context_length_exceeded(largest))
        request_id, step = self._placement.arrive(
            asked.user, asked.session, self._length(asked, largest), group=asked.group
        )
        turn = self._expect(request_id, asked)
        told = 0

        async def another(node: ForwardNode, kind: str) -> Found:
            nonlocal told
            told += 1
            self._failed(node.node_id, kind)
            again = self._expect(request_id, None)
            self._pool_step(self._placement.retry(request_id))
            return await again

        try:
            self._act(step)
            first: set[asyncio.Future[Any]] = {turn, gone}
            await asyncio.wait(first, return_when=asyncio.FIRST_COMPLETED)
            if not turn.done():
                return ForwardResult("", CLIENT_GONE)
            found = turn.result()
            if not isinstance(found, ForwardNode):  # None is for a retry only
                return await self._refuse(client, found or GroupEndpointError.unreachable())
            result = await self._forwarder.run(asked.forward, found, client, gone, another)
            for node_id, kind in result.failures[told:]:
                self._failed(node_id, kind)
            if result.outcome == FINISHED and result.status < FIRST_ERROR:
                self._states.request_answered(result.node_id)
            return result
        finally:
            self._turns.pop(request_id, None)
            self._act(self._placement.end(request_id))

    @staticmethod
    async def _refuse(client: ForwardClient, error: GroupEndpointError) -> ForwardResult:
        """Give the client an error although no node had its request."""
        try:
            await client.error(error)
        except ConnectionResetError:
            return ForwardResult("", CLIENT_GONE, client.status)
        return ForwardResult("", REFUSED, client.status)

    def _expect(self, request_id: int, asked: DoorRequest | None) -> Turn:
        turn: Turn = asyncio.get_running_loop().create_future()
        self._turns[request_id] = (turn, time.monotonic(), asked)
        return turn

    @staticmethod
    def _length(asked: DoorRequest, largest: int | None) -> int:
        """The length to place a request by.

        One that is perhaps too long goes to the node with the most room, whose engine counts.
        """
        if largest is None:
            return asked.shortest
        return max(asked.shortest, min(asked.length, largest))

    def _pool_step(self, step: PlacementStep) -> None:
        """Do a step after which the pool may be another one, and look at who still waits."""
        self._act(step)
        self._look_again()

    def _look_again(self) -> None:
        """Answer the waiting requests that no node of the pool can run, and measure the others.

        Only once every node was asked: before that a node that could run them may be missing.
        """
        if not self._known.is_set():
            return
        for request_id in self._placement.waiting():
            turn, _, asked = self._turns[request_id]
            if turn.done():  # sent by a step of this loop
                continue
            largest = self._placement.largest()
            if asked is None:
                if not self._placement.has_node(request_id):
                    self._leave(request_id, None)
            elif largest is not None and asked.shortest > largest:
                self._leave(request_id, GroupEndpointError.context_length_exceeded(largest))
            elif largest is not None:
                length = self._length(asked, largest)
                self._act(self._placement.measured(request_id, length))

    def _leave(self, request_id: int, found: GroupEndpointError | None) -> None:
        """Take a waiting request out of the queue and tell it why."""
        self._turns[request_id][0].set_result(found)
        self._act(self._placement.end(request_id))

    def _act(self, step: PlacementStep) -> None:
        """Do all that a step of the policy asks for: it may be about any waiting request."""
        for sent in step.sent:
            self._turn(sent.request_id, self._node(sent.node_id))
        for request_id in step.expired:
            self._turn(request_id, None)
        if self._timer is not None:
            self._timer.cancel()
            self._timer = None
        due = self._placement.next_timer()
        if due is not None:
            loop = asyncio.get_running_loop()
            self._timer = loop.call_later(max(0.0, due - time.monotonic()), self._tick)

    def _tick(self) -> None:
        self._act(self._placement.tick())

    def _turn(self, request_id: int, node: ForwardNode | None) -> None:
        turn, since, _ = self._turns[request_id]
        if not turn.done():
            waited = time.monotonic() - since
            turn.set_result(GroupEndpointError.overloaded(waited) if node is None else node)

    def _node(self, node_id: str) -> ForwardNode | None:
        """Where a node is now, at the moment a request is sent to it."""
        if node_id == self._primary:
            return dataclasses.replace(self._own_engine(), lost=self._own.lost, hung=self._own.hung)
        node = self._states.node(node_id)
        if node is None or node.report is None:
            return None
        marks = node.report.marks_every_s
        return ForwardNode(node_id, node.host, node.port, marks, lost=node.lost, hung=node.hung)

    def _failed(self, node_id: str, kind: str) -> None:
        if node_id == self._primary:
            self._own.failed(kind)
        else:
            self._states.request_failed(node_id, kind)

    def _read(self) -> None:
        """Bring the watched nodes in line with the list of the host."""
        listed = read_door_nodes(self._state_dir)
        if (listed is not None) != self._readable:
            self._readable = listed is not None
            LOG.warning("the list of the nodes is %s", "read" if self._readable else "unusable")
        if listed is None:
            return
        before, self._listed = self._listed, listed
        for node_id in before.keys() - listed.keys():
            self._states.remove(node_id)
        for node_id, node in listed.items():
            was = before.get(node_id)
            verdict = (node.tested, node.problem, node.passed)
            known = was is not None and (was.tested, was.problem, was.passed) == verdict
            judged = node.tested or bool(node.problem)
            if was is not None and not known and not judged:  # removed and paired again
                self._states.remove(node_id)
            self._states.add(node_id, node.host, node.port, tested=node.tested)
            if judged and not known:
                self._states.tested(node_id, node.problem, node.passed)

    async def _reading(self) -> None:
        while True:
            await asyncio.sleep(EVERY_S)
            self._read()

    async def _watch_own(self) -> None:
        """Watch the own model, but give the nodes the time of one check to come first.

        The primary answers itself at once. Without the wait it would get the first requests after
        a restart, although it is to be used last.
        """
        until = time.monotonic() + LIMIT_S
        while time.monotonic() < until and any(
            node.state.reason == UNCHECKED for node in self._states.nodes()
        ):
            await asyncio.sleep(LOOK_S)
        await self._own.check()
        self._known.set()
        self._look_again()
        await self._own.watch()
