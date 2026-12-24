"""The operator's unlocks, kept in the accounts store (enterprise auth spec §6.1).

The limiter lives in the accounts service's memory, so `ragon-admin accounts unlock`, another
process, leaves a count here that the service compares on its next look.
"""

import sqlite3
import time
from typing import Final

from dreamference.accounts.accounts_store import AccountsStore

UNLOCK_SCHEMA: Final[str] = """
CREATE TABLE IF NOT EXISTS unlocks (
    username_lower TEXT PRIMARY KEY, count INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS lock_notes (
    username_lower TEXT PRIMARY KEY, until REAL NOT NULL
);
"""


class AccountsUnlocks:
    """How often each account has been unlocked."""

    def __init__(self, store: AccountsStore) -> None:
        """Binds to the store and makes its table."""
        self.store = store
        store.db.executescript(UNLOCK_SCHEMA)

    def reset_locks(self) -> None:
        """Forgets every noted lock: the limiter's counters reset on a restart, so do the notes (§6.1)."""
        try:
            with self.store.db:
                self.store.db.execute("DELETE FROM lock_notes")
        except sqlite3.Error:
            return

    def note_lock(self, name: str, seconds: int) -> None:
        """Notes that the service locked the account for `seconds` (0: it is no longer locked).

        The limiter's counters are in the service's memory; this note lets Admin show the state.
        Only a real, active, non-service account is noted, so a probe of an invented name writes
        nothing; expired notes are pruned. A store that cannot be written never stops a sign-in.
        """
        try:
            with self.store.db:
                if seconds <= 0:
                    self.store.db.execute(
                        "DELETE FROM lock_notes WHERE username_lower = ?", (name.lower(),)
                    )
                else:
                    now = time.time()
                    self.store.db.execute("DELETE FROM lock_notes WHERE until <= ?", (now,))
                    self.store.db.execute(
                        "INSERT INTO lock_notes (username_lower, until)"
                        " SELECT username_lower, ? FROM users"
                        " WHERE username_lower = ? AND removed IS NULL AND service = 0"
                        " ON CONFLICT (username_lower) DO UPDATE SET until = excluded.until",
                        (now + seconds, name.lower()),
                    )
        except sqlite3.Error:
            return

    def locked_for(self, name: str) -> int:
        """Whole seconds the account stays locked, 0 when it is not."""
        row = self.store.db.execute(
            "SELECT until FROM lock_notes WHERE username_lower = ?", (name.lower(),)
        ).fetchone()
        return 0 if row is None else max(0, int(row["until"] - time.time() + 0.999))

    def clear_shared(self, name: str) -> None:
        """Removes both stored password limits as part of the caller's transaction."""
        self.store.db.execute(
            "DELETE FROM browser_password_attempts WHERE account = ?", (name.lower(),)
        )
        self.store.db.execute(
            "DELETE FROM browser_password_failures WHERE account = ?", (name.lower(),)
        )

    def record(self, name: str, *, shared_throttle: bool = False) -> None:
        """Records that an operator cleared the account's sign-in lock."""
        with self.store.db:
            if shared_throttle:
                self.clear_shared(name)
            self.store.db.execute(
                "DELETE FROM lock_notes WHERE username_lower = ?", (name.lower(),)
            )
            self.store.db.execute(
                "INSERT INTO unlocks (username_lower, count) VALUES (?, 1)"
                " ON CONFLICT (username_lower) DO UPDATE SET count = count + 1",
                (name.lower(),),
            )
        self.store.audit("unlock", name, "cli", "ok")

    def count(self, name: str) -> int:
        """How often the account has been unlocked."""
        row = self.store.db.execute(
            "SELECT count FROM unlocks WHERE username_lower = ?", (name.lower(),)
        ).fetchone()
        return 0 if row is None else int(row["count"])
