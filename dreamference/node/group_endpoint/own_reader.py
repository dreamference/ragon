"""The primary asks its own gate for the report that it asks of a node."""

import asyncio
import json
from collections.abc import Awaitable, Callable
from typing import Any

from dreamference.node.group_endpoint.placement import Placement
from dreamference.node.group_endpoint.report_reader import ReportReader

# Asks this machine for its report; the argument is what was seen of its dropped histories.
Ask = Callable[[str], Awaitable[dict[str, Any]]]


class OwnReader(ReportReader):
    """`ReportReader` for this machine, whose gate is asked by a call and not over the network."""

    def __init__(self, placement: Placement, ask: Ask) -> None:
        """Create it.

        Args:
            placement: The policy whose session table the reports change.
            ask: `ModelGateReport.report` of this machine's gate.
        """
        super().__init__(placement)
        self._own = ask

    async def _ask(self, node_id: str, host: str, port: int, limit_s: float) -> bytes:
        del host, port
        async with asyncio.timeout(limit_s):
            return json.dumps(await self._own(self._seen.get(node_id, ""))).encode()
