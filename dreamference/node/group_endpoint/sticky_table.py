"""The session table of the FrontDoor: which node holds a session's history.

Soft state in the primary's memory (specs/DREAMFERENCE_FRONTDOOR.md §2.4.4): empty after a restart
(R68), one entry per user and session id, so two users never share one (R70). An entry has no age:
it goes when its node reports that it dropped the history, or when the node is removed (R66). The
table has a size, because not every engine reports what it dropped: a new entry in a full table
takes the place of the one that has been idle longest.
"""

from collections.abc import Callable, Container
from itertools import islice
from typing import Final

# Far more histories than the nodes of a cluster hold at once.
MAX_ENTRIES: Final[int] = 10_000


class StickyTable:
    """An in-memory table of (user, session id) to home node."""

    def __init__(self, max_entries: int = MAX_ENTRIES) -> None:
        """Create an empty table; more entries than ``max_entries`` stay only while all run."""
        self._max_entries = max_entries
        # In the order of their last use, the longest idle first.
        self._homes: dict[tuple[str, str], tuple[str, int]] = {}

    def __len__(self) -> int:
        """Return the number of sessions that have a home."""
        return len(self._homes)

    def get(self, user: str, session: str) -> str | None:
        """Return the home node of a user's session, or None."""
        entry = self._homes.get((user, session))
        return None if entry is None else entry[0]

    def put(
        self,
        user: str,
        session: str,
        node: str,
        sent: int = 0,
        running: Container[tuple[str, str | None]] = (),
    ) -> None:
        """Record that request number ``sent`` of the session went to the node; it moves this way.

        When the table is full, the longest idle session that is not in ``running`` leaves it.
        """
        self._homes.pop((user, session), None)
        self._shrink(self._max_entries - 1, running)
        self._homes[user, session] = (node, sent)

    def touch(
        self, user: str, session: str, running: Container[tuple[str, str | None]] = ()
    ) -> None:
        """Record that a request of the session ended: it is idle from now on.

        A table that grew over its size while sessions ran goes back to it: the longest idle
        sessions that are not in ``running`` leave.
        """
        entry = self._homes.pop((user, session), None)
        if entry is not None:
            self._homes[user, session] = entry
        self._shrink(self._max_entries, running)

    def _shrink(self, size: int, running: Container[tuple[str, str | None]]) -> None:
        excess = len(self._homes) - size
        if excess > 0:
            idle = (slot for slot in self._homes if slot not in running)
            for slot in list(islice(idle, excess)):
                del self._homes[slot]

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
        if self.get(user, session) != node:
            return False
        del self._homes[user, session]
        return True

    def drop_node(self, node: str) -> int:
        """Forget every session of a removed node; return how many there were."""
        return self.drop_where(node, lambda _user, _session, _sent: True)

    def drop_where(self, node: str, gone: Callable[[str, str, int], bool]) -> int:
        """Forget the sessions of a node that ``gone(user, session, sent)`` picks; return how many."""
        doomed = [
            slot for slot, (home, sent) in self._homes.items() if home == node and gone(*slot, sent)
        ]
        for slot in doomed:
            del self._homes[slot]
        return len(doomed)
