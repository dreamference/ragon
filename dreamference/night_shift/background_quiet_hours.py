"""Background quiet hours: a daily span in which indexing, Night Shift and benchmarks do not start.

Admin UI spec RQ-62.2. They are not the phone quiet hours of RQ-20.2. The span is the `[background]`
table's `quiet_hours = "HH:MM-HH:MM"`; it may wrap midnight, and absent means no quiet hours.
"""

from datetime import datetime, time
from pathlib import Path
from typing import Final

from dreamference.night_shift.night_shift_settings import NightShiftSettings

KINDS: Final[tuple[str, ...]] = ("index", "night", "benchmark")


class BackgroundQuietHours:
    """Reads the span and answers whether a background start is allowed now."""

    @classmethod
    def parse(cls, text: object) -> tuple[time, time] | None:
        """Parses `HH:MM-HH:MM`.

        Args:
            text: The configured value.

        Returns:
            tuple[time, time] | None: From and to, or None when empty, equal ends or malformed.
        """
        if not isinstance(text, str):
            return None
        left, _, right = text.strip().partition("-")
        try:
            start = time.fromisoformat(left.strip())
            end = time.fromisoformat(right.strip())
        except ValueError:
            return None
        return None if start == end else (start, end)

    @classmethod
    def read(cls, path: Path | None = None) -> tuple[time, time] | None:
        """Reads the span from the config file.

        Args:
            path: The config file; None resolves it as every other setting.

        Returns:
            tuple[time, time] | None: The span, or None when none is set.
        """
        return cls.parse(NightShiftSettings.read_table(path, "background").get("quiet_hours"))

    @classmethod
    def contains(cls, span: tuple[time, time] | None, now: datetime) -> bool:
        """Whether `now` is inside the span (start inclusive, end exclusive; wraps midnight).

        Args:
            span: From and to, or None.
            now: The moment to test.

        Returns:
            bool: True inside the quiet hours.
        """
        if span is None:
            return False
        start, end = span
        moment = now.time().replace(second=0, microsecond=0, tzinfo=None)
        if start < end:
            return start <= moment < end
        return moment >= start or moment < end

    @classmethod
    def refusal(
        cls, kind: str, now: datetime | None = None, path: Path | None = None
    ) -> str | None:
        """The reason a background start of `kind` is refused now, or None when it may start.

        Args:
            kind: One of `KINDS`: `index`, `night` or `benchmark`.
            now: The moment; defaults to the local time.
            path: The config file.

        Returns:
            str | None: The reason, or None.
        """
        span = cls.read(path)
        if cls.contains(span, now or datetime.now().astimezone()):
            assert span is not None
            return (
                f"background quiet hours {span[0]:%H:%M}-{span[1]:%H:%M}: "
                f"no {kind} start inside them"
            )
        return None
