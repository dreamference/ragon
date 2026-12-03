"""The error a node's change lock raises when another admin holds it (row A25)."""

from __future__ import annotations


class FleetBusyError(RuntimeError):
    """A node's change lock is held by another admin."""

    def __init__(self, holder: str, running: str, since: str) -> None:
        """Keeps who holds the lock, what they run and since when.

        Args:
            holder: The admin holding the lock.
            running: The action they run.
            since: The time they took it.
        """
        super().__init__(f"{holder} is running {running} since {since}")
        self.holder = holder
        self.running = running
        self.since = since
