"""Refresh-token rotation on use (enterprise sign-in spec 6.2).

The session keeps its id (the `tokens` row id) for its whole life; only the hash in that row
moves. Every token of a session is in exactly one state:

- *first* (legacy current): every session starts *legacy*. Its token stays reusable, because a
  client older than 0.9.11 never stores the successor. Each refresh with it answers the
  session's one *offer*: the same offer while the refresh is within `GRACE_S` of the time the
  offer was issued, a new one after that. The offer it replaces becomes *superseded*.
- *offer*: one per legacy session. Redeeming it proves the client stores successors: the session
  turns *strict*, the first token is *used* at the time it was last answered (the offer's issue
  time) and the offer is *used* now.
- *current* (strict): a refresh marks it *used* now and answers a new current token.
- *used* at `u`: within `GRACE_S` of `u` it answers the same successor, as long as that successor
  is still the current token (two concurrent refreshes of one client). Otherwise, and always after
  the grace, it is a reuse: the session is revoked and `refresh-reuse` audited.
- *superseded*: an offer replaced before anybody redeemed it. Its holder and the holder of the
  first token are two parties, so presenting it is a reuse at once.

A token of a revoked session never yields a token set, so its used tokens are forgotten with it;
those of a live session stay, however old, because presenting one is a reuse. Logout with any
token of a session ends it. Successors are random. To answer the same one again within the grace, also after a
restart, the session keeps one *wrap*: its newest successor (the offer, or the current token)
XOR a pad that only the token it replaced can compute, `HMAC(key=that token)`. Each rotation
overwrites it, so the store alone yields no token, and an older token unwraps nothing. Tokens
are otherwise stored as hashes only. The service answers one request at a time, so concurrent
refreshes reach these rules one after the other.
"""

from __future__ import annotations

import base64
import hashlib
import hmac
import secrets
import sqlite3
import time
from collections.abc import Callable
from typing import TYPE_CHECKING, Any, Final

from dreamference.accounts.accounts_store import NOT_SUSPENDED

if TYPE_CHECKING:
    from dreamference.accounts.accounts_store import AccountsStore

GRACE_S: Final[float] = 30.0
PAD_LABEL: Final[bytes] = b"ragon-refresh-grace"
AUDIT_REUSE: Final[str] = "refresh-reuse"

SCHEMA: Final[str] = """
CREATE TABLE IF NOT EXISTS refresh_chain (
    session_id INTEGER PRIMARY KEY, strict INTEGER NOT NULL DEFAULT 0,
    offer_hash TEXT, offer_issued REAL, wrap TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS refresh_chain_offer ON refresh_chain(offer_hash);
CREATE TABLE IF NOT EXISTS refresh_used (
    token_hash TEXT PRIMARY KEY, session_id INTEGER NOT NULL, used REAL
);
CREATE TRIGGER IF NOT EXISTS forget_used_of_revoked AFTER UPDATE OF revoked ON tokens
WHEN NEW.revoked IS NOT NULL BEGIN
    DELETE FROM refresh_used WHERE session_id = NEW.rowid;
END;
"""

# What a release without the trigger left behind.
FORGET_USED: Final[str] = (
    "DELETE FROM refresh_used WHERE session_id NOT IN"
    " (SELECT rowid FROM tokens WHERE revoked IS NULL)"
)

LIVE_SESSION: Final[str] = (
    "SELECT t.rowid AS session_id, t.token_hash, t.client_id, t.machine, u.* FROM tokens t"
    " JOIN users u ON u.user_id = t.user_id"
    " WHERE {where} AND t.revoked IS NULL AND u.removed IS NULL" + NOT_SUSPENDED
)


def _hash(value: str) -> str:
    return hashlib.sha256(value.encode()).hexdigest()


class RefreshRotation:
    """Redeems refresh tokens for a successor, per the rules above."""

    def __init__(self, store: AccountsStore, clock: Callable[[], float] = time.time) -> None:
        """Creates the rotation tables beside the store's.

        Args:
            store: The accounts store.
            clock: Seconds since the epoch; tests replace it.
        """
        self.store = store
        self.clock = clock
        store.db.executescript(SCHEMA)
        store.db.execute(FORGET_USED)
        store.db.commit()

    def live_credential(self, token: str) -> sqlite3.Row | None:
        """Resolves a current refresh token or an unredeemed offer without rotating it."""
        digest = _hash(token)
        return self._live(digest, "t.token_hash = ?") or self._live(
            digest, "t.rowid IN (SELECT session_id FROM refresh_chain WHERE offer_hash = ?)"
        )

    def redeem(
        self, token: str, accept: Callable[[str], bool] | None = None
    ) -> dict[str, Any] | None:
        """Exchanges a presented refresh token.

        Args:
            token: The refresh token presented.
            accept: Called with the session's client id before anything changes; False refuses
                the refresh and leaves every token as it was. A reuse is revoked regardless.

        Returns:
            dict[str, Any] | None: `session_id`, `client_id`, `machine`, `user` and
                `refresh_token` (the successor), or None when the token is not valid (a reuse also
                revokes the session).
        """
        now = self.clock()
        digest = _hash(token)
        row = self._live(digest, "t.token_hash = ?")
        if row is not None:
            chain = self._chain(row["session_id"])
            if chain["strict"]:
                return self._rotate(row, token, digest, now, accept)
            return self._offer(row, chain, token, now, accept)
        row = self._live(
            digest, "t.rowid IN (SELECT session_id FROM refresh_chain WHERE offer_hash = ?)"
        )
        if row is not None:
            return self._make_strict(row, token, digest, now, accept)
        return self._used(token, digest, now, accept)

    # ----- the states a presented token can be in ---------------------------------------------

    def _offer(
        self,
        row: sqlite3.Row,
        chain: sqlite3.Row,
        token: str,
        now: float,
        accept: Callable[[str], bool] | None,
    ) -> dict[str, Any] | None:
        """The first token of a legacy session: answers the session's one offer."""
        if accept is not None and not accept(row["client_id"]):
            return None
        issued = chain["offer_issued"]
        if issued is not None and now - issued <= GRACE_S:
            offer = self._unwrap(chain["wrap"], token)
            if offer is not None and _hash(offer) == chain["offer_hash"]:
                self._touch(row, now)
                return self._answer(row, offer)
        offer = self._mint()
        with self.store.db:
            if chain["offer_hash"] is not None:
                self.store.db.execute(
                    "INSERT OR REPLACE INTO refresh_used (token_hash, session_id, used)"
                    " VALUES (?, ?, NULL)",
                    (chain["offer_hash"], row["session_id"]),
                )
            self.store.db.execute(
                "UPDATE refresh_chain SET offer_hash = ?, offer_issued = ?, wrap = ?"
                " WHERE session_id = ?",
                (_hash(offer), now, self._wrap(offer, token), row["session_id"]),
            )
            self.store.db.execute(
                "UPDATE tokens SET last_use = ? WHERE rowid = ?", (now, row["session_id"])
            )
        return self._answer(row, offer)

    def _make_strict(
        self,
        row: sqlite3.Row,
        token: str,
        digest: str,
        now: float,
        accept: Callable[[str], bool] | None,
    ) -> dict[str, Any] | None:
        """The offer came back: the client stores successors, so the session turns strict."""
        if accept is not None and not accept(row["client_id"]):
            return None
        chain = self._chain(row["session_id"])
        successor = self._mint()
        with self.store.db:
            # The first token was last answered with this offer, at its issue time.
            self._mark_used(row["token_hash"], row["session_id"], chain["offer_issued"])
            self._mark_used(digest, row["session_id"], now)
            self.store.db.execute(
                "UPDATE tokens SET token_hash = ?, last_use = ? WHERE rowid = ?",
                (_hash(successor), now, row["session_id"]),
            )
            self.store.db.execute(
                "UPDATE refresh_chain SET strict = 1, offer_hash = NULL, offer_issued = NULL,"
                " wrap = ? WHERE session_id = ?",
                (self._wrap(successor, token), row["session_id"]),
            )
        return self._answer(row, successor)

    def _rotate(
        self,
        row: sqlite3.Row,
        token: str,
        digest: str,
        now: float,
        accept: Callable[[str], bool] | None,
    ) -> dict[str, Any] | None:
        """The current token of a strict session: used now, a new current token answered."""
        if accept is not None and not accept(row["client_id"]):
            return None
        successor = self._mint()
        with self.store.db:
            self._mark_used(digest, row["session_id"], now)
            self.store.db.execute(
                "UPDATE tokens SET token_hash = ?, last_use = ? WHERE rowid = ?",
                (_hash(successor), now, row["session_id"]),
            )
            self.store.db.execute(
                "UPDATE refresh_chain SET wrap = ? WHERE session_id = ?",
                (self._wrap(successor, token), row["session_id"]),
            )
        return self._answer(row, successor)

    def _used(
        self, token: str, digest: str, now: float, accept: Callable[[str], bool] | None
    ) -> dict[str, Any] | None:
        """A used or superseded token: the same successor within the grace, else a reuse."""
        found = self.store.db.execute(
            "SELECT session_id, used FROM refresh_used WHERE token_hash = ?", (digest,)
        ).fetchone()
        row = None if found is None else self._live(found["session_id"], "t.rowid = ?")
        if found is None or row is None:
            return None  # unknown, or its session already ended
        used = found["used"]
        if used is not None and now - used <= GRACE_S:
            successor = self._unwrap(self._chain(row["session_id"])["wrap"], token)
            if successor is not None and _hash(successor) == row["token_hash"]:
                if accept is not None and not accept(row["client_id"]):
                    return None
                self._touch(row, now)
                return self._answer(row, successor)
        self.store.revoke_sessions(row["user_id"], row["session_id"])
        self.store.audit(AUDIT_REUSE, row["username"], "ragon", "revoked")
        return None

    # ----- helpers ------------------------------------------------------------------------

    def _live(self, key: str | int, where: str) -> sqlite3.Row | None:
        return self.store.db.execute(LIVE_SESSION.format(where=where), (key,)).fetchone()

    def _chain(self, session_id: int) -> sqlite3.Row:
        """The session's rotation row; a session without one (any made before) is legacy."""
        self.store.db.execute(
            "INSERT OR IGNORE INTO refresh_chain (session_id) VALUES (?)", (session_id,)
        )
        self.store.db.commit()
        row: sqlite3.Row = self.store.db.execute(
            "SELECT * FROM refresh_chain WHERE session_id = ?", (session_id,)
        ).fetchone()
        return row

    def _mark_used(self, digest: str, session_id: int, used: float | None) -> None:
        self.store.db.execute(
            "INSERT OR REPLACE INTO refresh_used (token_hash, session_id, used) VALUES (?, ?, ?)",
            (digest, session_id, used),
        )

    @staticmethod
    def _mint() -> str:
        return base64.urlsafe_b64encode(secrets.token_bytes(32)).decode().rstrip("=")

    @staticmethod
    def _pad(token: str) -> bytes:
        return hmac.new(token.encode(), PAD_LABEL, "sha256").digest()

    @classmethod
    def _wrap(cls, successor: str, token: str) -> str:
        """`successor` XOR a pad only the holder of `token` can compute."""
        raw = base64.urlsafe_b64decode(successor + "=" * (-len(successor) % 4))
        return bytes(a ^ b for a, b in zip(raw, cls._pad(token), strict=True)).hex()

    @classmethod
    def _unwrap(cls, wrap: str | None, token: str) -> str | None:
        """The successor wrapped under `token`; garbage (caught by the hash check) for another."""
        if wrap is None:
            return None
        raw = bytes(a ^ b for a, b in zip(bytes.fromhex(wrap), cls._pad(token), strict=True))
        return base64.urlsafe_b64encode(raw).decode().rstrip("=")

    def _touch(self, row: sqlite3.Row, now: float) -> None:
        self.store.db.execute(
            "UPDATE tokens SET last_use = ? WHERE rowid = ?", (now, row["session_id"])
        )
        self.store.db.commit()

    def _answer(self, row: sqlite3.Row, successor: str) -> dict[str, Any]:
        return {
            "session_id": int(row["session_id"]),
            "client_id": row["client_id"],
            "machine": row["machine"],
            "user": self.store._public(row),
            "refresh_token": successor,
        }

    def revoke(self, token: str) -> bool:
        """Ends the session of a refresh token in any state: first, offer, current, used.

        Returns:
            bool: True when a live session was revoked; an unknown token is not an error.
        """
        digest = _hash(token)
        cursor = self.store.db.execute(
            "UPDATE tokens SET revoked = ? WHERE revoked IS NULL AND (token_hash = ?"
            " OR rowid IN (SELECT session_id FROM refresh_chain WHERE offer_hash = ?)"
            " OR rowid IN (SELECT session_id FROM refresh_used WHERE token_hash = ?))",
            (self.clock(), digest, digest, digest),
        )
        self.store.db.commit()
        return cursor.rowcount > 0

    # ----- legacy sessions (Admin) --------------------------------------------------------

    def legacy_sessions(self) -> list[dict[str, Any]]:
        """Lists the live sessions whose client never sent a successor back."""
        rows = self.store.db.execute(
            "SELECT t.rowid AS id, u.username, t.client_id, t.machine, t.created, t.last_use"
            " FROM tokens t JOIN users u ON u.user_id = t.user_id"
            " WHERE t.revoked IS NULL AND u.removed IS NULL"
            " AND t.rowid NOT IN (SELECT session_id FROM refresh_chain WHERE strict = 1)"
            " ORDER BY t.rowid"
        ).fetchall()
        return [dict(row) for row in rows]

    def end_legacy_sessions(self) -> int:
        """Revokes every legacy session; returns how many."""
        cursor = self.store.db.execute(
            "UPDATE tokens SET revoked = ? WHERE revoked IS NULL"
            " AND rowid NOT IN (SELECT session_id FROM refresh_chain WHERE strict = 1)",
            (self.clock(),),
        )
        self.store.db.commit()
        return cursor.rowcount
