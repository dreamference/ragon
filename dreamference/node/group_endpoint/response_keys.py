"""The response ids of the last 24 hours and the session key each belongs to.

It serves the ``previous_response_id`` rule of ``session_key``; no placement decision reads it.
"""

import time
from collections import OrderedDict
from collections.abc import Callable
from typing import Final

MAX_RESPONSE_IDS: Final[int] = 100_000
RESPONSE_ID_TTL_S: Final[float] = 24 * 3600.0


class ResponseKeys:
    """An in-memory map of (user, response id) to session key."""

    def __init__(
        self,
        clock: Callable[[], float] = time.monotonic,
        max_entries: int = MAX_RESPONSE_IDS,
        ttl_s: float = RESPONSE_ID_TTL_S,
    ) -> None:
        """Create an empty map.

        Args:
            clock: Seconds source; tests pass a fake.
            max_entries: Response ids kept; the oldest goes first.
            ttl_s: How long a response id keeps its session key.
        """
        self._clock = clock
        self._max = max_entries
        self._ttl = ttl_s
        self._keys: OrderedDict[tuple[str, str], tuple[str, float]] = OrderedDict()

    def remember(self, user: str, response_id: str, key: str) -> None:
        """Map a response id to its session key for 24 hours."""
        self._expire()
        slot = (user, response_id)
        self._keys[slot] = (key, self._clock())
        self._keys.move_to_end(slot)
        while len(self._keys) > self._max:
            self._keys.popitem(last=False)

    def key_for(self, user: str, response_id: str) -> str | None:
        """Return the session key a response id belongs to, or None when unknown or old."""
        self._expire()
        entry = self._keys.get((user, response_id))
        return entry[0] if entry else None

    def _expire(self) -> None:
        """Drop response ids older than their time to live (insertion order is time order)."""
        now = self._clock()
        while self._keys:
            slot = next(iter(self._keys))
            if now - self._keys[slot][1] < self._ttl:
                break
            del self._keys[slot]
