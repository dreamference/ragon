"""Provider-scoped SCIM people in the primary accounts database."""

import sqlite3
import uuid
from typing import Final

from dreamference.accounts.accounts_store import AccountsStore

SCHEMA: Final[str] = """
CREATE TABLE IF NOT EXISTS scim_users (
    connection_id TEXT NOT NULL,
    id TEXT NOT NULL PRIMARY KEY,
    external_id TEXT NOT NULL,
    user_name TEXT NOT NULL,
    folded_name TEXT NOT NULL,
    display_name TEXT,
    UNIQUE (connection_id, external_id),
    UNIQUE (connection_id, folded_name)
);
"""
USERNAME_FILTER: Final = "username"
FILTER_COLUMNS: Final = {"id": "id", "externalid": "external_id", USERNAME_FILTER: "folded_name"}


class AccountsScimStore:
    """Stores directory records separately from sign-in accounts."""

    def __init__(self, accounts: AccountsStore) -> None:
        """Initializes the directory tables in the primary store."""
        self.db = accounts.db
        self.db.executescript(SCHEMA)

    def user(self, connection: str, user_id: str) -> sqlite3.Row | None:
        """Looks up the resource by its generated ID within this connection."""
        return self.db.execute(
            "SELECT * FROM scim_users WHERE connection_id = ? AND id = ?", (connection, user_id)
        ).fetchone()

    def create(
        self, connection: str, external_id: str, username: str, display_name: str | None
    ) -> sqlite3.Row:
        """Creates a record in the caller's transaction, subject to database uniqueness."""
        user_id = uuid.uuid4().hex
        return self.db.execute(
            "INSERT INTO scim_users"
            " (connection_id, id, external_id, user_name, folded_name, display_name)"
            " VALUES (?, ?, ?, ?, ?, ?) RETURNING *",
            (connection, user_id, external_id, username, username.casefold(), display_name),
        ).fetchone()

    def rename(self, user: sqlite3.Row, username: str, display_name: str | None) -> sqlite3.Row:
        """Replaces mutable fields in the caller's transaction."""
        return self.db.execute(
            "UPDATE scim_users SET user_name = ?, folded_name = ?, display_name = ?"
            " WHERE connection_id = ? AND id = ? RETURNING *",
            (username, username.casefold(), display_name, user["connection_id"], user["id"]),
        ).fetchone()

    def users(
        self, connection: str, filters: list[tuple[str, str]], start: int, count: int
    ) -> tuple[int, list[sqlite3.Row]]:
        """Returns a count and a stable page in the caller's read snapshot."""
        conditions = ["connection_id = ?"]
        values: list[str | int] = [connection]
        for attribute, value in filters:
            conditions.append(f"{FILTER_COLUMNS[attribute]} = ?")
            values.append(value.casefold() if attribute == USERNAME_FILTER else value)
        where = " AND ".join(conditions)
        total = int(
            self.db.execute(f"SELECT COUNT(*) FROM scim_users WHERE {where}", values).fetchone()[0]
        )
        rows = self.db.execute(
            f"SELECT * FROM scim_users WHERE {where} ORDER BY id LIMIT ? OFFSET ?",
            [*values, count, min(start - 1, total)],
        ).fetchall()
        return total, rows
