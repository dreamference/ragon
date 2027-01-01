"""The reboots Ragon asked for, recorded on the node (specs/DREAMFERENCE_FLEET_MONITORING.md §5.7).

Before Ragon reboots a node (the OS update step of `ragon-admin node provision`, a `node reboot`,
`node shutdown` or an update restart) it leaves one record in
`~/.local/share/dreamference/node/reboots.json`: `{"expected": [{"at": <unix seconds>, "reason":
...}]}`. `ragon-node-monitor`'s power probe (`ragon-rs/node-monitor/src/power.rs`) reads it: a boot
id that changed with a record up to fifteen minutes before the boot is a restart Ragon asked for; any other
change is "unexpected" (amber). One small writer (`record`, and `remote_line` for a node reached
over ssh), `discard` for a restart that was refused, and one reader (`expected`). Every writer holds
the lock on `reboots.lock` beside it from its read to its write.
"""

import contextlib
import json
import os
import tempfile
import time
from pathlib import Path
from typing import Final

from dreamference.config.file_lock import FileLock

REASONS: Final[tuple[str, ...]] = ("reboot", "shutdown", "update")
KEEP_SECONDS: Final[int] = 7 * 24 * 3600
KEEP_RECORDS: Final[int] = 20
# In the file: a request that is refused takes its record back, so what it pushed out must still be there.
KEEP_IN_FILE: Final[int] = 2 * KEEP_RECORDS
RELATIVE_PATH: Final[str] = ".local/share/dreamference/node/reboots.json"
LOCK_NAME: Final[str] = "reboots.lock"


class NodeRebootRecord:
    """Writes and reads the node's record of reboots it was asked for."""

    @classmethod
    def path(cls, home: Path | None = None) -> Path:
        """The record file under `home` (the user's home by default)."""
        return (home or Path.home()) / RELATIVE_PATH

    @classmethod
    def expected(cls, home: Path | None = None, now: float | None = None) -> list[dict]:
        """The recorded reboots, oldest first; a missing or unreadable file has none.

        Args:
            home: The home directory to look under.
            now: The clock; records older than a week are dropped.

        Returns:
            list[dict]: Entries with an integer `at` and a `reason`, the last `KEEP_RECORDS`.
        """
        return cls._entries(home, now)[-KEEP_RECORDS:]

    @classmethod
    def _entries(cls, home: Path | None, now: float | None = None) -> list[dict]:
        cutoff = (time.time() if now is None else now) - KEEP_SECONDS
        try:
            data = json.loads(cls.path(home).read_text(encoding="utf-8"))
            entries = data["expected"]
        except (OSError, ValueError, KeyError, TypeError):
            return []
        if not isinstance(entries, list):
            return []
        return [
            e
            for e in entries
            if isinstance(e, dict) and isinstance(e.get("at"), int) and e["at"] >= cutoff
        ]

    @classmethod
    def record(cls, reason: str, home: Path | None = None, now: float | None = None) -> Path:
        """Records that Ragon is about to restart this node.

        Args:
            reason: One of `REASONS`.
            home: The home directory to write under.
            now: The clock.

        Returns:
            Path: The record file.

        Raises:
            ValueError: If the reason is not one of `REASONS`.
        """
        if reason not in REASONS:
            raise ValueError(f"unknown reboot reason {reason!r}")
        at = int(time.time() if now is None else now)
        with cls._locked(home):
            return cls._write([*cls._entries(home, at), {"at": at, "reason": reason}], home)

    @classmethod
    def discard(cls, reason: str, at: int, home: Path | None = None) -> None:
        """Takes back one record of a restart that was refused, so it explains no later one.

        Args:
            reason: The reason it was recorded with.
            at: The time it was recorded with.
            home: The home directory to write under.
        """
        with cls._locked(home):
            entries = cls._entries(home)
            for index, entry in enumerate(entries):
                if entry["at"] == at and entry.get("reason") == reason:
                    cls._write(entries[:index] + entries[index + 1 :], home)
                    return

    @classmethod
    def _locked(cls, home: Path | None) -> contextlib.AbstractContextManager[None]:
        folder = cls.path(home).parent
        folder.mkdir(parents=True, exist_ok=True)
        return FileLock.holding(folder / LOCK_NAME)

    @classmethod
    def _write(cls, entries: list[dict], home: Path | None) -> Path:
        target = cls.path(home)
        handle, temporary = tempfile.mkstemp(dir=target.parent, prefix=".reboots-")
        with os.fdopen(handle, "w", encoding="utf-8") as out:
            json.dump({"expected": entries[-KEEP_IN_FILE:]}, out)
        Path(temporary).replace(target)
        return target

    @classmethod
    def remote_line(cls, reason: str) -> str:
        """The shell line that records a reboot on a node reached over ssh (it keeps the last record only).

        Args:
            reason: One of `REASONS`.

        Returns:
            str: A POSIX shell line for `FleetSession.run`.

        Raises:
            ValueError: If the reason is not one of `REASONS`.
        """
        if reason not in REASONS:
            raise ValueError(f"unknown reboot reason {reason!r}")
        folder = RELATIVE_PATH.rsplit("/", 1)[0]
        document = f'{{"expected": [{{"at": %s, "reason": "{reason}"}}]}}'
        # Without `flock` the record is still written: a restart nobody recorded raises an alert.
        return (
            f'mkdir -p "$HOME"/{folder} && {{ flock -w 10 9; printf \'{document}\\n\' "$(date +%s)" '
            f'> "$HOME"/{RELATIVE_PATH}; }} 9>> "$HOME"/{folder}/{LOCK_NAME}'
        )
