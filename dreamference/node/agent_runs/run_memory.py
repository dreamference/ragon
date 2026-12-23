"""How much memory one more agent run may take: the rule Night Shift already uses.

The free memory, less what the running runs may still take of their own limits, must cover the
reserve and the whole limit of the next run.
"""

from collections.abc import Iterable
from typing import Final

from dreamference.night_shift.night_shift_host import NightShiftHost
from dreamference.node.node_job import MEMORY_RESERVE

UNKNOWN_MOST: Final[int] = 1  # runs at once where the free memory cannot be read


class RunMemory:
    """The memory check of the queue of agent runs."""

    @staticmethod
    def available() -> int | None:
        """The free memory in bytes; None where it cannot be read (not Linux)."""
        try:
            return NightShiftHost.mem_available_bytes() or None
        except (OSError, ValueError):
            return None

    @staticmethod
    def fits(needed: int, available: int | None, running: Iterable[tuple[int, int]]) -> bool:
        """Whether one more run fits.

        Args:
            needed: The next run's memory limit.
            available: What `available` answered.
            running: The limit and the present use of each run that holds a place.
        """
        held = list(running)
        if available is None:
            return len(held) < UNKNOWN_MOST
        promised = sum(max(0, limit - used) for limit, used in held)
        return available - promised >= MEMORY_RESERVE + needed
