"""Refresh-token rotation on use (enterprise sign-in spec 6.2).

Each refresh answers a new opaque refresh token. The session keeps its id (the `tokens` row id):
the row's hash moves to the successor and the presented hash is retired. A retired token is
accepted for `GRACE_S` seconds and answers the same successor (one client refreshing twice at
once); after that its use is a reuse and the whole session is revoked.

A session starts as a *legacy* session: an old client discards the successor and keeps sending
its first token, so that token stays reusable. The session turns strict the first time a refresh
carries the successor that was offered, which proves the client stores successors. From then on
every earlier token is retired. Only hashes are stored; the successor is kept in memory for the
grace window so a concurrent refresh can be answered with the same token.
"""

from __future__ import annotations

import base64
import hashlib
import secrets
import sqlite3
import time
from collections.abc import Callable
from typing import TYPE_CHECKING, Any, Final

if TYPE_CHECKING:
    from dreamference.accounts.accounts_store import AccountsStore

GRACE_S: Final[float] = 30.0
OFFERED_KEPT: Final[int] = 16  # successors offered to a legacy session and still redeemable
AUDIT_REUSE: Final[str] = "refresh-reuse"
LEGACY_USE: Final[str] = "legacy_use"

SCHEMA: Final[str] = """
CREATE TABLE IF NOT EXISTS token_rotation (
    session_id INTEGER PRIMARY KEY, strict INTEGER NOT NULL DEFAULT 0, legacy_use REAL
);
CREATE TABLE IF NOT EXISTS token_offered (
    token_hash TEXT PRIMARY KEY, session_id INTEGER NOT NULL, offered REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS token_offered_session ON token_offered(session_id);
CREATE TABLE IF NOT EXISTS token_retired (
    token_hash TEXT PRIMARY KEY, session_id INTEGER NOT NULL, retired REAL NOT NULL
);
"""

LIVE_SESSION: Final[str] = (
    "SELECT t.rowid AS session_id, t.token_hash, t.client_id, t.machine, u.* FROM tokens t"
    " JOIN users u ON u.user_id = t.user_id"
    " WHERE {where} AND t.revoked IS NULL AND u.removed IS NULL"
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
        self.recent: dict[str, tuple[str, float]] = {}
        store.db.executescript(SCHEMA)
        columns = [row[1] for row in store.db.execute("PRAGMA table_info(token_rotation)")]
        if LEGACY_USE not in columns:  # a store of an earlier build of this change
            store.db.execute("ALTER TABLE token_rotation ADD COLUMN legacy_use REAL")
        store.db.commit()

    def redeem(self, token: str) -> dict[str, Any] | None:
        """Exchanges a presented refresh token.

        Returns:
            dict[str, Any] | None: `session_id`, `client_id`, `machine`, `user` and
                `refresh_token` (the successor), or None when the token is not valid (a reuse also
                revokes the session).
        """
        now = self.clock()
        self._forget(now)
        digest = _hash(token)
        row = self._live(digest, "t.token_hash = ?")
        if row is not None:
            return self._current(row, token, digest, now)
        row = self._live(
            digest, "t.rowid IN (SELECT session_id FROM token_offered WHERE token_hash = ?)"
        )
        if row is not None:
            if self._two_holders(row, digest):
                self._revoke_for_reuse(row)
                return None
            self._make_strict(row, digest, now)
            return self._rotate(row, digest, now, token)
        return self._retired(digest, now)

    # ----- the three ways a token can match -----------------------------------------------

    def _current(self, row: sqlite3.Row, token: str, digest: str, now: float) -> dict[str, Any]:
        if self._strict(row["session_id"]):
            return self._rotate(row, digest, now, token)
        # Legacy: the token stays valid; offer a successor and see whether it comes back.
        cached = self.recent.get(digest)
        if cached is not None and cached[1] > now:
            successor = cached[0]
        else:
            successor = self._mint()
            self.recent[digest] = (successor, now + GRACE_S)
        with self.store.db:
            self.store.db.execute(
                "INSERT OR IGNORE INTO token_offered (token_hash, session_id, offered) VALUES (?, ?, ?)",
                (_hash(successor), row["session_id"], now),
            )
            kept = (
                "SELECT token_hash FROM token_offered WHERE session_id = ?"
                " ORDER BY offered DESC, rowid DESC LIMIT ?"
            )
            # An offer pushed out is a used token, never a forgotten one: if its holder comes
            # back, that is a reuse.
            self.store.db.execute(
                "INSERT OR REPLACE INTO token_retired (token_hash, session_id, retired)"
                f" SELECT token_hash, session_id, ? FROM token_offered WHERE session_id = ?"
                f" AND token_hash NOT IN ({kept})",
                (now, row["session_id"], row["session_id"], OFFERED_KEPT),
            )
            self.store.db.execute(
                f"DELETE FROM token_offered WHERE session_id = ? AND token_hash NOT IN ({kept})",
                (row["session_id"], row["session_id"], OFFERED_KEPT),
            )
            self.store.db.execute(
                "INSERT INTO token_rotation (session_id, strict, legacy_use) VALUES (?, 0, ?)"
                " ON CONFLICT(session_id) DO UPDATE SET legacy_use = excluded.legacy_use",
                (row["session_id"], now),
            )
        self._touch(row, now)
        return self._answer(row, successor)

    def _two_holders(self, row: sqlite3.Row, digest: str) -> bool:
        """True when the first token was used after this offer was out for more than the grace.

        A client that stores successors never presents the token it replaced once it holds the
        offer, so a later use of that token came from a second holder.
        """
        found = self.store.db.execute(
            "SELECT o.offered, r.legacy_use FROM token_offered o"
            " LEFT JOIN token_rotation r ON r.session_id = o.session_id WHERE o.token_hash = ?",
            (digest,),
        ).fetchone()
        return (
            found is not None
            and found["legacy_use"] is not None
            and found["legacy_use"] > found["offered"] + GRACE_S
        )

    def _revoke_for_reuse(self, row: sqlite3.Row) -> None:
        self.store.revoke_sessions(row["user_id"], row["session_id"])
        self.store.audit(AUDIT_REUSE, row["username"], "ragon", "revoked")

    def _make_strict(self, row: sqlite3.Row, digest: str, now: float) -> None:
        """Turns the session strict: the client sent back an offered successor.

        The token it replaced and the other offers are retired, so a replayed first token cannot
        take the session over from here on.
        """
        session_id = row["session_id"]
        with self.store.db:
            self.store.db.execute(
                "INSERT OR REPLACE INTO token_retired (token_hash, session_id, retired)"
                " SELECT token_hash, session_id, ? FROM token_offered WHERE session_id = ?"
                " AND token_hash <> ?",
                (now, session_id, digest),
            )
            self.store.db.execute(
                "INSERT OR REPLACE INTO token_retired (token_hash, session_id, retired) VALUES (?, ?, ?)",
                (row["token_hash"], session_id, now),
            )
            self.store.db.execute(
                "UPDATE tokens SET token_hash = ? WHERE rowid = ?", (digest, session_id)
            )
            self.store.db.execute("DELETE FROM token_offered WHERE session_id = ?", (session_id,))
            self.store.db.execute(
                "INSERT INTO token_rotation (session_id, strict) VALUES (?, 1)"
                " ON CONFLICT(session_id) DO UPDATE SET strict = 1",
                (session_id,),
            )

    def _rotate(self, row: sqlite3.Row, digest: str, now: float, token: str) -> dict[str, Any]:
        """Moves the session to a fresh token; `digest` is the hash being presented."""
        successor = self._mint()
        with self.store.db:
            self.store.db.execute(
                "INSERT OR REPLACE INTO token_retired (token_hash, session_id, retired) VALUES (?, ?, ?)",
                (digest, row["session_id"], now),
            )
            self.store.db.execute(
                "UPDATE tokens SET token_hash = ?, last_use = ? WHERE rowid = ?",
                (_hash(successor), now, row["session_id"]),
            )
            self.store.db.execute(
                "INSERT INTO token_rotation (session_id, strict) VALUES (?, 1)"
                " ON CONFLICT(session_id) DO UPDATE SET strict = 1",
                (row["session_id"],),
            )
        self.recent[digest] = (successor, now + GRACE_S)
        return self._answer(row, successor)

    def _retired(self, digest: str, now: float) -> dict[str, Any] | None:
        old = self.store.db.execute(
            "SELECT session_id, retired FROM token_retired WHERE token_hash = ?", (digest,)
        ).fetchone()
        if old is None:
            return None
        row = self._live(old["session_id"], "t.rowid = ?")
        if row is None:
            return None
        cached = self.recent.get(digest)
        if now - old["retired"] <= GRACE_S:
            # Concurrent refresh of one client: the same successor. After a restart within the
            # window the successor is no longer known: refused, session kept.
            return None if cached is None else self._answer(row, cached[0])
        self._revoke_for_reuse(row)
        return None

    # ----- helpers ------------------------------------------------------------------------

    def _live(self, key: str | int, where: str) -> sqlite3.Row | None:
        return self.store.db.execute(LIVE_SESSION.format(where=where), (key,)).fetchone()

    def _strict(self, session_id: int) -> bool:
        row = self.store.db.execute(
            "SELECT strict FROM token_rotation WHERE session_id = ?", (session_id,)
        ).fetchone()
        return row is not None and bool(row["strict"])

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

    def _forget(self, now: float) -> None:
        for key in [key for key, (_, until) in self.recent.items() if until <= now]:
            del self.recent[key]

    @staticmethod
    def _mint() -> str:
        return base64.urlsafe_b64encode(secrets.token_bytes(32)).decode().rstrip("=")

    def revoke(self, token: str) -> bool:
        """Ends the session a refresh token belongs to: its current, offered or retired token.

        Returns:
            bool: True when a live session was revoked; an unknown token is not an error.
        """
        digest = _hash(token)
        cursor = self.store.db.execute(
            "UPDATE tokens SET revoked = ? WHERE revoked IS NULL AND (token_hash = ?"
            " OR rowid IN (SELECT session_id FROM token_offered WHERE token_hash = ?)"
            " OR rowid IN (SELECT session_id FROM token_retired WHERE token_hash = ?))",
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
            " AND t.rowid NOT IN (SELECT session_id FROM token_rotation WHERE strict = 1)"
            " ORDER BY t.rowid"
        ).fetchall()
        return [dict(row) for row in rows]

    def end_legacy_sessions(self) -> int:
        """Revokes every legacy session; returns how many."""
        cursor = self.store.db.execute(
            "UPDATE tokens SET revoked = ? WHERE revoked IS NULL"
            " AND rowid NOT IN (SELECT session_id FROM token_rotation WHERE strict = 1)",
            (self.clock(),),
        )
        self.store.db.commit()
        return cursor.rowcount
