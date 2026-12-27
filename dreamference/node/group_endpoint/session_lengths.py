"""How long each session's history is, for what a moved session pays (USAGE_LIMITS UL-6).

A node that gets a session for the first time reads its whole history, which another node has. The
person did not choose the move, so that history counts as cached, as it would have at home.

It is kept in memory beside the session table (`sticky_table.py`) and not in it: a node that is
removed takes its sessions' homes with it, and their lengths stay.
"""

from collections import OrderedDict
from typing import Final

MAX_SESSIONS: Final[int] = 10_000


class SessionLengths:
    """The prompt length of the last complete request of each session, and the node that had it."""

    def __init__(self, most: int = MAX_SESSIONS) -> None:
        """Start with none.

        Args:
            most: The sessions it holds; the one that was idle longest leaves first.
        """
        self._most = most
        self._known: OrderedDict[tuple[str, str], tuple[int, str]] = OrderedDict()

    def cached(
        self, user: str, session: str, parent: str | None, node: str, *, estimated: bool
    ) -> int:
        """The least that counts as cached of a session's request.

        Args:
            user: The user the session belongs to.
            session: The session's key.
            parent: The key of the session it was forked from: its history until its first answer.
            node: The node that has the request.
            estimated: Whether the engine did not report, so that nothing says what it had cached.

        Returns:
            The history's length when the request is not where the history is, or for an estimate;
            else 0: there the engine's own number counts.
        """
        found = self._known.get((user, session))
        if found is None and parent is not None:
            found = self._known.get((user, parent))
        if found is None:
            return 0
        length, home = found
        return length if estimated or home != node else 0

    def completed(self, user: str, session: str, length: int, node: str) -> None:
        """A request of the session was answered whole.

        Args:
            user: The user the session belongs to.
            session: The session's key.
            length: The tokens of its prompt.
            node: The node that answered it, which has the history now.
        """
        self._known.pop((user, session), None)
        self._known[user, session] = (length, node)
        while len(self._known) > self._most:
            self._known.popitem(last=False)

    def dropped(self, user: str, session: str, node: str) -> None:
        """The node that has a session's history dropped it: what it reads anew is new.

        A drop by a node that the session has left changes nothing.
        """
        found = self._known.get((user, session))
        if found is not None and found[1] == node:
            del self._known[user, session]
