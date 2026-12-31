"""The placement policy of the FrontDoor (specs/DREAMFERENCE_FRONTDOOR.md §2.4.1 to §2.4.5).

:class:`Placement` decides for each model request which node runs it and when. It is a pure policy:
the caller reports events, one method each, and gets back what to do now as a
:class:`PlacementStep`. It does no I/O, starts no thread and no timer, and reads the time only from
the clock it was given, so the same events with the same clock give the same decisions (R27).
Whether the primary's own model is held (OP31) it asks the same way, right before it sends. The
caller serializes the calls and calls :meth:`Placement.tick` at :meth:`Placement.next_timer`.

The symbols in the comments (``P``, ``R(n)``, ``Q(n)``, ``W_home``) are those of §2.4.1.
"""

from __future__ import annotations

import math
import time
from collections import Counter
from collections.abc import Callable, Collection, Mapping
from typing import Final

from dreamference.node.group_endpoint.conversation_start import ConversationStart
from dreamference.node.group_endpoint.forked_session import ForkedSession
from dreamference.node.group_endpoint.placement_limits import PlacementLimits
from dreamference.node.group_endpoint.placement_request import (
    BACKGROUND,
    INTERACTIVE,
    PlacementRequest,
)
from dreamference.node.group_endpoint.placement_step import PlacementStep
from dreamference.node.group_endpoint.sent_request import SentRequest
from dreamference.node.group_endpoint.session_lengths import SessionLengths
from dreamference.node.group_endpoint.sticky_table import StickyTable
from dreamference.node.group_endpoint.wait_queue import WaitQueue

DEFAULT_USER_SESSIONS: Final[int] = 4

HOME: Final[str] = "home"
PARENT: Final[str] = "parent"
LEAST_LOADED: Final[str] = "least-loaded"
PRIMARY: Final[str] = "primary"


class Placement:
    """The pool, the running and waiting requests, and the rules of §2.4.2 and §2.4.3."""

    def __init__(
        self,
        primary_id: str,
        *,
        user_sessions: int = DEFAULT_USER_SESSIONS,
        limits: PlacementLimits | None = None,
        clock: Callable[[], float] = time.monotonic,
        held: Callable[[], str] = str,
    ) -> None:
        """Create a policy with an empty pool.

        Args:
            primary_id: The node id of the primary's own model ``p``. It joins the pool like any
                node, with :meth:`node_ready`, while the model is loaded.
            user_sessions: ``K``, the cap on parallel sessions of one user.
            limits: The waits and the reserved seats; the spec's defaults when absent.
            clock: Seconds source that never goes back; read once per event.
            held: Why ``p`` may get no request now; empty when it may. While it is held no event
                sends one there, and it is out of the pool until :meth:`node_ready`.
        """
        self._primary = primary_id
        self._user_sessions = _checked_user_sessions(user_sessions)
        self._limits = limits or PlacementLimits()
        self._clock = clock
        self._held = held
        self._now = clock()
        # P: node id to its seats C(n) and the longest request it accepts.
        self._pool: dict[str, tuple[int, int]] = {}
        # v(n): the speed readings that are known, also of nodes outside the pool.
        self._speeds: dict[str, float] = {}
        self._table = StickyTable()
        # What a session's history counts for when it moves: a node that dropped it takes it away.
        self.lengths = SessionLengths()
        # The same for the starts of conversations without a session id. A table of its own: many
        # requests that never come back must not push the sessions out.
        self._starts = StickyTable()
        self._queue = WaitQueue(self._limits)
        self._running: dict[int, tuple[PlacementRequest, str]] = {}
        self._running_on: Counter[str] = Counter()
        # The requests of `occupy`, all on the primary.
        self._occupied: set[int] = set()
        self._sessions: dict[str, Counter[str | int]] = {}
        self._given: dict[str, int] = {}
        self._gives = 0
        self._arrivals = 0

    def arrive(  # noqa: PLR0913 - each is one thing that the placement of a request goes by
        self,
        user: str,
        session: str | ForkedSession | ConversationStart | None,
        length: int,
        klass: str = INTERACTIVE,
        group: str | None = None,
        *,
        waited_out: bool = False,
        moves_home: bool = True,
    ) -> tuple[int, PlacementStep]:
        """A request arrived.

        Args:
            user: The user id.
            session: The history key, for the session table and the home. A request without one
                gives the start of its conversation, or None or empty. For a later turn the node
                that had this start last is the home. A first turn has no history anywhere, so
                equal ones spread over the nodes. A fork gives its parent's key with its own.
            length: Its length in tokens, compared with the nodes' limits.
            klass: ``INTERACTIVE`` or ``BACKGROUND``.
            group: The session group, used only by the user cap: requests of one group count as
                one session. None or empty: the history key serves, and without both the request
                is a session of its own.
            waited_out: It is a client's repetition of a request whose longest wait has ended: it
                is sent in this step, to any node, or it expires in this step.
            moves_home: False for a request that goes to the home without setting one.

        Returns:
            The request's id for the later events, and the step.

        Raises:
            ValueError: ``klass`` is neither class.
        """
        if klass not in (INTERACTIVE, BACKGROUND):
            raise ValueError(f"unknown request class: {klass!r}")
        now = self._read_clock()
        self._arrivals += 1
        start = session if isinstance(session, ConversationStart) else None
        fork = session if isinstance(session, ForkedSession) else None
        key = fork.key if fork else session if isinstance(session, str) and session else None
        request = PlacementRequest(
            self._arrivals, user, key, klass, length, group=group or None, start=start
        )
        request.waited_out = waited_out
        request.parent = fork.parent if fork else None
        request.moves_home = moves_home
        return request.request_id, self._enqueue(request, now)

    def occupy(self) -> int:
        """A request that only the primary's engine can answer starts there, without a wait.

        It takes a seat until :meth:`end`, also one above the cap, so that the primary gets no
        placed request while such ones fill it (R19). It has no home, and since it never waits it
        does not count for the user's cap.

        Returns:
            Its id, for :meth:`end`.
        """
        self._arrivals += 1
        self._occupied.add(self._arrivals)
        self._running_on[self._primary] += 1
        return self._arrivals

    def _enqueue(self, request: PlacementRequest, now: float) -> PlacementStep:
        if request.waited_out:
            request.home_until = now
        self._queue.add(request, now)
        step = self._run(now)
        if request.waited_out and self._queue.remove(request.request_id, now) is not None:
            step = PlacementStep(step.sent, (*step.expired, request.request_id))
        return step

    def end(self, request_id: int) -> PlacementStep:
        """A request is over: finished, failed for good, or cancelled, running or waiting.

        A request that is over already changes nothing, so a cancel may cross with the finish.
        """
        now = self._read_clock()
        if request_id in self._occupied:
            self._occupied.remove(request_id)
            self._running_on[self._primary] -= 1
        elif self._queue.remove(request_id, now) is None and request_id in self._running:
            self._release(request_id)
        return self._run(now)

    def retry(self, request_id: int) -> PlacementStep:
        """The node failed a running request, which goes back to the queue for another node.

        It keeps its arrival time and the time it already waited. How often a request is retried
        (OP13) is the caller's decision.

        Raises:
            KeyError: The request is not running.
        """
        now = self._read_clock()
        request, node_id = self._release(request_id)
        request.failed.add(node_id)
        return self._enqueue(request, now)

    def node_ready(self, node_id: str, *, seats: int, max_length: int) -> PlacementStep:
        """A node is Ready, or its cap or length limit changed.

        Args:
            node_id: The node, or the primary's own id.
            seats: ``C(n)``. Below the number of running requests those finish (R19).
            max_length: The longest request in tokens that the node accepts.

        Raises:
            ValueError: ``seats`` is negative.
        """
        if seats < 0:
            raise ValueError(f"a node cannot have {seats} seats")
        self._pool[node_id] = (seats, max_length)
        return self._run(self._read_clock())

    def set_speed(self, node_id: str, speed: float | None) -> None:
        """Take over a node's speed reading, which weights its load in rule 3 (OP42).

        No waiting request can be sent because of it: it only ranks the nodes with a free seat, and
        a request that waits has none. The primary's own model is used last whatever its speed.

        Args:
            node_id: The node, in the pool or not yet.
            speed: ``v(n)`` in tokens per second; None when there is no reading.

        Raises:
            ValueError: The speed is not a positive number.
        """
        if speed is None:
            self._speeds.pop(node_id, None)
            return
        if not 0 < speed < math.inf:
            raise ValueError(f"a node cannot have the speed {speed}")
        self._speeds[node_id] = speed

    def node_out(self, node_id: str) -> PlacementStep:
        """A node is not Ready any more: down, draining or held out.

        Its running requests go on until :meth:`end` or :meth:`retry`; its sessions keep their
        entries and return to it if it is Ready again before they moved.
        """
        self._pool.pop(node_id, None)
        return self._run(self._read_clock())

    def node_removed(self, node_id: str) -> PlacementStep:
        """A node was removed from the cluster: its sessions have no home any more (R66)."""
        self._pool.pop(node_id, None)
        self._given.pop(node_id, None)
        self._speeds.pop(node_id, None)
        self._table.drop_node(node_id)
        self._starts.drop_node(node_id)
        return self._run(self._read_clock())

    def history_dropped(self, node_id: str, user: str, session: str) -> PlacementStep:
        """A node reports that it dropped the history of a user's session (R66)."""
        self._table.drop(user, session, node_id)
        self.lengths.dropped(user, session, node_id)
        return self._run(self._read_clock())

    @property
    def sent(self) -> int:
        """How many requests were sent so far: what `histories_dropped` calls ``asked_at``."""
        return self._gives

    def histories_dropped(
        self, node_id: str, sessions: Collection[str] | None, asked_at: int
    ) -> tuple[PlacementStep, bool]:
        """A node's report names the histories it dropped (R66).

        The report and a request can cross. A named session that was sent to the node after the
        report was asked for, or that has a request running there, keeps its entry: that request
        makes the history anew. When all were dropped every entry goes, those too: no later report
        would name one of them again, and a home forgotten in vain costs one slower turn. Starts go
        only then: no node knows them, so no report names one.

        Args:
            node_id: The node.
            sessions: The history keys it dropped; None when it dropped all of them.
            asked_at: :attr:`sent` at the time the node was asked.

        Returns:
            The step, and whether a session that was named kept its entry. The request may have
            ended and its history gone too before the node answered, so the node must be asked for
            these drops again: it names the session still, unless it holds a history of it now.
        """
        kept = False
        busy = {(r.user, r.session) for r, node in self._running.values() if node == node_id}

        def gone(user: str, session: str, sent: int) -> bool:
            nonlocal kept
            if sessions is not None and session not in sessions:
                return False
            if sessions is None or (sent <= asked_at and (user, session) not in busy):
                self.lengths.dropped(user, session, node_id)
                return True
            kept = True
            return False

        self._table.drop_where(node_id, gone)
        if sessions is None:
            self._starts.drop_node(node_id)
        return self._run(self._read_clock()), kept

    @property
    def user_sessions(self) -> int:
        """``K``, the cap on parallel sessions of one user."""
        return self._user_sessions

    def at_user_cap(self, user: str, slot: str | int | None) -> bool:
        """Whether the user's other running sessions fill the cap (rule 1).

        Args:
            user: The user id.
            slot: What the request in question counts as: its group, else its history key; None
                for a request without both, which is a session of its own.
        """
        sessions: Mapping[str | int, int] = self._sessions.get(user, {})
        return len(sessions) - (slot in sessions) >= self._user_sessions

    def set_user_sessions(self, user_sessions: int) -> PlacementStep:
        """Admin changed ``K``, the cap on parallel sessions of one user.

        Raises:
            ValueError: The cap is below 1.
        """
        self._user_sessions = _checked_user_sessions(user_sessions)
        return self._run(self._read_clock())

    def tick(self) -> PlacementStep:
        """A timer ended; see :meth:`next_timer`."""
        return self._run(self._read_clock())

    def next_timer(self) -> float | None:
        """Return the clock time at which to call :meth:`tick`, or None when nothing waits."""
        return self._queue.next_deadline(self._now)

    def position(self, request_id: int) -> int | None:
        """Return the place of a request in the queue (R28), 1 for the next.

        Only requests that compete for a seat have a place: None for one that is not waiting, and
        for one that the user cap or the wait for its home holds back.
        """
        now = max(self._now, self._clock())

        def competes(request: PlacementRequest) -> bool:
            if self._at_user_cap(request):
                return False
            waits = request.home_until is not None and now < request.home_until
            return not (waits and self._home(request) is not None)

        return self._queue.position(request_id, now, competes)

    def room(self, node_id: str) -> tuple[int, int] | None:
        """Return the seats and the longest request of a node of the pool, None for any other."""
        return self._pool.get(node_id)

    def largest(self) -> int | None:
        """Return the longest request in tokens that any Ready node accepts, None without a node."""
        return max((longest for _, longest in self._pool.values()), default=None)

    def has_node(self, request_id: int) -> bool:
        """Whether a Ready node could run this waiting request, now or once it has a seat."""
        request = self._queue.get(request_id)
        return request is not None and any(self._fits(node, request) for node in self._pool)

    def waiting(self) -> tuple[int, ...]:
        """Return the ids of the waiting requests, oldest first."""
        return tuple(sorted(request.request_id for request in self._queue))

    def measured(self, request_id: int, length: int) -> PlacementStep:
        """A waiting request counts as `length` tokens long from now on; else nothing changes."""
        request = self._queue.get(request_id)
        if request is None or request.length == length:
            return PlacementStep()
        request.length = length
        return self._run(self._read_clock())

    def _read_clock(self) -> float:
        self._now = max(self._now, self._clock())
        return self._now

    def _run(self, now: float) -> PlacementStep:
        """Run the queue: send the first request that can go, and repeat until none can.

        Every event ends here and nothing is sent elsewhere, so a hold is looked at here.
        """
        if self._primary in self._pool and self._held():
            del self._pool[self._primary]
        expired = tuple(r.request_id for r in self._queue.expire(now))
        sent: list[SentRequest] = []
        while (decision := self._next(now)) is not None:
            request, node_id, reason = decision
            self._send(request, node_id, now)
            sent.append(SentRequest(request.request_id, node_id, reason))
        return PlacementStep(tuple(sent), expired)

    def _next(self, now: float) -> tuple[PlacementRequest, str, str] | None:
        # Q(n) cannot change for a node during one pass: a request that starts to wait for its
        # home finds it full, and it is then full for every request behind it too.
        queued = self._waiting_for_home(now)
        for request in self._queue.in_order(now):
            choice = self._choose(request, queued, now)
            if choice is not None:
                return request, *choice
        return None

    def _choose(
        self, request: PlacementRequest, queued: Mapping[str, int], now: float
    ) -> tuple[str, str] | None:
        """Apply the rules of §2.4.2 to one request: the node and the reason, or None to wait."""
        if self._at_user_cap(request):
            return None
        home = self._home(request)
        if home is not None:
            if self._has_seat(home, request, now):
                return home, HOME
            if request.home_until is None:
                request.home_until = now + self._limits.home_wait_s
            if now < request.home_until:
                return None
        elif request.parent is not None:
            # A fork begins with its parent's history. It never waits for that node (A35).
            node = self._table.get(request.user, request.parent)
            if node and self._fits(node, request) and self._has_seat(node, request, now):
                return node, PARENT
        free = [n for n in self._pool if self._fits(n, request) and self._has_seat(n, request, now)]
        backends = [n for n in free if n != self._primary]
        if backends:
            # A node without a reading counts as fast as the slowest one that has one.
            slowest = min((self._speeds[n] for n in backends if n in self._speeds), default=1.0)
            return min(backends, key=lambda n: self._rank(n, queued, slowest)), LEAST_LOADED
        return (self._primary, PRIMARY) if free else None

    def _home(self, request: PlacementRequest) -> str | None:
        """The node to try first: the one with the session's history, if the request fits it.

        Without a session id that is the node that had the start of the conversation last (A34).
        """
        if request.session is not None:
            home = self._table.get(request.user, request.session)
        elif request.start is not None and request.start.later:
            home = self._starts.get(request.user, request.start.key)
        else:
            return None
        return home if home is not None and self._fits(home, request) else None

    def _rank(
        self, node_id: str, queued: Mapping[str, int], unread: float
    ) -> tuple[float, int, int, str]:
        """The order of rule 3, smallest first: load, free seats, longest without work, id (OP4).

        The load is ``(L(n) + 1) / v(n)`` (OP42), so among equal speeds the least loaded is first.
        `unread` is the speed of a node without a reading.
        """
        running = self._running_on[node_id]
        free = self._pool[node_id][0] - running
        load = (running + queued.get(node_id, 0) + 1) / self._speeds.get(node_id, unread)
        return load, -free, self._given.get(node_id, 0), node_id

    def _fits(self, node_id: str, request: PlacementRequest) -> bool:
        node = self._pool.get(node_id)
        return node is not None and node_id not in request.failed and request.length <= node[1]

    def _has_seat(self, node_id: str, request: PlacementRequest, now: float) -> bool:
        seats, _ = self._pool[node_id]
        if seats >= self._limits.reserve_from_seats and not self._queue.counts_as_interactive(
            request, now
        ):
            seats -= self._limits.reserved_seats
        return self._running_on[node_id] < seats

    def _at_user_cap(self, request: PlacementRequest) -> bool:
        return self.at_user_cap(request.user, _session_slot(request))

    def _waiting_for_home(self, now: float) -> Counter[str]:
        """``Q(n)``: the requests that wait by rule 2b, by home."""
        queued: Counter[str] = Counter()
        for request in self._queue:
            waits = request.home_until is not None and now < request.home_until
            if waits and not self._at_user_cap(request):
                home = self._home(request)
                if home is not None:
                    queued[home] += 1
        return queued

    def _send(self, request: PlacementRequest, node_id: str, now: float) -> None:
        self._queue.serve(request, now)
        self._running[request.request_id] = (request, node_id)
        self._running_on[node_id] += 1
        self._sessions.setdefault(request.user, Counter())[_session_slot(request)] += 1
        self._gives += 1
        self._given[node_id] = self._gives
        if not request.moves_home:
            return
        if request.session is not None:
            self._table.put(
                request.user, request.session, node_id, self._gives, self._running_sessions()
            )
        elif request.start is not None:
            self._starts.put(
                request.user, request.start.key, node_id, self._gives, self._running_starts()
            )

    def runs_already(self, user: str, group: str | None, node_id: str) -> int:
        """Count a request that a node ran before requests were placed here, until its `end`.

        It takes its seat and counts for its user's cap; its history is not known.
        """
        self._arrivals += 1
        request = PlacementRequest(self._arrivals, user, None, INTERACTIVE, 0, group=group)
        self._running[request.request_id] = (request, node_id)
        self._running_on[node_id] += 1
        self._sessions.setdefault(user, Counter())[_session_slot(request)] += 1
        return request.request_id

    def _release(self, request_id: int) -> tuple[PlacementRequest, str]:
        """Free the seat of a running request."""
        request, node_id = self._running.pop(request_id)
        self._running_on[node_id] -= 1
        if request.session is not None:
            self._table.touch(request.user, request.session, self._running_sessions())
        elif request.start is not None:
            self._starts.touch(request.user, request.start.key, self._running_starts())
        sessions = self._sessions[request.user]
        slot = _session_slot(request)
        sessions[slot] -= 1
        if not sessions[slot]:
            del sessions[slot]
        if not sessions:
            del self._sessions[request.user]
        return request, node_id

    def sessions_on(self, node_id: str) -> int:
        """Return how many sessions hold a seat on a node, counted as for the user cap."""
        running = [request for request, node in self._running.values() if node == node_id]
        return len({(request.user, _session_slot(request)) for request in running})

    def _running_sessions(self) -> set[tuple[str, str | None]]:
        return {(r.user, r.session) for r, _ in self._running.values()}

    def _running_starts(self) -> set[tuple[str, str | None]]:
        return {(r.user, r.start.key) for r, _ in self._running.values() if r.start is not None}


def _session_slot(request: PlacementRequest) -> str | int:
    """What the request counts as for the user cap: its group, else its history key, else itself."""
    return request.group or request.session or request.request_id


def _checked_user_sessions(user_sessions: int) -> int:
    if user_sessions < 1:
        raise ValueError(f"the cap on a user's sessions must be at least 1, not {user_sessions}")
    return user_sessions
