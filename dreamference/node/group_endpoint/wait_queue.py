"""The one queue of the FrontDoor: who goes next (specs/DREAMFERENCE_FRONTDOOR.md §2.4.3).

Interactive requests go before background ones, and a background request that has waited ``W_up``
counts as interactive (OP8). Within a class the user served longest ago goes first, then the user
with the oldest waiting request; within a user the oldest request. The queue holds no clock and no
timer: every call that needs the time takes it.
"""

import heapq
from collections.abc import Callable, Iterator

from dreamference.node.group_endpoint.placement_limits import PlacementLimits
from dreamference.node.group_endpoint.placement_request import (
    BACKGROUND,
    INTERACTIVE,
    PlacementRequest,
)


class WaitQueue:
    """The waiting requests in the order in which they are looked at."""

    def __init__(self, limits: PlacementLimits) -> None:
        """Create an empty queue with the given waits."""
        self._limits = limits
        self._waiting: dict[int, PlacementRequest] = {}
        self._served: dict[str, int] = {}
        self._serves = 0

    def __len__(self) -> int:
        """Return the number of waiting requests."""
        return len(self._waiting)

    def __iter__(self) -> Iterator[PlacementRequest]:
        """Iterate over the waiting requests, in no useful order."""
        return iter(self._waiting.values())

    def get(self, request_id: int) -> PlacementRequest | None:
        """Return a waiting request, None when it is not waiting."""
        return self._waiting.get(request_id)

    def add(self, request: PlacementRequest, now: float) -> None:
        """Let a new or a failed request wait."""
        request.queued_since = now - request.waited_s
        self._waiting[request.request_id] = request

    def remove(self, request_id: int, now: float) -> PlacementRequest | None:
        """Take a request out of the queue; None when it is not waiting."""
        request = self._waiting.pop(request_id, None)
        if request is not None:
            request.waited_s = now - request.queued_since
        return request

    def serve(self, request: PlacementRequest, now: float) -> None:
        """Take out a request that is being sent; its user goes behind all others."""
        self.remove(request.request_id, now)
        self._serves += 1
        self._served[request.user] = self._serves

    def expire(self, now: float) -> list[PlacementRequest]:
        """Take out the requests whose longest wait has ended, oldest first."""
        over = sorted(r.request_id for r in self if now >= self._wait_end(r))
        return [self._waiting.pop(request_id) for request_id in over]

    def counts_as_interactive(self, request: PlacementRequest, now: float) -> bool:
        """Whether the request has the rights of an interactive one now (OP8)."""
        return request.klass == INTERACTIVE or now >= self._promotion(request)

    def in_order(self, now: float) -> list[PlacementRequest]:
        """Return the waiting requests in the order of §2.4.3."""
        oldest = self._oldest()
        return sorted(
            self,
            key=lambda r: (
                not self.counts_as_interactive(r, now),
                self._served.get(r.user, 0),
                oldest[r.user],
                r.request_id,
            ),
        )

    def position(
        self,
        request_id: int,
        now: float,
        competes: Callable[[PlacementRequest], bool] = lambda _request: True,
    ) -> int | None:
        """Return the place of a waiting request, 1 for the next one; None when it is not waiting.

        It is the place in which the requests would leave if each could be sent when its turn
        comes, so users take turns in it: a user with many waiting requests does not push the
        others back by all of them. Requests for which ``competes`` is false take no turn and have
        no place.
        """
        if request_id not in self._waiting:
            return None
        leaving = (r.request_id for r in self._turns(now, competes))
        return next(
            (place for place, leaver in enumerate(leaving, 1) if leaver == request_id), None
        )

    def next_deadline(self, now: float) -> float | None:
        """Return the first time after ``now`` at which a wait ends, or None."""
        ends: list[float] = []
        for request in self:
            ends.append(self._wait_end(request))
            if request.klass == BACKGROUND:
                ends.append(self._promotion(request))
            if request.home_until is not None:
                ends.append(request.home_until)
        return min((end for end in ends if end > now), default=None)

    def _turns(
        self, now: float, competes: Callable[[PlacementRequest], bool]
    ) -> Iterator[PlacementRequest]:
        """Yield the competing requests as they would leave, one turn of a user at a time.

        A user's oldest waiting request orders the users as in :meth:`in_order`, competing or not.
        """
        oldest = self._oldest()
        served = dict(self._served)
        turn = self._serves
        for urgent in (True, False):
            mine: dict[str, list[PlacementRequest]] = {}
            for request in sorted(filter(competes, self), key=lambda r: r.request_id, reverse=True):
                if self.counts_as_interactive(request, now) == urgent:
                    mine.setdefault(request.user, []).append(request)
            users = [(served.get(user, 0), oldest[user], user) for user in mine]
            heapq.heapify(users)
            while users:
                _, age, user = heapq.heappop(users)
                yield mine[user].pop()
                turn += 1
                served[user] = turn
                if mine[user]:
                    heapq.heappush(users, (turn, age, user))

    def _oldest(self) -> dict[str, int]:
        """Map each waiting user to the arrival number of their oldest waiting request."""
        oldest: dict[str, int] = {}
        for request in self:
            oldest[request.user] = min(
                request.request_id, oldest.get(request.user, request.request_id)
            )
        return oldest

    def _promotion(self, request: PlacementRequest) -> float:
        return request.queued_since + self._limits.promote_after_s

    def _wait_end(self, request: PlacementRequest) -> float:
        interactive = request.klass == INTERACTIVE
        limits = self._limits
        return request.queued_since + (
            limits.interactive_wait_s if interactive else limits.background_wait_s
        )
