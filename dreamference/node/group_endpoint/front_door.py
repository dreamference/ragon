"""The primary's door: which node runs a request, and its way there (specs/DREAMFERENCE_FRONTDOOR.md).

`FrontDoor` puts the parts together: the placement policy, the session table in it, the checks of
the nodes, the primary's own model, and the forwarding. The gate gives it each model request while
the cluster has nodes or Admin lowered a cap (`active`); else the gate works as on a single box.

The policy must be called by one at a time. Everything here runs in the gate's one event loop, and
no call into the policy waits for anything between its start and the end of `_act`, so the loop is
the one lock around the policy. A request that waits, or that is forwarded, only awaits its own
future or its own connections: it holds nothing that another request needs.
"""

import asyncio
import contextlib
import dataclasses
import functools
import logging
import time
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any, Final

from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.group_endpoint.door_nodes import DoorNode, read_door_nodes
from dreamference.node.group_endpoint.door_request import DoorRequest
from dreamference.node.group_endpoint.errors import GroupEndpointError
from dreamference.node.group_endpoint.forward import Forwarder
from dreamference.node.group_endpoint.forward_client import ForwardClient
from dreamference.node.group_endpoint.forward_node import ForwardNode
from dreamference.node.group_endpoint.forward_request import TOKENIZE_PATH
from dreamference.node.group_endpoint.forward_result import (
    CLIENT_GONE,
    FINISHED,
    REFUSED,
    UNFINISHED,
    ForwardResult,
)
from dreamference.node.group_endpoint.node_failed_error import NO_COUNT
from dreamference.node.group_endpoint.node_state import UNCHECKED
from dreamference.node.group_endpoint.node_states import EVERY_S, LIMIT_S, NodeStates
from dreamference.node.group_endpoint.own_model import OwnModel
from dreamference.node.group_endpoint.own_reader import Ask
from dreamference.node.group_endpoint.placement import DEFAULT_USER_SESSIONS, Placement
from dreamference.node.group_endpoint.placement_step import PlacementStep
from dreamference.node.group_endpoint.pool_state import PoolState
from dreamference.node.group_endpoint.report_reader import KeysFor, ReportReader
from dreamference.node.group_endpoint.routing_log import RoutingLog
from dreamference.node.group_endpoint.session_key import session_group
from dreamference.node.group_endpoint.session_lengths import SessionLengths
from dreamference.node.group_endpoint.waited_out import WaitedOut

LOG: Final[logging.Logger] = logging.getLogger(__name__)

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
        held: Callable[[], str],
    ) -> None:
        """Create it without nodes; `follow` starts it.

        Args:
            own: The primary's own engine, as it is to be reached now.
            state_dir: The gate's state, with the list of the nodes (`door_nodes.py`).
            certificates: The folder of the primary's certificates.
            settings: Admin's settings (`GatePlacement.node_settings`).
            ask: The report of this machine's gate (`ModelGateReport.report`).
            held: What holds the primary's own model now (`OwnModel.held`).
        """
        self._own_engine = own
        self._primary = own().node_id
        self._state_dir = state_dir
        self._placement = Placement(self._primary, held=held)
        self._settings = settings
        self._reader = ReportReader(self._placement, certificates)
        self._states = NodeStates(
            self._placement,
            self._reader,
            self._saved,
            self._pool_step,
            certificates=functools.partial(ClusterTls.status, certificates),
        )
        self._own = OwnModel(self._placement, self._primary, ask, self._pool_step, held)
        self._forwarder = Forwarder(certificates, held=held)
        # Set once each node and the own model were asked, so that "no node" can be told.
        self._known = asyncio.Event()
        self._listed: dict[str, DoorNode] = {}
        # Whether Admin saved a cap that counts without nodes too.
        self._capped = False
        self._readable = True
        # The requests that are not over, each with the time since which it waits, what was asked,
        # and whether a node has failed it already.
        self._turns: dict[int, tuple[Turn, float, DoorRequest, bool]] = {}
        self._waited_out = WaitedOut()
        self._routing = RoutingLog(state_dir)
        self._pool_state = PoolState(state_dir)
        self._errors = self._pool_state.errors()
        self._own.error = self._errors.pop(self._primary, None)
        self._timer: asyncio.TimerHandle | None = None
        self._tasks: list[asyncio.Task[None]] = []

    @property
    def active(self) -> bool:
        """Whether requests are placed here: there are nodes, or a cap on the primary itself."""
        return self.has_nodes or self._capped

    @property
    def has_nodes(self) -> bool:
        """Whether the cluster has nodes."""
        return bool(self._listed)

    def remember(self, lengths: SessionLengths) -> None:
        """Forget in the gate's lengths of the sessions what a node says that it dropped (UL-6)."""
        self._placement.lengths = lengths

    def hand_keys(self, keys_for: KeysFor) -> None:
        """Send each node the signing keys of the thinking blocks that it lacks, from now on."""
        self._reader.keys_for = keys_for

    def follow(self) -> None:
        """Read the list of the nodes and Admin's caps now and, once active, every few seconds."""
        self._read()
        self._states.follow_settings()
        if self.active and not self._tasks:
            self._tasks = [
                asyncio.create_task(self._reading()),
                asyncio.create_task(self._watch_own()),
                asyncio.create_task(self._telling()),
            ]

    def close(self) -> None:
        """Stop the checks and the timer."""
        self._states.close()
        for task in self._tasks:
            task.cancel()
        if self._timer is not None:
            self._timer.cancel()
        self._routing.close()

    @contextlib.contextmanager
    def own_seat(self) -> Iterator[None]:
        """Count a request that goes to the primary's own engine past the policy, while it runs."""
        request_id = self._placement.occupy()
        try:
            yield
        finally:
            self._act(self._placement.end(request_id))

    async def run(
        self,
        asked: DoorRequest,
        client: ForwardClient,
        gone: asyncio.Future[None],
        tap: dict[str, Any] | None = None,
    ) -> ForwardResult:
        """Answer one request and write its line in the routing log.

        Args:
            asked: The request.
            client: Where the answer goes.
            gone: Done when the client has left.
            tap: The gate's usage tap, which `client` fills, for the line's tokens.

        Returns:
            How it ended. The client has had its answer or its error.
        """
        began = time.monotonic()
        result = ForwardResult("", UNFINISHED)
        try:
            result = await self._run(asked, client, gone)
        finally:
            self._routing.add(asked, result, time.monotonic() - began, tap)
        return result

    async def _run(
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
        self._own.follow_hold()
        largest = self._placement.largest()
        if self._known.is_set() and largest is not None and asked.shortest > largest:
            return await self._refuse(client, GroupEndpointError.context_length_exceeded(largest))
        before = self._waited_out.waited(asked)
        request_id, step = self._placement.arrive(
            asked.user,
            asked.history,
            self._length(asked, largest),
            asked.klass,
            asked.group,
            waited_out=before is not None,
            moves_home=asked.forward.path != TOKENIZE_PATH,
        )
        turn = self._expect(request_id, asked, before or 0.0)
        told = retries = 0
        waited = 0.0

        async def another(node: ForwardNode, kind: str) -> Found:
            nonlocal told, retries
            told += 1
            self._failed(node.node_id, kind)
            again = self._expect(request_id, asked, waited, retry=True)
            step = self._placement.retry(request_id)
            if request_id in step.expired:  # no wait is left: the client gets the node's answer
                again.set_result(None)
            self._pool_step(step)
            found = await again
            retries += isinstance(found, ForwardNode)
            return found

        try:
            self._act(step)
            first: set[asyncio.Future[Any]] = {turn, gone}
            await asyncio.wait(first, return_when=asyncio.FIRST_COMPLETED)
            if not turn.done():
                return ForwardResult("", CLIENT_GONE)
            waited = time.monotonic() - self._turns[request_id][1]
            found = turn.result()
            if not isinstance(found, ForwardNode):  # None is for a retry only
                return await self._refuse(client, found or GroupEndpointError.unreachable())
            result = await self._forwarder.run(asked.forward, found, client, gone, another)
            result.retries = retries
            for node_id, kind in result.failures[told:]:
                self._failed(node_id, kind)
            answered = result.outcome == FINISHED and result.status < FIRST_ERROR
            if answered and asked.forward.path != TOKENIZE_PATH:  # a count runs no model
                self._states.request_answered(result.node_id)
            return result
        finally:
            self._turns.pop(request_id, None)
            self.over(request_id)

    def runs_already(self, user: str, headers: list[tuple[bytes, bytes]]) -> int:
        """Count a request the own engine got while none were placed here, until `over`."""
        named = {name.decode("latin-1"): value.decode("latin-1") for name, value in headers}
        return self._placement.runs_already(user, session_group(named, user), self._primary)

    def over(self, request_id: int) -> None:
        """A request has ended: its seat goes to one that waits."""
        self._states.follow_settings()  # first: a cap or a drain may have been saved meanwhile
        self._act(self._placement.end(request_id))

    def position(self, user: str, session: str | None) -> int | None:
        """The place in the queue of a user's session (R28), 1 for the next.

        Args:
            user: Who asks, as in the user's requests: nobody learns of another user's request.
            session: The key of the session's history (`named_session_key`).

        Returns:
            The best place of its waiting requests; None when none of them waits.
        """
        if session is None:
            return None
        places = [
            self._placement.position(request_id)
            for request_id, (_, _, asked, _) in self._turns.items()
            if (asked.user, asked.session) == (user, session)
        ]
        return min((place for place in places if place is not None), default=None)

    @staticmethod
    async def _refuse(client: ForwardClient, error: GroupEndpointError) -> ForwardResult:
        """Give the client an error although no node had its request."""
        try:
            await client.error(error)
        except ConnectionResetError:
            return ForwardResult("", CLIENT_GONE, client.status)
        return ForwardResult("", REFUSED, client.status, code=error.body["error"]["code"])

    def _saved(self) -> dict[str, Any] | None:
        """Admin's settings, once the caps in them on a user and the own model are taken over."""
        found = self._settings()
        if found is not None:
            most = found.get("user_cap") or DEFAULT_USER_SESSIONS
            if most != self._placement.user_sessions:
                self._act(self._placement.set_user_sessions(most))
            cap = found["nodes"].get(self._primary, {}).get("cap")
            self._own.lower(cap)
            self._capped = bool(found.get("user_cap") or cap)
        return found

    def _expect(
        self, request_id: int, asked: DoorRequest, waited_s: float = 0.0, *, retry: bool = False
    ) -> Turn:
        turn: Turn = asyncio.get_running_loop().create_future()
        self._turns[request_id] = (turn, time.monotonic() - waited_s, asked, retry)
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
            turn, _, asked, retry = self._turns[request_id]
            if turn.done():  # sent by a step of this loop
                continue
            largest = self._placement.largest()
            if retry:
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
            node = self._node(sent.node_id)
            self._turn(sent.request_id, node or GroupEndpointError.unreachable())
        for request_id in step.expired:
            _, since, asked, _ = self._turns[request_id]
            self._turn(request_id, self._expired(asked, time.monotonic() - since))
        if self._timer is not None:
            self._timer.cancel()
            self._timer = None
        due = self._placement.next_timer()
        if due is not None:
            loop = asyncio.get_running_loop()
            self._timer = loop.call_later(max(0.0, due - time.monotonic()), self._tick)

    def _tick(self) -> None:
        self._states.follow_settings()
        self._act(self._placement.tick())

    def _turn(self, request_id: int, found: Found) -> None:
        turn = self._turns[request_id][0]
        if not turn.done():
            turn.set_result(found)

    def _expired(self, asked: DoorRequest, waited_s: float) -> GroupEndpointError:
        """The error of a request whose longest wait has ended: what it waited for in vain."""
        largest = self._placement.largest()
        if largest is not None and asked.shortest > largest:  # the nodes with more room left
            return GroupEndpointError.context_length_exceeded(largest)
        self._waited_out.add(asked, waited_s)
        held = self._own.held() if largest is None else ""
        if held:  # no node is left, and the own model may not be used
            return GroupEndpointError.all_held(held)
        if self._placement.at_user_cap(asked.user, asked.group or asked.session):
            return GroupEndpointError.user_sessions(self._placement.user_sessions, waited_s)
        return GroupEndpointError.overloaded(waited_s)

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
        self._states.follow_settings()  # what ran or waited there may go to another node now
        if kind == NO_COUNT:
            return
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
            self._placement.set_speed(node_id, node.speed)
            error = self._errors.pop(node_id, None)
            self._states.add(node_id, node.host, node.port, tested=node.tested, error=error)
            if judged and not known:
                self._states.tested(node_id, node.problem, node.passed)

    async def _reading(self) -> None:
        while True:
            await asyncio.sleep(EVERY_S)
            self._read()
            self._states.follow_settings()  # without nodes no check of a node does it

    async def _telling(self) -> None:
        """Write the states for Admin; a slow or full disk delays this and nothing else."""
        failed = False
        while True:
            rows = {**self._states.rows(), self._primary: self._own.row()}
            for node_id, row in rows.items():
                row["sessions"] = self._placement.sessions_on(node_id)
            try:
                await asyncio.to_thread(self._pool_state.write, self._primary, rows)
                failed = False
            except OSError as error:
                if not failed:
                    LOG.warning("the states of the nodes are not written for Admin: %s", error)
                failed = True
            await asyncio.sleep(EVERY_S)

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
