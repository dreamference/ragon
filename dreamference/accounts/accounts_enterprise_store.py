"""Enterprise sign-in's protected state, in the primary's account store (spec §2).

Two configuration revisions at most: the **staged** one an operator edits and the **active** one
people sign in with. Only a passing test turns the staged one into the active one, in one
transaction, so a failed edit or test leaves the active revision as it was. Sign-in
transactions, the one-time test tickets and the finished sign-ins waiting for their browser live here too, so they are
consumed once across processes and restarts. None of these tables is part of `user export`.
"""

import hashlib
import json
import secrets
import sqlite3
import time
from collections.abc import Callable
from typing import Any, Final

from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_secret_box import (
    SECRET_KEY_FILE,
    EnterpriseSecretBox,
)
from dreamference.accounts.accounts_store import AccountsStore

TRANSACTION_LIFETIME_S: Final[int] = 300
HANDOFF_LIFETIME_S: Final[int] = 60
MAX_PENDING: Final[int] = 1000
SLOT_STAGED: Final[str] = "staged"
SLOT_ACTIVE: Final[str] = "active"
MODE_OFF: Final[str] = "off"
MODE_OPTIONAL: Final[str] = "optional"
MODE_REQUIRED: Final[str] = "required"
MODES: Final[tuple[str, ...]] = (MODE_OFF, MODE_OPTIONAL, MODE_REQUIRED)
CLIENT_SECRET: Final[str] = "client-secret"

SCHEMA: Final[str] = """
CREATE TABLE IF NOT EXISTS enterprise_config (
    slot TEXT PRIMARY KEY, revision INTEGER NOT NULL, settings TEXT NOT NULL, secret TEXT
);
CREATE TABLE IF NOT EXISTS enterprise_state (name TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS enterprise_transactions (
    state_hash TEXT PRIMARY KEY, handle_hash TEXT NOT NULL, purpose TEXT NOT NULL,
    revision INTEGER NOT NULL, nonce TEXT NOT NULL, verifier TEXT NOT NULL,
    return_to TEXT NOT NULL, ticket_hash TEXT, expires REAL NOT NULL,
    consumed INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS enterprise_tickets (
    ticket_hash TEXT PRIMARY KEY, revision INTEGER NOT NULL, expires REAL NOT NULL,
    used INTEGER NOT NULL DEFAULT 0, outcome TEXT
);
CREATE TABLE IF NOT EXISTS enterprise_handoffs (
    handle_hash TEXT PRIMARY KEY, user_id TEXT NOT NULL, expires REAL NOT NULL
);
"""


class AccountsEnterpriseStore:
    """The enterprise tables of one primary's account store."""

    def __init__(self, store: AccountsStore, clock: Callable[[], float] | None = None) -> None:
        """Creates the tables beside the accounts (idempotent)."""
        self.accounts = store
        self.db = store.db
        self.clock = clock or time.time
        self.box = EnterpriseSecretBox(store.path.parent / SECRET_KEY_FILE)
        self.db.executescript(SCHEMA)
        self.db.commit()

    @staticmethod
    def has_setup(db: sqlite3.Connection) -> bool:
        """Whether a database has an enterprise configuration with a stored credential."""
        table = db.execute(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'enterprise_config'"
        ).fetchone()
        return (
            table is not None
            and db.execute(
                "SELECT 1 FROM enterprise_config WHERE secret IS NOT NULL LIMIT 1"
            ).fetchone()
            is not None
        )

    @classmethod
    def digest(cls, value: str) -> str:
        """What is kept of a state, browser handle or ticket."""
        return hashlib.sha256(value.encode()).hexdigest()

    def state(self, name: str, default: str = "") -> str:
        """One named value."""
        row = self.db.execute(
            "SELECT value FROM enterprise_state WHERE name = ?", (name,)
        ).fetchone()
        return str(row[0]) if row else default

    def set_state(self, name: str, value: str) -> None:
        """Writes one named value."""
        with self.db:
            self.db.execute("INSERT OR REPLACE INTO enterprise_state VALUES (?, ?)", (name, value))

    def mode(self) -> str:
        """Off (the default), Optional or Required (spec §5).

        A value this release does not know (written by a later one) reads as Required: the
        strictest mode, so an unknown policy never opens password sign-in.
        """
        mode = self.state("mode", MODE_OFF)
        return mode if mode in MODES else MODE_REQUIRED

    # ----- configuration revisions -------------------------------------------------------

    def config(self, slot: str) -> dict[str, Any] | None:
        """One revision: its settings, `revision` and `sealed_secret`."""
        row = self.db.execute(
            "SELECT revision, settings, secret FROM enterprise_config WHERE slot = ?", (slot,)
        ).fetchone()
        if row is None:
            return None
        return {**json.loads(row[1]), "revision": int(row[0]), "sealed_secret": row[2]}

    def staged_or_active(self) -> dict[str, Any] | None:
        """The revision an edit or a test works on."""
        return self.config(SLOT_STAGED) or self.config(SLOT_ACTIVE)

    def edit(self, secret: str | None = None, **changes: object) -> dict[str, Any]:
        """Writes a new staged revision from the latest one and the changes.

        A changed issuer or CA drops the discovered endpoints and their approval: nothing that
        was approved for one provider is contacted for another.

        Args:
            secret: A new client secret; None keeps the current one.
            **changes: Settings fields to replace.

        Returns:
            dict[str, Any]: The staged revision.
        """
        # Serialize both the settings read and revision allocation across CLI processes.
        with self.db:
            self.db.execute("BEGIN IMMEDIATE")
            current = self.staged_or_active() or {}
            sealed = current.pop("sealed_secret", None)
            current.pop("revision", None)
            settings = {
                "issuer": "",
                "client_id": "",
                "label": "",
                "web_origin": "",
                "ca": "",
                "endpoints": None,
                "approved": False,
                **current,
            }
            if any(
                name in changes and changes[name] != settings[name] for name in ("issuer", "ca")
            ):
                settings.update(endpoints=None, approved=False)
            settings.update(changes)
            if secret is not None:
                sealed = self.box.seal(secret, CLIENT_SECRET)
            revision = int(self.state("revision", "0")) + 1
            self.db.execute(
                "INSERT OR REPLACE INTO enterprise_state VALUES ('revision', ?)", (str(revision),)
            )
            self.db.execute(
                "INSERT OR REPLACE INTO enterprise_config VALUES (?, ?, ?, ?)",
                (SLOT_STAGED, revision, json.dumps(settings), sealed),
            )
        return {**settings, "revision": revision, "sealed_secret": sealed}

    def activate(self, tested: dict[str, Any]) -> bool:
        """Promotes the tested settings if they are still current, or accepts an active retest."""
        with self.db:
            self.db.execute("BEGIN IMMEDIATE")
            staged = self.config(SLOT_STAGED)
            if staged is None:
                return self.config(SLOT_ACTIVE) == tested
            if staged != tested:
                return False
            self.db.execute(
                "INSERT OR REPLACE INTO enterprise_config"
                " SELECT ?, revision, settings, secret FROM enterprise_config WHERE slot = ?",
                (SLOT_ACTIVE, SLOT_STAGED),
            )
            self.db.execute("DELETE FROM enterprise_config WHERE slot = ?", (SLOT_STAGED,))
        return True

    def client_secret(self, config: dict[str, Any]) -> str:
        """The revision's client secret, for a call to the provider only."""
        sealed = config.get("sealed_secret")
        if not sealed:
            raise EnterpriseError("no-secret", "No client secret is configured.")
        return self.box.open(sealed, CLIENT_SECRET)

    # ----- transactions ------------------------------------------------------------------

    def expire(self) -> None:
        """Drops what has run out."""
        now = self.clock()
        with self.db:
            for table in ("transactions", "tickets", "handoffs"):
                self.db.execute(f"DELETE FROM enterprise_{table} WHERE expires <= ?", (now,))

    def begin(
        self,
        purpose: str,
        revision: int,
        return_to: str,
        ticket_hash: str | None,
    ) -> dict[str, str]:
        """A new five-minute transaction with fresh state, nonce, verifier and browser handle."""
        self.expire()
        pending = self.db.execute("SELECT COUNT(*) FROM enterprise_transactions").fetchone()[0]
        if pending >= MAX_PENDING:
            raise EnterpriseError("busy", "Too many sign-ins are waiting; try again shortly.")
        made = {
            "state": secrets.token_urlsafe(32),
            "handle": secrets.token_urlsafe(32),
            "nonce": secrets.token_urlsafe(32),
            "verifier": secrets.token_urlsafe(48),
        }
        with self.db:
            self.db.execute(
                "INSERT INTO enterprise_transactions VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 0)",
                (
                    self.digest(made["state"]),
                    self.digest(made["handle"]),
                    purpose,
                    revision,
                    made["nonce"],
                    made["verifier"],
                    return_to,
                    ticket_hash,
                    self.clock() + TRANSACTION_LIFETIME_S,
                ),
            )
        return made

    def consume(self, state: str) -> dict[str, Any] | None:
        """The live transaction of a state, once: it is spent whatever happens next."""
        key = self.digest(state)
        with self.db:
            spent = self.db.execute(
                "UPDATE enterprise_transactions SET consumed = 1"
                " WHERE state_hash = ? AND consumed = 0 AND expires > ?",
                (key, self.clock()),
            ).rowcount
            if spent != 1:
                return None
            row = self.db.execute(
                "SELECT * FROM enterprise_transactions WHERE state_hash = ?", (key,)
            ).fetchone()
        return dict(row)

    # ----- the test ticket ---------------------------------------------------------------

    def make_ticket(self, revision: int) -> str:
        """A one-time right to start a test of one staged revision, for five minutes."""
        self.expire()
        ticket = secrets.token_urlsafe(32)
        with self.db:
            self.db.execute(
                "INSERT INTO enterprise_tickets (ticket_hash, revision, expires) VALUES (?, ?, ?)",
                (self.digest(ticket), revision, self.clock() + TRANSACTION_LIFETIME_S),
            )
        return ticket

    def use_ticket(self, ticket: str) -> int | None:
        """Spends a ticket: the revision it tests, or None."""
        key = self.digest(ticket)
        with self.db:
            spent = self.db.execute(
                "UPDATE enterprise_tickets SET used = 1, expires = ?"
                " WHERE ticket_hash = ? AND used = 0 AND expires > ?",
                (self.clock() + 2 * TRANSACTION_LIFETIME_S, key, self.clock()),
            ).rowcount
            if spent != 1:
                return None
            row = self.db.execute(
                "SELECT revision FROM enterprise_tickets WHERE ticket_hash = ?", (key,)
            ).fetchone()
        return int(row[0])

    def record_test(self, ticket_hash: str, outcome: dict[str, Any]) -> None:
        """Keeps a test's outcome for the command waiting on it, and as the last test."""
        text = json.dumps({**outcome, "at": self.clock()})
        with self.db:
            self.db.execute(
                "UPDATE enterprise_tickets SET outcome = ? WHERE ticket_hash = ?",
                (text, ticket_hash),
            )
            self.db.execute(
                "INSERT OR REPLACE INTO enterprise_state VALUES ('last_test', ?)", (text,)
            )

    def ticket_outcome(self, ticket: str) -> dict[str, Any] | None:
        """The outcome of the test a ticket started, once there is one."""
        row = self.db.execute(
            "SELECT outcome FROM enterprise_tickets WHERE ticket_hash = ?", (self.digest(ticket),)
        ).fetchone()
        return json.loads(row[0]) if row and row[0] else None

    # ----- the sign-in handoff -----------------------------------------------------------

    def keep_handoff(self, handle: str, user_id: str) -> None:
        """Notes who signed in, for the browser that did; no session exists until it asks."""
        self.expire()
        with self.db:
            self.db.execute(
                "INSERT OR REPLACE INTO enterprise_handoffs VALUES (?, ?, ?)",
                (self.digest(handle), user_id, self.clock() + HANDOFF_LIFETIME_S),
            )

    def take_handoff(self, handle: str) -> str | None:
        """The user id waiting for a browser handle, once."""
        key = self.digest(handle)
        with self.db:
            row = self.db.execute(
                "SELECT user_id FROM enterprise_handoffs WHERE handle_hash = ? AND expires > ?",
                (key, self.clock()),
            ).fetchone()
            gone = self.db.execute(
                "DELETE FROM enterprise_handoffs WHERE handle_hash = ?", (key,)
            ).rowcount
        if row is None or gone != 1:
            return None
        return str(row[0])
