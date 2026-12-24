"""Rate limits and the request queue of the site assistant; everything is in memory and bounded."""

from __future__ import annotations

import hashlib
import secrets
import threading
import time
from collections import OrderedDict, deque
from collections.abc import Callable
from typing import Final

DAY: Final[float] = 86400.0
MINUTE: Final[float] = 60.0
VISITORS_MAX: Final[int] = 10000


class RateLimiter:
    """Sliding windows per visitor and for everybody; an address is kept only as a salted hash."""

    def __init__(
        self,
        visitor_minute: int,
        visitor_day: int,
        global_minute: int,
        global_day: int,
        clock: Callable[[], float] = time.monotonic,
    ) -> None:
        self._limits = (visitor_minute, visitor_day, global_minute, global_day)
        self._clock = clock
        self._salt = secrets.token_bytes(16)
        self._visitors: OrderedDict[bytes, deque[float]] = OrderedDict()
        self._all: deque[float] = deque()
        self._lock = threading.Lock()

    def admit(self, address: str) -> bool:
        """Count one request from ``address`` and return True, or return False over any limit."""
        visitor_minute, visitor_day, global_minute, global_day = self._limits
        key = hashlib.sha256(self._salt + address.encode()).digest()
        with self._lock:
            now = self._clock()
            seen = self._visitors.pop(key, None) or deque()
            self._visitors[key] = seen
            if len(self._visitors) > VISITORS_MAX:
                self._visitors.popitem(last=False)
            for times in (seen, self._all):
                while times and now - times[0] >= DAY:
                    times.popleft()
            recent = sum(1 for at in seen if now - at < MINUTE)
            everybody = sum(1 for at in self._all if now - at < MINUTE)
            if (
                recent >= visitor_minute
                or len(seen) >= visitor_day
                or everybody >= global_minute
                or len(self._all) >= global_day
            ):
                return False
            seen.append(now)
            self._all.append(now)
            return True


class Gate:
    """One answer at a time and at most ``waiting`` requests behind it."""

    def __init__(self, waiting: int = 2, patience: float = 30.0) -> None:
        self._running = threading.Semaphore(1)
        self._places = threading.Semaphore(1 + waiting)
        self._patience = patience

    def join(self) -> bool:
        """Take a place in the queue; False when it is full."""
        return self._places.acquire(blocking=False)

    def turn(self) -> bool:
        """Wait for the turn; False when it did not come in time."""
        return self._running.acquire(timeout=self._patience)

    def busy(self) -> bool:
        """Return True while an answer is being written."""
        if self._running.acquire(blocking=False):
            self._running.release()
            return False
        return True

    def leave(self, had_turn: bool) -> None:
        """Give the place, and the turn if it was taken, back."""
        if had_turn:
            self._running.release()
        self._places.release()
