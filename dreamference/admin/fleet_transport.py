"""What the primary supplies to a fleet run: each node's change lock and the hop (row A25)."""

from __future__ import annotations

from collections.abc import Mapping
from contextlib import AbstractContextManager
from typing import Any, Protocol

from dreamference.admin.fleet_busy_error import FleetBusyError  # noqa: F401 - named in the docs


class FleetTransport(Protocol):
    """What the primary supplies: each node's change lock and the hop that runs an action there."""

    def lock(self, node: str, action: str) -> AbstractContextManager[None]:
        """Takes the node's change lock for one action.

        Raises:
            FleetBusyError: Another admin holds it.
        """
        ...

    def run(self, node: str, action: str, inputs: Mapping[str, Any]) -> Mapping[str, Any]:
        """Runs the action on the node; the answer is the runner's result envelope."""
        ...
