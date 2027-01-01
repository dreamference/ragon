"""Chat and phone bindings and pairing codes (specs/DREAMFERENCE_AUTH.md §9, §14.1).

A user asks for a 6-character pairing code for one chat kind (valid 60 minutes, consumed by its
first use); the user sends it to the bridge's bot, the bridge redeems it with its node's service
key, and the chat identity is bound to that user. One chat identity maps to exactly one user:
re-pairing moves it. Each binding has its own API key for the bridge, revoked with the binding.
"""

import hashlib
import re
import secrets
import sqlite3
import time
from collections.abc import Callable
from pathlib import Path
from typing import Any, Final

from dreamference import toml_reader
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_limiter import ATTEMPTS_PER_REQUEST, LOCKED, PAIRING
from dreamference.accounts.accounts_store import ROLE_ADMIN, AccountsStore

CODE_LENGTH: Final[int] = 6
CODE_LIFETIME_S: Final[int] = 3600
# No 0/O or 1/I/L: a code is read off a screen and typed on a phone.
CODE_ALPHABET: Final[str] = "ABCDEFGHJKMNPQRSTUVWXYZ23456789"
WECOM_KIND: Final[str] = "wecom"
CHAT_KINDS: Final[tuple[str, ...]] = (
    "signal",
    "telegram",
    "discord",
    "matrix",
    "kakao",
    "wechat",
    WECOM_KIND,
)
MAX_IDENTITY: Final[int] = 256
KEY_PREFIX: Final[str] = "bridge-"
SEPARATORS: Final[str] = " -"
Bindings = list[dict[str, Any]]
# The most bindings of one page; the bridge asks for as many (ragon-rs/chat/src/bindings.rs).
MAX_PAGE: Final[int] = 1000
# Where a page ended: the binding's time and its row, so nobody's chat identity is in a URL.
PAGE_MARK: Final[re.Pattern[str]] = re.compile(r"[0-9]{1,20}\.[0-9]{1,20}_[0-9]{1,18}")

# Only minting a binding key creates binding_credentials; user-minted keys record non_binding_keys.
CREDENTIAL_SCHEMA: Final[str] = """
CREATE TABLE IF NOT EXISTS binding_credentials (
    chat_kind TEXT NOT NULL, chat_identity TEXT NOT NULL, key_hash TEXT NOT NULL UNIQUE,
    PRIMARY KEY (chat_kind, chat_identity)
);
CREATE TABLE IF NOT EXISTS non_binding_keys (
    key_hash TEXT PRIMARY KEY
);
CREATE TRIGGER IF NOT EXISTS forget_deleted_binding AFTER DELETE ON bindings BEGIN
    DELETE FROM binding_credentials
    WHERE chat_kind = OLD.chat_kind AND chat_identity = OLD.chat_identity;
END;
CREATE TRIGGER IF NOT EXISTS forget_updated_binding AFTER UPDATE ON bindings BEGIN
    DELETE FROM binding_credentials
    WHERE chat_kind = OLD.chat_kind AND chat_identity = OLD.chat_identity;
END;
CREATE TRIGGER IF NOT EXISTS revoke_binding_credential AFTER DELETE ON binding_credentials BEGIN
    UPDATE keys SET revoked = CAST(strftime('%s', 'now') AS REAL)
    WHERE key_hash = OLD.key_hash AND revoked IS NULL;
END;
CREATE TRIGGER IF NOT EXISTS delete_non_binding_key AFTER DELETE ON keys BEGIN
    DELETE FROM non_binding_keys WHERE key_hash = OLD.key_hash;
END;
"""


class AccountsBindings:
    """Pairing codes and bindings over one `AccountsStore`."""

    def __init__(self, store: AccountsStore) -> None:
        """Binds to the store (its `bindings` and `pairing_codes` tables).

        Args:
            store: The account store.
        """
        self.store = store
        # Wrong redemptions of each live pairing code; the fifth burns it (spec §6.1).
        self.wrong: dict[str, int] = {}
        store.db.executescript(CREDENTIAL_SCHEMA)

    @classmethod
    def binding_id(cls, kind: str, identity: str) -> str:
        """A stable, URL-safe id for one binding."""
        return hashlib.sha256(f"{kind}\0{identity}".encode()).hexdigest()[:16]

    @classmethod
    def key_name(cls, kind: str, identity: str) -> str:
        """The name of the bridge key minted for a binding."""
        return KEY_PREFIX + cls.binding_id(kind, identity)

    @classmethod
    def check_kind(cls, kind: object) -> str:
        """Returns a valid chat kind or raises."""
        if kind == WECOM_KIND and not cls._wecom_pairing_enabled():
            raise AccountsError("WeCom pairing is disabled.")
        if not isinstance(kind, str) or kind not in CHAT_KINDS:
            raise AccountsError("The chat kind must be one of " + ", ".join(CHAT_KINDS) + ".")
        return kind

    @staticmethod
    def _wecom_pairing_enabled() -> bool:
        """Read the primary owner's messenger switch and fail closed."""
        config = Path.home() / ".config" / "dreamference" / "config.toml"
        try:
            with config.open("rb") as stream:
                text = stream.read(1024 * 1024 + 1)
            if len(text) > 1024 * 1024:
                return False
            features = toml_reader.loads(text.decode()).get("features")
        except (OSError, ValueError):
            return False
        return isinstance(features, dict) and features.get("messenger_groups") is True

    @classmethod
    def normalize(cls, code: str) -> str:
        """Upper-cases a typed code and drops spaces and dashes."""
        return "".join(ch for ch in code.upper() if ch not in SEPARATORS)

    def create_code(self, user_id: str, kind: str) -> dict[str, Any]:
        """Makes a pairing code for the user and chat kind.

        Args:
            user_id: The user the chat will bind to.
            kind: The chat kind.

        Returns:
            dict[str, Any]: `code`, `chat_kind` and `expires_in` seconds.
        """
        kind = self.check_kind(kind)
        user = self.store.user_by_id(user_id)
        if user is None:
            raise AccountsError("No such user.")
        now = time.time()
        self.store.db.execute("DELETE FROM pairing_codes WHERE expires < ?", (now,))
        code = "".join(secrets.choice(CODE_ALPHABET) for _ in range(CODE_LENGTH))
        self.store.db.execute(
            "INSERT INTO pairing_codes (code, user_id, chat_kind, expires) VALUES (?, ?, ?, ?)",
            (code, user_id, kind, now + CODE_LIFETIME_S),
        )
        self.store.db.commit()
        self.store.audit("pairing-code", user["username"], kind, "ok")
        return {"code": code, "chat_kind": kind, "expires_in": CODE_LIFETIME_S}

    def redeem(self, code: str, kind: str, identity: str) -> dict[str, Any]:
        """Consumes a code and binds the chat identity to the code's user.

        Args:
            code: The pairing code the user sent to the bot.
            kind: The chat kind of the bot that received it.
            identity: The chat id (Matrix user id, Telegram chat id, …).

        Returns:
            dict[str, Any]: The binding, the user's name and the bridge key (shown once).

        Raises:
            AccountsError: When the code is unknown, used, expired or for another chat kind.
        """
        try:
            return self._redeem(code, kind, identity)
        except AccountsError:
            self.wrong_attempt(self.normalize(code))
            raise

    def wrong_attempt(self, code: str) -> None:
        """Counts a failed redemption against a live code and burns it at the limit."""
        live = self.store.db.execute(
            "SELECT 1 FROM pairing_codes WHERE code = ? AND consumed = 0 AND expires >= ?",
            (code, time.time()),
        ).fetchone()
        if live is None:
            self.wrong.pop(code, None)
            return
        self.wrong[code] = self.wrong.get(code, 0) + 1
        if self.wrong[code] >= ATTEMPTS_PER_REQUEST:
            del self.wrong[code]
            with self.store.db:
                self.store.db.execute(
                    "UPDATE pairing_codes SET consumed = 1 WHERE code = ?", (code,)
                )
            self.store.audit(PAIRING, "-", "-", LOCKED)

    def _redeem(self, code: str, kind: str, identity: str) -> dict[str, Any]:
        kind = self.check_kind(kind)
        if not identity or len(identity) > MAX_IDENTITY:
            raise AccountsError("The chat identity is missing or too long.")
        db = self.store.db
        with db:
            row = db.execute(
                "UPDATE pairing_codes SET consumed = 1 WHERE code = ? AND consumed = 0"
                " AND expires >= ? AND chat_kind = ? RETURNING user_id",
                (self.normalize(code), time.time(), kind),
            ).fetchone()
            user = self.store.user_by_id(row["user_id"]) if row else None
            if user is None:
                self.store.audit("pairing", "-", kind, "failed")
                raise AccountsError("That pairing code is not valid.")
            return self.bind(user, kind, identity)

    def bind(self, user: dict[str, Any], kind: str, identity: str) -> dict[str, Any]:
        """Binds the chat identity to the user and mints the binding's bridge key.

        What a redeemed code does, and what `ragon-admin node user bind` does on the primary for a
        bridge set up before accounts (the owner's Signal bridges, moved without a new link).

        Args:
            user: The user (a store row as `user_by_id` answers it).
            kind: The chat kind.
            identity: The chat identity.

        Returns:
            dict[str, Any]: The binding, the user's name and the bridge key (shown once).
        """
        kind = self.check_kind(kind)
        if not identity or len(identity) > MAX_IDENTITY:
            raise AccountsError("The chat identity is missing or too long.")
        db = self.store.db
        with db:
            _, revoked_user = self._delete_binding(kind, identity)
            recipient = db.execute(
                "SELECT * FROM users WHERE user_id = ? AND removed IS NULL"
                " AND user_id NOT IN (SELECT user_id FROM provider_suspensions)",
                (user["user_id"],),
            ).fetchone()
            if recipient is None:
                raise AccountsError("The binding recipient is unavailable.")
            now = time.time()
            key = self.store._insert_key(recipient, self.key_name(kind, identity), now)
            db.execute(
                "INSERT INTO bindings (chat_kind, chat_identity, user_id, created)"
                " VALUES (?, ?, ?, ?)",
                (kind, identity, recipient["user_id"], now),
            )
            db.execute(
                "INSERT INTO binding_credentials (chat_kind, chat_identity, key_hash)"
                " VALUES (?, ?, ?)",
                (kind, identity, self.store._hash(key)),
            )
        if revoked_user is not None:
            self.store.audit("revoke", revoked_user, "admin", "ok")
        self.store.audit("key", recipient["username"], "admin", "ok")
        self.store.audit("pairing", recipient["username"], kind, "ok")
        return {
            "id": self.binding_id(kind, identity),
            "chat_kind": kind,
            "chat_identity": identity,
            "username": recipient["username"],
            "key": key,
        }

    def live_bridge_key(self, user_id: str, name: str) -> bool:
        """Whether the user holds a live bridge key of this name (not a personal or admin key)."""
        return (
            self.store.db.execute(
                "SELECT 1 FROM keys WHERE user_id = ? AND key_name = ? AND revoked IS NULL"
                " AND key_hash NOT IN (SELECT key_hash FROM non_binding_keys)"
                " AND key_hash NOT IN (SELECT key_hash FROM admin_key_expiry)",
                (user_id, name),
            ).fetchone()
            is not None
        )

    def legacy(self, *, live: bool = True) -> list[dict[str, str]]:
        """Bindings made before binding keys were tracked (by 0.9.9.2): no credential record.

        Their key is refused as a binding key (`verified`), so the bridge holding it is cut off
        until `rekey` issues a new one.

        Args:
            live: Only the bindings whose old key is still live; False: only those whose key an
                admin or the user revoked (`rekey` never revives them).
        """
        rows = self.store.db.execute(
            "SELECT b.chat_kind, b.chat_identity, b.user_id, u.username FROM bindings b"
            " JOIN users u ON u.user_id = b.user_id WHERE u.removed IS NULL"
            " AND NOT EXISTS (SELECT 1 FROM binding_credentials c"
            " WHERE c.chat_kind = b.chat_kind AND c.chat_identity = b.chat_identity)"
            " ORDER BY b.chat_kind, b.chat_identity"
        )
        return [
            {
                "chat_kind": r["chat_kind"],
                "chat_identity": r["chat_identity"],
                "username": r["username"],
            }
            for r in rows.fetchall()
            if self.live_bridge_key(r["user_id"], self.key_name(r["chat_kind"], r["chat_identity"]))
            is live
        ]

    def rekey(self, kind: str, identity: str, deliver: Callable[[str, str], None]) -> str | None:
        """Replaces a legacy binding's key by a tracked one, once `deliver` has handed it on.

        The old key (named for the binding, never a person's own or an admin key) is revoked and
        the new one recorded in one transaction; `deliver(username, key)` runs inside it, so a
        delivery that raises leaves the old key live and the binding legacy for the next run.

        Args:
            kind: The chat kind.
            identity: The chat identity.
            deliver: Hands the new key to the bridge (the key is a secret: never a command line).

        Returns:
            str | None: The bound user's name, or None when the binding is gone, already tracked
                or its old key is no longer live (a revoked key is never revived).

        Raises:
            AccountsError: When the user is unavailable.
        """
        kind = self.check_kind(kind)
        db = self.store.db
        with db:
            # The write lock first (as `mint_admin_key` does): the checks below and the writes
            # see one state, and a concurrent re-bind waits instead of colliding.
            db.execute("BEGIN IMMEDIATE")
            row = db.execute(
                "SELECT user_id FROM bindings b WHERE chat_kind = ? AND chat_identity = ?"
                " AND NOT EXISTS (SELECT 1 FROM binding_credentials c"
                " WHERE c.chat_kind = b.chat_kind AND c.chat_identity = b.chat_identity)",
                (kind, identity),
            ).fetchone()
            if row is None:
                return None
            user = db.execute(
                "SELECT * FROM users WHERE user_id = ? AND removed IS NULL"
                " AND user_id NOT IN (SELECT user_id FROM provider_suspensions)",
                (row["user_id"],),
            ).fetchone()
            if user is None:
                raise AccountsError("The binding recipient is unavailable.")
            name = self.key_name(kind, identity)
            now = time.time()
            revoked = db.execute(
                "UPDATE keys SET revoked = ? WHERE user_id = ? AND key_name = ? AND revoked IS NULL"
                " AND key_hash NOT IN (SELECT key_hash FROM non_binding_keys)"
                " AND key_hash NOT IN (SELECT key_hash FROM admin_key_expiry)",
                (now, user["user_id"], name),
            )
            if revoked.rowcount == 0:
                return None  # the bridge's key was revoked on purpose: not ours to revive
            key = self.store._insert_key(user, name, now)
            db.execute(
                "INSERT INTO binding_credentials (chat_kind, chat_identity, key_hash)"
                " VALUES (?, ?, ?)",
                (kind, identity, self.store._hash(key)),
            )
            deliver(user["username"], key)
        self.store.audit("revoke", user["username"], "admin", "ok")
        self.store.audit("key", user["username"], "admin", "ok")
        return str(user["username"])

    def list(self, user_id: str) -> list[dict[str, Any]]:
        """The user's bindings, newest first."""
        return self.page(user_id, -1)[0]

    def page(
        self, user_id: str, limit: int, after: str | None = None
    ) -> tuple[Bindings, str | None]:
        """Up to `limit` of the user's bindings in the order of `list`, from behind `after`.

        Args:
            user_id: The user.
            limit: The most bindings to answer, or -1 for all of them.
            after: Where the page before this one ended, as that page's call answered it.

        Returns:
            tuple[Bindings, str | None]: The bindings, and where the next page starts
            (None when nothing is left).
        """
        behind: tuple[float, int] | None = None
        if after is not None:
            if PAGE_MARK.fullmatch(after) is None:
                raise AccountsError("The place to go on from is not valid.")
            created, row = after.split("_")
            behind = (float(created), int(row))
        rows = self.store.db.execute(
            "SELECT rowid AS place, chat_kind, chat_identity, created FROM bindings"
            " WHERE user_id = ?"
            + (" AND (created, rowid) < (?, ?)" if behind else "")
            + " ORDER BY created DESC, rowid DESC LIMIT ?",
            (user_id, *(behind or ()), limit if limit < 0 else limit + 1),
        ).fetchall()
        more = 0 <= limit < len(rows)
        if more:
            rows = rows[:limit]
        mark = f"{rows[-1]['created']!r}_{rows[-1]['place']}" if more else None
        found = [
            {
                "id": self.binding_id(r["chat_kind"], r["chat_identity"]),
                "chat_kind": r["chat_kind"],
                "chat_identity": r["chat_identity"],
                "created": r["created"],
            }
            for r in rows
        ]
        return found, mark

    def remove(self, user_id: str, binding_id: str) -> bool:
        """Removes one of the user's bindings and revokes its bridge key.

        Returns:
            bool: False when the user has no such binding.
        """
        for item in self.list(user_id):
            if item["id"] == binding_id:
                with self.store.db:
                    removed, revoked_user = self._delete_binding(
                        item["chat_kind"], item["chat_identity"], user_id
                    )
                if not removed:
                    return False
                if revoked_user is not None:
                    self.store.audit("revoke", revoked_user, "admin", "ok")
                user = self.store.user_by_id(user_id)
                self.store.audit(
                    "unpair", user["username"] if user else "-", item["chat_kind"], "ok"
                )
                return True
        return False

    def _delete_binding(
        self, kind: str, identity: str, user_id: str | None = None
    ) -> tuple[bool, str | None]:
        # RETURNING reads provenance and the live credential's owner before AFTER DELETE triggers
        # discard binding_credentials and revoke a tracked key.
        deleted = self.store.db.execute(
            "DELETE FROM bindings WHERE chat_kind = ? AND chat_identity = ?"
            " AND (? IS NULL OR user_id = ?) RETURNING user_id,"
            " EXISTS (SELECT 1 FROM binding_credentials c"
            " WHERE c.chat_kind = bindings.chat_kind AND c.chat_identity = bindings.chat_identity)"
            " AS tracked, ("
            " SELECT u.username FROM binding_credentials c JOIN keys k USING (key_hash)"
            " JOIN users u ON u.user_id = k.user_id WHERE c.chat_kind = bindings.chat_kind"
            " AND c.chat_identity = bindings.chat_identity AND k.user_id = bindings.user_id"
            " AND k.revoked IS NULL) AS revoked_user",
            (kind, identity, user_id, user_id),
        ).fetchone()
        if deleted is None:
            return False, None
        if deleted["tracked"]:
            return True, deleted["revoked_user"]
        name = self.key_name(kind, identity)
        # Legacy names and timestamps do not identify the issuer. Only a record for this
        # exact digest establishes that a live credential can survive the transition.
        unresolved = self.store.db.execute(
            "SELECT u.username FROM keys k LEFT JOIN users u ON u.user_id = k.user_id"
            " WHERE k.user_id = ? AND k.key_name = ? AND k.revoked IS NULL"
            " AND NOT EXISTS (SELECT 1 FROM non_binding_keys n WHERE n.key_hash = k.key_hash)"
            " AND NOT EXISTS (SELECT 1 FROM admin_key_expiry a WHERE a.key_hash = k.key_hash)"
            " AND NOT EXISTS (SELECT 1 FROM binding_credentials c"
            " JOIN bindings b USING (chat_kind, chat_identity)"
            " WHERE c.key_hash = k.key_hash AND b.user_id = k.user_id)",
            (deleted["user_id"], name),
        ).fetchone()
        if unresolved is None:
            return True, None
        owner = unresolved["username"] or deleted["user_id"]
        raise AccountsError(
            f"Cannot verify whether live key {name} of {owner} belongs to this legacy binding;"
            f" revoke key {name} before unbinding or re-pairing."
        )

    def pairing_admin(self, credential: str, kind: object, identity: object) -> sqlite3.Row | None:
        """Resolves the human admin still bound to this exact messenger identity.

        Args:
            credential: The bearer credential minted for the binding.
            kind: The messenger kind.
            identity: The messenger's authenticated sender identifier.

        Returns:
            The current admin's id and name, or None.
        """
        if kind not in CHAT_KINDS or not isinstance(identity, str) or not identity:
            return None
        return self.store.db.execute(
            "SELECT u.user_id, u.username FROM binding_credentials c"
            " JOIN bindings b USING (chat_kind, chat_identity)"
            " JOIN keys k ON k.key_hash = c.key_hash AND k.user_id = b.user_id"
            " JOIN users u ON u.user_id = k.user_id"
            " WHERE c.key_hash = ? AND b.chat_kind = ? AND b.chat_identity = ?"
            " AND k.revoked IS NULL AND u.removed IS NULL AND u.service = 0 AND u.role = ?"
            " AND u.user_id NOT IN (SELECT user_id FROM provider_suspensions)",
            (self.store._hash(credential), kind, identity, ROLE_ADMIN),
        ).fetchone()

    def verified(self, credential: str, user_id: str, role: str) -> bool:
        """Check the profile's recipient and role against the presented live binding key."""
        if not re.fullmatch(r"[0-9a-f]{32}", user_id):
            return False
        return (
            self.store.db.execute(
                "SELECT 1 FROM binding_credentials c JOIN bindings b USING (chat_kind, chat_identity)"
                " JOIN keys k ON k.key_hash = c.key_hash AND k.user_id = b.user_id"
                " JOIN users u ON u.user_id = k.user_id"
                " WHERE c.key_hash = ? AND k.revoked IS NULL AND u.removed IS NULL"
                " AND u.user_id NOT IN (SELECT user_id FROM provider_suspensions)"
                " AND u.user_id = ? AND u.role = ?"
                " AND NOT EXISTS (SELECT 1 FROM admin_key_expiry a WHERE a.key_hash = k.key_hash)",
                (self.store._hash(credential), user_id, role),
            ).fetchone()
            is not None
        )
