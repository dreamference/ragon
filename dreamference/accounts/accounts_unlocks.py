"""The operator's unlocks, kept in the accounts store (enterprise auth spec §6.1).

The limiter lives in the accounts service's memory, so `ragon-admin accounts unlock`, another
process, leaves a count here that the service compares on its next look.
"""

from typing import Final

from dreamference.accounts.accounts_store import AccountsStore

UNLOCK_SCHEMA: Final[str] = """
CREATE TABLE IF NOT EXISTS unlocks (
    username_lower TEXT PRIMARY KEY, count INTEGER NOT NULL
);
"""


class AccountsUnlocks:
    """How often each account has been unlocked."""

    def __init__(self, store: AccountsStore) -> None:
        """Binds to the store and makes its table."""
        self.store = store
        store.db.executescript(UNLOCK_SCHEMA)

    def record(self, name: str) -> None:
        """Records that an operator cleared the account's sign-in lock."""
        with self.store.db:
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
