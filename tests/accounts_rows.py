"""Accounts written straight into an accounts database, for tests that need only the rows."""

import sqlite3
from contextlib import closing
from pathlib import Path

from dreamference.accounts.accounts_cutover import AccountsCutover
from dreamference.accounts.accounts_store import AccountsStore


def open_store(path: Path) -> sqlite3.Connection:
    """A connection that this release lets change accounts."""
    db = sqlite3.connect(path, check_same_thread=False)
    AccountsCutover.admit(db)
    return db


def add_row(
    db: sqlite3.Connection, name: str, password_hash: str = "x", role: str = "user"
) -> None:
    """One account, with an ID made from its name."""
    db.execute(
        "INSERT INTO people (user_id, username, username_lower, password_hash, role, created)"
        " VALUES (?, ?, ?, ?, ?, 1)",
        (name.encode().hex().ljust(32, "0")[:32], name, name.lower(), password_hash, role),
    )
    db.commit()


def make_store(path: Path, name: str, password_hash: str = "x", role: str = "user") -> None:
    """An accounts database of this release with one account."""
    AccountsStore(path, audit_sink=lambda _line: True).db.close()
    with closing(open_store(path)) as db:
        add_row(db, name, password_hash, role)
