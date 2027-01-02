"""The local password policy while enterprise sign-in is on (specs/DREAMFERENCE_ENTERPRISE_AUTH.md §6.3).

Active only when the enterprise mode is Optional or Required. Off keeps today's rules, including
the valid empty password. Only a sign-in sees a password, so below-policy accounts are found when
they sign in; the report counts the rest as unchecked.
"""

from __future__ import annotations

import gzip
import sqlite3
import time
from functools import lru_cache
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final

from dreamference.accounts.accounts_error import AccountsError

if TYPE_CHECKING:
    from dreamference.accounts.accounts_store import AccountsStore

ROLE_ADMIN: Final[str] = "admin"
MIN_LENGTH: Final[int] = 12
COMMON_FILE: Final[Path] = Path(__file__).parent / "data" / "common_passwords.txt.gz"
SCHEMA: Final[str] = (
    "CREATE TABLE IF NOT EXISTS password_checks ("
    " user_id TEXT PRIMARY KEY, below_policy INTEGER NOT NULL, checked REAL NOT NULL)"
)


@lru_cache(maxsize=1)
def common_passwords() -> frozenset[str]:
    """The 100,000 most common passwords, lower case (a bundled file, never fetched)."""
    with gzip.open(COMMON_FILE, "rt", encoding="utf-8") as handle:
        return frozenset(line.rstrip("\n") for line in handle if line.strip())


class AccountsPasswordPolicy:
    """The policy and its record of checked accounts, over one accounts store."""

    def __init__(self, store: AccountsStore) -> None:
        """Binds the policy to the store (the record table is made on first use)."""
        self.store = store

    def active(self) -> bool:
        """Whether enterprise sign-in is Optional or Required."""
        try:
            row = self.store.db.execute(
                "SELECT value FROM enterprise_state WHERE name = 'mode'"
            ).fetchone()
        except sqlite3.OperationalError:
            return False
        return row is not None and str(row[0]) not in ("", "off")

    def problem(self, password: str, username: str) -> str | None:
        """Why the password is below policy, or None (independent of the mode)."""
        if not password:
            return "A password cannot be empty while company sign-in is on."
        if len(password) < MIN_LENGTH:
            return f"A password is at least {MIN_LENGTH} characters while company sign-in is on."
        lowered = password.lower()
        if lowered in (username.lower(), self.store.primary_name.lower()):
            return "A password cannot be the username or this node's name."
        if lowered in common_passwords():
            return "That password is on the list of the most common passwords: choose another."
        return None

    def require(self, password: str, username: str) -> None:
        """Raises AccountsError when the policy is on and the new password is below it."""
        if self.active() and (reason := self.problem(password, username)):
            raise AccountsError(reason)

    def record(self, user_id: str, below_policy: bool) -> None:
        """Keeps what a password last showed (only while the policy is on)."""
        self.store.db.execute(SCHEMA)
        self.store.db.execute(
            "INSERT OR REPLACE INTO password_checks VALUES (?, ?, ?)",
            (user_id, int(below_policy), time.time()),
        )
        self.store.db.commit()

    def after_new_password(self, user_id: str) -> None:
        """A new password passed `require` (or is a random one-time one): it is in policy."""
        if self.active():
            self.record(user_id, False)
        else:
            # A password set while Off is unseen by the policy: drop the earlier verdict.
            self.store.db.execute(SCHEMA)
            self.store.db.execute("DELETE FROM password_checks WHERE user_id = ?", (user_id,))
            self.store.db.commit()

    def admin_must_change(self, username: str, password: str) -> bool:
        """For an admin's typed password: True (and flagged) when it is below policy while on."""
        if not self.active():
            return False
        row = self.store.db.execute(
            "SELECT * FROM users WHERE username_lower = ? AND removed IS NULL", (username.lower(),)
        ).fetchone()
        if row is None or row["role"] != ROLE_ADMIN:
            return False
        return self.signed_in(row, password)

    def require_admin_ready(self, row: sqlite3.Row) -> None:
        """Raises AccountsError when promoting this account to admin would break §6.3."""
        if not self.active():
            return
        flagged = self.store.db.execute(
            "SELECT 1 FROM password_checks WHERE user_id = ? AND below_policy = 1",
            (row["user_id"],),
        ).fetchone()
        if self.store.has_empty_password(row) or flagged or row["must_change"]:
            raise AccountsError(
                f"{row['username']} needs a password that meets the policy before becoming an admin."
            )

    def signed_in(self, row: sqlite3.Row, password: str) -> bool:
        """After a correct password while the policy is on: flags it; True when below policy.

        A local admin below policy gets the must-change flag, so the next sign-in cannot reach
        Admin before choosing a new password.
        """
        below = self.problem(password, row["username"]) is not None
        self.record(row["user_id"], below)
        if below and row["role"] == ROLE_ADMIN:
            self.store.db.execute(
                "UPDATE people SET must_change = 1 WHERE user_id = ?", (row["user_id"],)
            )
            self.store.db.commit()
        return below

    def report(self) -> dict[str, Any]:
        """Counts and names of accounts with an empty or below-policy password; no passwords."""
        self.store.db.execute(SCHEMA)
        flagged = {
            row[0]
            for row in self.store.db.execute(
                "SELECT user_id FROM password_checks WHERE below_policy = 1"
            )
        }
        checked = {row[0] for row in self.store.db.execute("SELECT user_id FROM password_checks")}
        empty: list[str] = []
        below: list[str] = []
        admins: list[str] = []
        unchecked = 0
        for row in self.store.db.execute(
            "SELECT * FROM users WHERE removed IS NULL AND service = 0 AND password_hash <> '!'"
            " ORDER BY username_lower"
        ).fetchall():
            if self.store.has_empty_password(row):
                empty.append(row["username"])
            elif row["user_id"] in flagged:
                below.append(row["username"])
                if row["role"] == ROLE_ADMIN:
                    admins.append(row["username"])
            elif row["user_id"] not in checked:
                unchecked += 1
        return {
            "active": self.active(),
            "empty": {"count": len(empty), "usernames": empty},
            "below_policy": {"count": len(below), "usernames": below},
            "below_policy_admins": {"count": len(admins), "usernames": admins},
            "unchecked": unchecked,
        }
