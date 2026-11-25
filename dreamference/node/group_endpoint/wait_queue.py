"""The wait queue of the group endpoint: per-user round-robin, interactive before batch.

A request with no free slot waits here for up to ``queue_wait_s``. Interactive requests go first;
a batch request that has waited ``PROMOTE_AFTER_S`` counts as interactive. Within a class, users
take turns (the user served last goes to the back), and one user's requests leave oldest first.
The clock is passed in, so the queue holds no timer.
"""

from collections import namedtuple
from typing import Final

INTERACTIVE: Final[str] = "interactive"
BATCH: Final[str] = "batch"
PROMOTE_AFTER_S: Final[float] = 60.0


Ticket = namedtuple("Ticket", ["seq", "user", "klass", "enqueued_at"])
"""One waiting request: arrival number, user, class (``interactive``/``batch``), clock at arrival."""


class WaitQueue:
    """Waiting requests, handed out fairly."""

    def __init__(self, promote_after_s: float = PROMOTE_AFTER_S) -> None:
        """Create an empty queue.

        Args:
            promote_after_s: Seconds after which a batch ticket counts as interactive.
        """
        self._promote_after_s = promote_after_s
        self._tickets: list[Ticket] = []
        self._served: dict[str, int] = {}
        self._arrived: dict[str, int] = {}
        self._tick = 0
        self._seq = 0

    def __len__(self) -> int:
        """Number of waiting requests."""
        return len(self._tickets)

    def add(self, user: str, klass: str, now: float) -> Ticket:
        """Queue a request.

        Args:
            user: The requesting user.
            klass: ``interactive`` or ``batch``.
            now: The clock reading.

        Returns:
            The ticket.

        Raises:
            ValueError: When ``klass`` is neither class.
        """
        if klass not in (INTERACTIVE, BATCH):
            raise ValueError(f"unknown request class: {klass!r}")
        self._seq += 1
        ticket = Ticket(self._seq, user, klass, now)
        self._tickets.append(ticket)
        self._arrived.setdefault(user, self._seq)
        self._served.setdefault(user, 0)
        return ticket

    def remove(self, ticket: Ticket) -> bool:
        """Drop a ticket (the client left, or its wait ended).

        Args:
            ticket: The ticket to drop.

        Returns:
            True when it was waiting.
        """
        if ticket not in self._tickets:
            return False
        self._tickets.remove(ticket)
        return True

    def expired(self, now: float, wait_s: float) -> list[Ticket]:
        """Tickets that have waited at least ``wait_s``.

        Args:
            now: The clock reading.
            wait_s: The queue wait (``queue_wait_s``).

        Returns:
            The expired tickets, oldest first; they stay queued until removed.
        """
        return [t for t in self._tickets if now - t.enqueued_at >= wait_s]

    def pop(self, now: float) -> Ticket | None:
        """Hand out the next request when a slot frees.

        Args:
            now: The clock reading.

        Returns:
            The next ticket, or None when the queue is empty.
        """
        for urgent in (True, False):
            mine = [t for t in self._tickets if self._urgent(t, now) == urgent]
            if mine:
                user = min(
                    {t.user for t in mine}, key=lambda u: (self._served[u], self._arrived[u])
                )
                chosen = next(t for t in mine if t.user == user)
                self._tickets.remove(chosen)
                self._tick += 1
                self._served[user] = self._tick
                return chosen
        return None

    def _urgent(self, ticket: Ticket, now: float) -> bool:
        return ticket.klass == INTERACTIVE or now - ticket.enqueued_at >= self._promote_after_s
