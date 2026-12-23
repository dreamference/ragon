"""The primary's own model in the pool of the placement policy (specs/DREAMFERENCE_FRONTDOOR.md R33).

It is asked for the same report as a node, on this machine and without TLS, every 3 s. It is in the
pool while it lists its model. It takes requests last (rule 4 of §2.4.2), so its rules are simpler
than a node's: one good check brings it in, and an engine that does not tell its load stays in.
A job or a maintenance that holds this machine takes it out like a drain (OP31), from the next
request on: what runs there goes on, and the door and the nodes are not touched.

Its requests end as a node's do (`lost`, `hung`). An engine that froze still gets a report from its
gate, one without a model. That is `hung` after `HUNG_S` and ends only what does not move; `lost`
needs two checks in a row without any report.
"""

import asyncio
import contextlib
import logging
import sys
import time
from collections.abc import Callable
from typing import Any, Final

from dreamference.node.group_endpoint.node_report import READY, NodeReport
from dreamference.node.group_endpoint.node_report_error import UNREACHABLE, NodeReportError
from dreamference.node.group_endpoint.node_state import DOWN, DRAINING, MISSES_TO_DOWN, NodeState
from dreamference.node.group_endpoint.node_state import READY as READY_STATE
from dreamference.node.group_endpoint.node_states import EVERY_S, GONE, LIMIT_S
from dreamference.node.group_endpoint.own_reader import Ask, OwnReader
from dreamference.node.group_endpoint.placement import Placement
from dreamference.node.group_endpoint.placement_step import PlacementStep
from dreamference.node.group_endpoint.pool_state import error_row

LOG: Final[logging.Logger] = logging.getLogger(__name__)


class OwnModel:
    """Puts the primary's model into the pool and takes it out.

    Attributes:
        lost: As `WatchedNode.lost`: take it anew for each request.
        hung: As `WatchedNode.hung`.
        error: As `WatchedNode.error`.
        held: As it was given.
    """

    def __init__(
        self,
        placement: Placement,
        primary_id: str,
        ask: Ask,
        on_step: Callable[[PlacementStep], None],
        held: Callable[[], str],
    ) -> None:
        """Create it outside the pool.

        Args:
            placement: The policy.
            primary_id: The id under which it is in the pool.
            ask: `ModelGateReport.report` of this machine's gate.
            on_step: Gets each step of the policy that a change led to.
            held: Why no request may go to it now, in words for a client; empty when one may.
        """
        self._placement = placement
        self._primary = primary_id
        self._reader = OwnReader(placement, ask)
        self._on_step = on_step
        self.held = held
        self._wake = asyncio.Event()
        self._misses = 0
        # Only for `lost` and `hung`: the pool has the simpler rules above.
        self._state = NodeState(tested=True)
        self.lost = asyncio.Event()
        self.hung = asyncio.Event()
        self.error: tuple[str, float] | None = None
        # What the engine offers: the room before Admin's cap.
        self._offered: tuple[int, int] | None = None
        self._cap: int | None = None
        self._version: str | None = None

    async def watch(self) -> None:
        """Check it until cancelled."""
        while True:
            self._wake.clear()
            await self.check()
            with contextlib.suppress(TimeoutError):
                await asyncio.wait_for(self._wake.wait(), EVERY_S)

    async def check(self) -> None:
        """Ask once and bring the pool in line with the answer."""
        report, silent = None, False
        try:
            report, step = await self._reader.read(self._primary, "", 0, LIMIT_S)
            self._on_step(step)
        except (NodeReportError, TimeoutError):
            pass
        except OSError:
            silent = True
        except Exception:  # a watch that ends for good would leave the model in the pool
            LOG.exception("the check of the primary's own model failed")
        room = None if report is None else self._seats(report)
        # First, because a request that waits is sent as soon as the model is in the pool.
        self._tell(report, serves=room is not None, silent=silent)
        self._misses = 0 if room is not None else self._misses + 1
        if self.held():  # also when the policy took it out itself: look at who waits
            self._offered = None
            self._on_step(self._placement.node_out(self._primary))
        elif room is not None or self._misses >= MISSES_TO_DOWN:
            self._enter(room)

    def follow_hold(self) -> None:
        """Take it out if it is held by now; the checks bring it back.

        The policy sends nothing to a held model by itself. This is for who asks the pool what it
        has room for before the policy's next step.
        """
        if self._placement.room(self._primary) is not None and self.held():
            self._enter(None)

    def _tell(self, report: NodeReport | None, *, serves: bool, silent: bool) -> None:
        """Bring `lost` and `hung` in line with a check."""
        now, before = time.monotonic(), self._state.failure
        if report is not None:
            self._version = report.version
        hold = str(report.hold.get("kind")) if report is not None and report.hold else ""
        if serves:
            self._state.good(hold)
            if self.lost.is_set():
                self.lost = asyncio.Event()
        else:
            why = UNREACHABLE if report is None else report.state
            self._state.missed(why, now, hold, silent=silent)
        failure = self._state.failure
        if failure and (self.error is None or failure != before):
            self.error = (failure, time.time())
        if self._state.dead:
            self.lost.set()
        if self._state.hung(now):
            self.hung.set()
        else:
            self.hung.clear()

    def failed(self, kind: str) -> None:
        """A request failed on it; `kind` is `NodeFailedError.kind`."""
        self.error = (kind, time.time())
        if kind in GONE:
            self._enter(None)
        self._wake.set()

    @staticmethod
    def _seats(report: NodeReport) -> tuple[int, int] | None:
        """Its seats and longest request; None while it lists no model.

        SGLang and vLLM do not name a cap. They queue by themselves, as they do on a single box, so
        no limit is made up here.
        """
        if report.state != READY and report.max_length is None:
            return None
        seats = sys.maxsize if report.cap is None else report.cap
        return seats, sys.maxsize if report.max_length is None else report.max_length

    def row(self) -> dict[str, Any]:
        """Return what `PoolState` writes of it, without the sessions."""
        word, reason = self._state.word, self._state.reason
        if self._offered is not None:  # its rules are simpler than a node's
            word, reason = READY_STATE, ""
        elif word == READY_STATE:
            word = DRAINING if self.held() else DOWN
        seats = None if self._offered is None else self._offered[0]
        return {
            "state": word,
            "reason": reason,
            "version": self._version,
            "seats": None if seats == sys.maxsize else seats,
            "error": error_row(self.error),
        }

    def lower(self, cap: int | None) -> None:
        """Take over the cap Admin saved (R55); None takes it away."""
        if cap != self._cap:
            self._cap = cap
            self._enter(self._offered)

    def _enter(self, room: tuple[int, int] | None) -> None:
        self._offered = room
        if room is not None and self._cap is not None:
            room = (min(room[0], self._cap), room[1])
        if room == self._placement.room(self._primary):
            return
        if room is None:
            self._on_step(self._placement.node_out(self._primary))
        else:
            self._on_step(
                self._placement.node_ready(self._primary, seats=room[0], max_length=room[1])
            )
