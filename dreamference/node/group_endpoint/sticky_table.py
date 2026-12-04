"""The group endpoint's sticky table: which node holds a session's cached prefix.

Soft state in the primary's memory (specs/DREAMFERENCE_SINGLE_ENDPOINT.md §2.1): an entry is
kept for 2 hours idle, at most 100,000 entries, least recently used first out. Keys are scoped
by user id, so two users never share an entry. A second map remembers response id to session
key for 24 hours (the `previous_response_id` rule). Nothing here is wired in yet.
"""

import math
import time
from collections import OrderedDict
from collections.abc import Callable
from typing import Final

IDLE_EXPIRY_S: Final[float] = 2 * 3600.0
MAX_ENTRIES: Final[int] = 100_000
RESPONSE_ID_TTL_S: Final[float] = 24 * 3600.0


class StickyTable:
    """An in-memory LRU table of (user, key hash) to node id, with idle expiry."""

    def __init__(
        self,
        clock: Callable[[], float] = time.monotonic,
        idle_expiry_s: float = IDLE_EXPIRY_S,
        max_entries: int = MAX_ENTRIES,
        response_ttl_s: float = RESPONSE_ID_TTL_S,
    ) -> None:
        """Create an empty table.

        Args:
            clock: Seconds source; tests pass a fake.
            idle_expiry_s: Idle time after which an entry is gone.
            max_entries: Entry cap; the least recently used entry is evicted past it.
            response_ttl_s: How long a response id keeps its session key.
        """
        self._clock = clock
        self._idle = idle_expiry_s
        self._max = max_entries
        self._response_ttl = response_ttl_s
        self._entries: OrderedDict[tuple[str, str], tuple[str, float]] = OrderedDict()
        self._entries_time_ordered = True
        self._responses: OrderedDict[tuple[str, str], tuple[str, float]] = OrderedDict()

    def __len__(self) -> int:
        """Return the number of live session entries."""
        self._expire()
        return len(self._entries)

    def get(self, user: str, key: str) -> str | None:
        """Return the node id holding the key and refresh its idle clock, or None.

        Args:
            user: The user id the key is scoped to.
            key: The session key hash.
        """
        slot = (user, key)
        entry = self._entries.get(slot)
        if entry is None:
            return None
        now = self._clock()
        if now - entry[1] >= self._idle:
            del self._entries[slot]
            return None
        self._record_entry(slot, entry[0], now)
        return entry[0]

    def put(self, user: str, key: str, node: str) -> None:
        """Record or move a key's node, evicting the least recently used past the cap.

        Args:
            user: The user id the key is scoped to.
            key: The session key hash.
            node: The node id now holding the cached prefix.
        """
        self._expire()
        self._record_entry((user, key), node, self._clock())
        while len(self._entries) > self._max:
            self._entries.popitem(last=False)

    def drop(self, user: str, key: str) -> None:
        """Forget a key (its node is no longer eligible)."""
        self._entries.pop((user, key), None)

    def drop_node(self, node: str) -> int:
        """Forget every key held by a node; return how many were dropped."""
        doomed = [slot for slot, (held, _) in self._entries.items() if held == node]
        for slot in doomed:
            del self._entries[slot]
        return len(doomed)

    def keys_of(self, user: str) -> list[tuple[str, str, float]]:
        """List a user's live entries as (key, node, last-used time), oldest first."""
        self._expire()
        return [(key, node, at) for (who, key), (node, at) in self._entries.items() if who == user]

    def remember_response(self, user: str, response_id: str, key: str) -> None:
        """Map a response id to its session key for 24 hours."""
        self._expire_responses()
        slot = (user, response_id)
        self._responses[slot] = (key, self._clock())
        self._responses.move_to_end(slot)
        while len(self._responses) > self._max:
            self._responses.popitem(last=False)

    def key_for_response(self, user: str, response_id: str) -> str | None:
        """Return the session key a response id belongs to, or None when unknown or old."""
        slot = (user, response_id)
        entry = self._responses.get(slot)
        if entry is None:
            return None
        if self._clock() - entry[1] >= self._response_ttl:
            del self._responses[slot]
            return None
        return entry[0]

    def _record_entry(self, slot: tuple[str, str], node: str, now: float) -> None:
        """Record use at the end of the LRU and detect an injected clock going backwards."""
        if not self._entries:
            self._entries_time_ordered = not math.isnan(now)
        elif self._entries_time_ordered:
            newest = next(reversed(self._entries))
            self._entries_time_ordered = now >= self._entries[newest][1]
        self._entries[slot] = (node, now)
        self._entries.move_to_end(slot)

    def _expire(self) -> None:
        """Drop idle entries from the oldest end while timestamps are ordered."""
        now = self._clock()
        if self._entries_time_ordered:
            while self._entries:
                slot = next(iter(self._entries))
                if now - self._entries[slot][1] >= self._idle:
                    del self._entries[slot]
                else:
                    break
        else:
            # An injected clock can put an older timestamp at the end of the LRU.
            for slot in [s for s, (_, at) in self._entries.items() if now - at >= self._idle]:
                del self._entries[slot]
        self._expire_responses()

    def _expire_responses(self) -> None:
        """Drop response ids older than their time to live (insertion order is time order)."""
        now = self._clock()
        while self._responses:
            slot = next(iter(self._responses))
            if now - self._responses[slot][1] < self._response_ttl:
                break
            del self._responses[slot]
