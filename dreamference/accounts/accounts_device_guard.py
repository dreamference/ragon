"""Wrong device codes per source (spec §6.1, "Device user-code entry and approval").

Ten wrong codes in ten minutes block the source for fifteen. A right code does not count, and the
block ends by itself. Kept in memory: a restart forgets it, as it does for every pending code.
"""

import threading
import time
from collections.abc import Callable
from typing import Final

MAX_WRONG: Final[int] = 10
WINDOW_S: Final[int] = 600
BLOCK_S: Final[int] = 900
UNKNOWN_SOURCE: Final[str] = "unknown"


class DeviceCodeGuard:
    """Counts wrong codes by source and says how long a blocked source must wait."""

    def __init__(self, clock: Callable[[], float] = time.time) -> None:
        """Starts with nothing counted; `clock` is injected for tests."""
        self.clock = clock
        self.lock = threading.Lock()
        self.wrong: dict[str, list[float]] = {}
        self.until: dict[str, float] = {}

    def wait(self, source: str) -> int:
        """Seconds `source` must still wait; 0 when it may try."""
        source = source or UNKNOWN_SOURCE
        with self.lock:
            left = self.until.get(source, 0.0) - self.clock()
            if left <= 0:
                self.until.pop(source, None)
                return 0
            return int(left) + 1

    def failed(self, source: str) -> None:
        """Records one wrong code; the tenth inside the window blocks the source."""
        source = source or UNKNOWN_SOURCE
        now = self.clock()
        with self.lock:
            recent = [t for t in self.wrong.get(source, []) if now - t < WINDOW_S]
            recent.append(now)
            self.wrong[source] = recent
            if len(recent) >= MAX_WRONG:
                self.until[source] = now + BLOCK_S
                self.wrong[source] = []
