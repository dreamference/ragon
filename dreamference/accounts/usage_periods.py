"""Calendar periods for completed requests in the primary's configured zone."""

import time
from datetime import UTC, date, datetime, timedelta
from zoneinfo import ZoneInfo


class UsagePeriods:
    """Tracks deferred zone changes and bounds a backwards-clock hold with monotonic time."""

    def __init__(self, zone: str) -> None:
        """Start the clock in the currently active cluster zone."""
        self.zone = ZoneInfo(zone).key
        self._pending: tuple[str, datetime] | None = None
        self._day: date | None = None
        self._rollback_since: float | None = None

    def at(
        self, instant: datetime, *, zone: str | None = None, elapsed: float | None = None
    ) -> tuple[str, str]:
        """Return the day and month keys. Supply a changed setting when it is observed."""
        if instant.utcoffset() is None:
            raise ValueError("Completion time must include its UTC offset.")
        utc = instant.astimezone(UTC)
        if self._pending and utc >= self._pending[1]:
            self.zone = self._pending[0]
            self._pending = None
            self._day = None
            self._rollback_since = None
        local = utc.astimezone(ZoneInfo(self.zone))
        if zone == self.zone:
            self._pending = None
        elif zone is not None and (self._pending is None or self._pending[0] != zone):
            tomorrow = local.date() + timedelta(days=1)
            midnight = datetime.combine(tomorrow, datetime.min.time(), local.tzinfo)
            self._pending = (ZoneInfo(zone).key, midnight.astimezone(UTC))
        day = local.date()
        tick = time.monotonic() if elapsed is None else elapsed
        if self._day is not None and day < self._day:
            if self._rollback_since is None:
                self._rollback_since = tick
            if tick - self._rollback_since < timedelta(days=1).total_seconds():
                day = self._day
            else:
                self._rollback_since = None
        else:
            self._rollback_since = None
        self._day = day
        key = day.isoformat()
        return key, key[:7]
