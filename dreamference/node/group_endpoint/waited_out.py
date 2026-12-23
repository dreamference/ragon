"""The requests whose longest wait has just ended, so that a client's retry does not wait again.

Clients repeat a request that got a 5xx: Ragon's terminal does it about 30 times before it shows
the error. If each repetition waited its whole time, the user would see the error after an hour.
"""

import hashlib
import time
from collections.abc import Callable
from typing import Final

from dreamference.node.group_endpoint.door_request import DoorRequest

# Between two repetitions a client lets some seconds pass at most.
KEPT_S: Final[float] = 30.0


class WaitedOut:
    """Knows for a short time which requests have waited, and how long."""

    def __init__(self, clock: Callable[[], float] = time.monotonic) -> None:
        """Start empty.

        Args:
            clock: Seconds source that never goes back.
        """
        self._clock = clock
        # The oldest first: an entry that is written again goes to the end.
        self._ended: dict[bytes, tuple[float, float]] = {}

    def add(self, request: DoorRequest, waited_s: float) -> None:
        """The wait of this request has ended."""
        self._forget()
        key = self._key(request)
        self._ended.pop(key, None)
        self._ended[key] = (self._clock() + KEPT_S, waited_s)

    def waited(self, request: DoorRequest) -> float | None:
        """Return how long the same request of the same user has waited, None if it has not."""
        self._forget()
        if not self._ended:
            return None
        return self._ended.get(self._key(request), (0.0, None))[1]

    def _forget(self) -> None:
        now = self._clock()
        for key in [key for key, (until, _) in self._ended.items() if until <= now]:
            del self._ended[key]

    @staticmethod
    def _key(request: DoorRequest) -> bytes:
        """The user and what a node would get: the client's notes for each attempt are not in it."""
        known = hashlib.sha256(f"{request.user}\x00{request.forward.path}\x00".encode())
        known.update(request.forward.body)
        return known.digest()
