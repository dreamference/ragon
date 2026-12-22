"""RS-4: feedback on the primary, kept 30 days, readable by admin accounts only, never forwarded."""

import secrets
import time
from collections.abc import Callable, Mapping
from pathlib import Path
from threading import Event
from typing import Any, Final

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_remote_io import (
    NOT_ADMIN,
    exclusive,
    is_admin,
    read_json_strict,
    write_json,
)

FEEDBACK_FILE: Final[str] = "feedback.json"
FEEDBACK_DAYS: Final[int] = 30
FEEDBACK_LIMIT: Final[int] = 64 * 1024
FEEDBACK_MAX_ENTRIES: Final[int] = 5000
FEEDBACK_SWEEP_INTERVAL_S: Final[int] = 60


class FeedbackStore:
    """RS-4: feedback on the primary, admin-readable, 30 days, never forwarded."""

    def __init__(self, folder: Path, clock: Callable[[], float] = time.time) -> None:
        """Keeps the feedback in `folder`."""
        self.path = Path(folder) / FEEDBACK_FILE
        self.clock = clock

    def _raw(self) -> list[Any]:
        """The stored list; empty only on first use, damage raises so nothing is overwritten."""
        data = read_json_strict(self.path)
        if data is None:
            return []
        if not isinstance(data, list):
            raise AccountsError("The stored state is damaged; nothing was changed.")
        return data

    def _entries(self, data: list[Any]) -> list[dict[str, Any]]:
        horizon = self.clock() - FEEDBACK_DAYS * 86400
        return [e for e in data if isinstance(e, dict) and float(e.get("time", 0)) > horizon]

    def submit(self, user_id: str, username: str, text: str) -> str:
        """Keeps one upload; any signed-in account may send. Returns its id."""
        if not isinstance(text, str) or not text.strip():
            raise AccountsError("Feedback is empty.")
        if len(text.encode("utf-8")) > FEEDBACK_LIMIT:
            raise AccountsError("Feedback is too large.")
        entry_id = secrets.token_hex(8)
        with exclusive(self.path):
            entries = self._entries(self._raw())[-(FEEDBACK_MAX_ENTRIES - 1) :]
            entries.append(
                {
                    "id": entry_id,
                    "time": self.clock(),
                    "user_id": user_id,
                    "username": username,
                    "text": text,
                }
            )
            write_json(self.path, entries)
        return entry_id

    def list(self, actor: Mapping[str, Any] | None) -> list[dict[str, Any]]:
        """The kept entries, newest first; an account that is not an admin gets a refusal."""
        if not is_admin(actor):
            raise AccountsError(NOT_ADMIN)
        return sorted(self._entries(self._raw()), key=lambda e: e["time"], reverse=True)

    def purge(self) -> int:
        """Drops entries older than 30 days from the file; returns how many went."""
        with exclusive(self.path):
            data = self._raw()
            kept = self._entries(data)
            if len(kept) != len(data):
                write_json(self.path, kept)
                return len(data) - len(kept)
            return 0

    def sweep_until_stopped(self, stop: Event, log: Callable[[str], None]) -> None:
        """Purge at startup and once a minute while the service is running.

        Args:
            stop: Set when the service shuts down.
            log: Receives errors without any feedback contents.
        """
        while not stop.is_set():
            try:
                self.purge()
            except (AccountsError, OSError, TypeError, ValueError, OverflowError) as error:
                log(f"feedback retention: {type(error).__name__}")
            stop.wait(FEEDBACK_SWEEP_INTERVAL_S)
