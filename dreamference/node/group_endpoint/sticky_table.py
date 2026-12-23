"""The session table of the FrontDoor: which node holds a session's history.

Soft state in the primary's memory (specs/DREAMFERENCE_FRONTDOOR.md §2.4.4): empty after a restart
(R68), one entry per user and session id, so two users never share one (R70). An entry has no age
and no limit of its own: it goes when its node reports that it dropped the history, or when the
node is removed (R66).

A second map remembers response id to session key for 24 hours. It serves the
``previous_response_id`` rule of ``session_key`` and no placement decision reads it.
"""

import time
from collections import OrderedDict
from collections.abc import Callable
from typing import Final

MAX_RESPONSE_IDS: Final[int] = 100_000
RESPONSE_ID_TTL_S: Final[float] = 24 * 3600.0


class StickyTable:
    """An in-memory table of (user, session id) to home node."""

    def __init__(
        self,
        clock: Callable[[], float] = time.monotonic,
        max_response_ids: int = MAX_RESPONSE_IDS,
        response_ttl_s: float = RESPONSE_ID_TTL_S,
    ) -> None:
        """Create an empty table.

        Args:
            clock: Seconds source for the response ids; tests pass a fake.
            max_response_ids: Response ids kept; the oldest goes first.
            response_ttl_s: How long a response id keeps its session key.
        """
        self._clock = clock
        self._max_responses = max_response_ids
        self._response_ttl = response_ttl_s
        self._homes: dict[tuple[str, str], str] = {}
        self._responses: OrderedDict[tuple[str, str], tuple[str, float]] = OrderedDict()

    def __len__(self) -> int:
        """Return the number of sessions that have a home."""
        return len(self._homes)

    def get(self, user: str, session: str) -> str | None:
        """Return the home node of a user's session, or None."""
        return self._homes.get((user, session))

    def put(self, user: str, session: str, node: str) -> None:
        """Record that a request of the session was sent to the node; a session moves this way."""
        self._homes[user, session] = node

    def drop(self, user: str, session: str, node: str) -> bool:
        """Forget a history the node reports as dropped.

        Args:
            user: The user the session belongs to.
            session: The session id.
            node: The node that dropped the history.

        Returns:
            True when the entry went. The report of a node the session has since moved away from
            changes nothing: the entry already names the new home.
        """
        if self._homes.get((user, session)) != node:
            return False
        del self._homes[user, session]
        return True

    def drop_node(self, node: str) -> int:
        """Forget every session of a removed node; return how many there were."""
        doomed = [slot for slot, home in self._homes.items() if home == node]
        for slot in doomed:
            del self._homes[slot]
        return len(doomed)

    def remember_response(self, user: str, response_id: str, key: str) -> None:
        """Map a response id to its session key for 24 hours."""
        self._expire_responses()
        slot = (user, response_id)
        self._responses[slot] = (key, self._clock())
        self._responses.move_to_end(slot)
        while len(self._responses) > self._max_responses:
            self._responses.popitem(last=False)

    def key_for_response(self, user: str, response_id: str) -> str | None:
        """Return the session key a response id belongs to, or None when unknown or old."""
        self._expire_responses()
        entry = self._responses.get((user, response_id))
        return entry[0] if entry else None

    def _expire_responses(self) -> None:
        """Drop response ids older than their time to live (insertion order is time order)."""
        now = self._clock()
        while self._responses:
            slot = next(iter(self._responses))
            if now - self._responses[slot][1] < self._response_ttl:
                break
            del self._responses[slot]
