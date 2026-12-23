"""Background quiet hours: a daily span in which indexing, Night Shift and benchmarks do not start.

Admin UI spec RQ-62.2. They are not the phone quiet hours of RQ-20.2. The span is the `[background]`
table's `quiet_hours = "HH:MM-HH:MM"`; it may wrap midnight, and absent means no quiet hours.
"""

import re
from datetime import UTC, datetime, time
from pathlib import Path
from typing import Final

from dreamference.config.config_file_storage_manager import ConfigFileStorageManager
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.config.file_lock import FileLock

_SPAN: Final[re.Pattern[str]] = re.compile(
    r"((?:[01][0-9]|2[0-3]):[0-5][0-9])-((?:[01][0-9]|2[0-3]):[0-5][0-9])"
)

_SETTING: Final[str] = "quiet_hours"

KINDS: Final[tuple[str, ...]] = ("index", "night", "benchmark")
INDEX_KIND: Final[str] = KINDS[0]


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
        match = _SPAN.fullmatch(text) if isinstance(text, str) else None
        if match is None or match[1] == match[2]:
            return None
        return time.fromisoformat(match[1]), time.fromisoformat(match[2])

    @classmethod
    def read(cls, path: Path | None = None) -> tuple[time, time] | None:
        """Reads the node's span, raising on unreadable or invalid configuration.

        Args:
            path: An explicit file for callers testing the policy.

        Returns:
            The UTC span, or None when disabled.
        """
        try:
            document = ConfigFileStorageManager.parse_config_file(
                path if path is not None else ConfigPathResolver.user_path()
            )
        except FileNotFoundError:
            return None
        table = document.get("background", {})
        if not isinstance(table, dict):
            raise ValueError("invalid background settings")
        if _SETTING not in table:
            return None
        text = table[_SETTING]
        if not isinstance(text, str) or not _SPAN.fullmatch(text):
            raise ValueError("invalid background quiet hours")
        return cls.parse(text)

    @classmethod
    def set(cls, start: str, end: str) -> tuple[time, time] | None:
        """Writes the node's UTC span and returns the previous span for undo.

        Args:
            start: Starting HH:MM in UTC.
            end: Ending HH:MM in UTC. Equal endpoints clear the setting.

        Returns:
            The previous active span, or None.
        """
        value = f"{start}-{end}"
        if not _SPAN.fullmatch(value):
            raise ValueError("invalid background quiet hours")
        path = ConfigPathResolver.user_path()
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.with_name("background.lock").open("a+b") as lock:
            FileLock.lock(lock)
            try:
                document = ConfigFileStorageManager.parse_config_file(path)
            except FileNotFoundError:
                document = {}
            table = document.setdefault("background", {})
            if not isinstance(table, dict):
                raise ValueError("invalid background settings")
            previous = cls.parse(table.get(_SETTING))
            if start == end:
                table.pop(_SETTING, None)
            else:
                table[_SETTING] = value
            ConfigFileStorageManager.save_config_dict(path, {"background": table})
            return previous

    @classmethod
    def contains(cls, span: tuple[time, time] | None, now: datetime) -> bool:
        """Whether `now` is inside the span (start inclusive, end exclusive; wraps midnight).

        Args:
            span: From and to, or None.
            now: The moment to test. A naive datetime is interpreted as UTC.

        Returns:
            bool: True inside the quiet hours.
        """
        if span is None:
            return False
        start, end = span
        moment = (now.astimezone(UTC) if now.tzinfo is not None else now).time()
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
            now: The moment; defaults to the current UTC time.
            path: The config file.

        Returns:
            str | None: The reason, or None.
        """
        cfg_file = path if path is not None else ConfigPathResolver.user_path()
        if kind == INDEX_KIND and (cfg_file.parent / "index-paused").exists():
            return "Indexing is paused on this node."
        try:
            span = cls.read(path)
        except (OSError, ValueError):
            return f"background quiet hours could not be read: no {kind} start"
        if span is not None and cls.contains(span, now or datetime.now(UTC)):
            return (
                f"background quiet hours {span[0]:%H:%M}-{span[1]:%H:%M}: "
                f"UTC, no {kind} start inside them"
            )
        return None
