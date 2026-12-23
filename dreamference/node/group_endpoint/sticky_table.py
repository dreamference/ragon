"""The session table of the FrontDoor: which node holds a session's history.

Soft state in the primary's memory (specs/DREAMFERENCE_FRONTDOOR.md §2.4.4): empty after a restart
(R68), one entry per user and session id, so two users never share one (R70). An entry has no age
and no limit of its own: it goes when its node reports that it dropped the history, or when the
node is removed (R66).
"""

from collections.abc import Callable


class StickyTable:
    """An in-memory table of (user, session id) to home node."""

    def __init__(self) -> None:
        """Create an empty table."""
        self._homes: dict[tuple[str, str], tuple[str, int]] = {}

    def __len__(self) -> int:
        """Return the number of sessions that have a home."""
        return len(self._homes)

    def get(self, user: str, session: str) -> str | None:
        """Return the home node of a user's session, or None."""
        entry = self._homes.get((user, session))
        return None if entry is None else entry[0]

    def put(self, user: str, session: str, node: str, sent: int = 0) -> None:
        """Record that request number ``sent`` of the session went to the node; it moves this way."""
        self._homes[user, session] = (node, sent)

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
