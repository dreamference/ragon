"""The primary's own model in the pool of the placement policy (specs/DREAMFERENCE_FRONTDOOR.md R33).

It is asked for the same report as a node, on this machine and without TLS, every 3 s. It is in the
pool while it lists its model. It takes requests last (rule 4 of §2.4.2), so its rules are simpler
than a node's: one good check brings it in, and an engine that does not tell its load stays in.
"""

import asyncio
import contextlib
import logging
import sys
from collections.abc import Callable
from typing import Final

from dreamference.node.group_endpoint.node_report import READY, NodeReport
from dreamference.node.group_endpoint.node_report_error import NodeReportError
from dreamference.node.group_endpoint.node_state import MISSES_TO_DOWN
from dreamference.node.group_endpoint.node_states import EVERY_S, GONE, LIMIT_S
from dreamference.node.group_endpoint.own_reader import Ask, OwnReader
from dreamference.node.group_endpoint.placement import Placement
from dreamference.node.group_endpoint.placement_step import PlacementStep

LOG: Final[logging.Logger] = logging.getLogger(__name__)


class OwnModel:
    """Puts the primary's model into the pool and takes it out."""

    def __init__(
        self,
        placement: Placement,
        primary_id: str,
        ask: Ask,
        on_step: Callable[[PlacementStep], None],
    ) -> None:
        """Create it outside the pool.

        Args:
            placement: The policy.
            primary_id: The id under which it is in the pool.
            ask: `ModelGateReport.report` of this machine's gate.
            on_step: Gets each step of the policy that a change led to.
        """
        self._placement = placement
        self._primary = primary_id
        self._reader = OwnReader(placement, ask)
        self._on_step = on_step
        self._wake = asyncio.Event()
        self._misses = 0
        self._room: tuple[int, int] | None = None

    async def watch(self) -> None:
        """Check it until cancelled."""
        while True:
            self._wake.clear()
            await self.check()
            with contextlib.suppress(TimeoutError):
                await asyncio.wait_for(self._wake.wait(), EVERY_S)

    async def check(self) -> None:
        """Ask once and bring the pool in line with the answer."""
        report = None
        try:
            report, step = await self._reader.read(self._primary, "", 0, LIMIT_S)
            self._on_step(step)
        except (NodeReportError, TimeoutError):
            pass
        except Exception:  # a watch that ends for good would leave the model in the pool
            LOG.exception("the check of the primary's own model failed")
        room = None if report is None else self._seats(report)
        self._misses = 0 if room is not None else self._misses + 1
        if room is not None or self._misses >= MISSES_TO_DOWN:
            self._enter(room)

    def failed(self, kind: str) -> None:
        """A request failed on it; `kind` is `NodeFailedError.kind`."""
        if kind in GONE:
            self._enter(None)
        self._wake.set()

    @staticmethod
    def _seats(report: NodeReport) -> tuple[int, int] | None:
        """Its seats and longest request; None while it lists no model.

        SGLang and vLLM do not name a cap. They queue by themselves, as they do on a single box, so
        no limit is made up here. A hold is not looked at: that is ragon-tracker #1121.
        """
        if report.state != READY and report.max_length is None:
            return None
        seats = sys.maxsize if report.cap is None else report.cap
        return seats, sys.maxsize if report.max_length is None else report.max_length

    def _enter(self, room: tuple[int, int] | None) -> None:
        if room == self._room:
            return
        self._room = room
        if room is None:
            self._on_step(self._placement.node_out(self._primary))
        else:
            self._on_step(
                self._placement.node_ready(self._primary, seats=room[0], max_length=room[1])
            )
