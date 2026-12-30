"""How long one model server has been idle, before a night run gives its lane a first task (ragon-tracker#4838)."""

from __future__ import annotations

import time
from dataclasses import dataclass
from typing import Final

IDLE_POLL_S: Final[float] = 30.0
METRICS_MISS_GRACE_S: Final[float] = 120.0


@dataclass
class NightShiftIdleWindow:
    """Continuous idle observations for one model lane before its first task."""

    seconds: float
    quiet_since: float | None = None
    last_served: float | None = None
    first_miss: float | None = None
    misses: int = 0

    def observe(self, metrics: dict[str, float] | None) -> str | float | None:
        """Return a refusal or next poll delay, or None once idle."""
        now = time.monotonic()
        if metrics is None:
            # One lost or slow read (a flaky mDNS name) is not a dead server: back off and
            # retry; only a silence of METRICS_MISS_GRACE_S ends the wait. A miss proves
            # nothing about idleness, so the quiet period starts over.
            if self.first_miss is None:
                self.first_miss = now
            if now - self.first_miss >= METRICS_MISS_GRACE_S:
                return "the model server's /metrics does not answer"
            self.quiet_since = None
            self.misses += 1
            return min(IDLE_POLL_S, 2.0**self.misses)
        self.first_miss, self.misses = None, 0
        busy = metrics["running"] > 0 or (
            self.last_served is not None and metrics["served"] != self.last_served
        )
        self.last_served = metrics["served"]
        if busy:
            self.quiet_since = None
        else:
            if self.quiet_since is None:
                self.quiet_since = now
            if now - self.quiet_since >= self.seconds:
                return None
        return min(IDLE_POLL_S, max(1.0, self.seconds))
