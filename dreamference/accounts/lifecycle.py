"""The account lifecycle an admin drives: delete user, keep 30 days, restore, export, purge, stop.

Specs/DREAMFERENCE_RAGON_ADMIN_UI.md, answers 52 and 53 (RQ-52.1 to RQ-52.3, RQ-53.1, RQ-53.2) and
RQ-27.2 for the export link: the link goes to the person's own bound chat, never to the admin.

* ``remove`` disables the account and revokes its sessions, devices and keys at once (the store does
  that) and starts the 30-day keep: the chat bindings are kept aside so a restore and an export can
  reach the person.
* ``restore`` brings the account back inside the keep. Revoked keys and sessions stay revoked.
* ``start_export`` sends a one-time link to the person's bound chat. The admin's answer names the
  chat kind only; ``redeem_export`` hands the content to whoever holds the link, once.
* ``purge`` ("delete now", and the sweep after 30 days) removes the account and its data; the admin
  proves it with their own password.
* ``stop`` signs out a device or session, or revokes a key, and leaves the person a plain notice that
  an admin did it. The audit line names the admin.

Every user-facing text is in ``TEXT``, English source with keys ready for the translation table.
"""

import hashlib
import json
import secrets
import sqlite3
import time
from collections.abc import Callable
from typing import Any, Final

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_store import KEY_STORE_UNAVAILABLE, AccountsStore

KEEP_SECONDS: Final[int] = 30 * 24 * 3600
EXPORT_SECONDS: Final[int] = 24 * 3600
KIND_KEY: Final[str] = "key"
KIND_SESSION: Final[str] = "session"
STOP_KINDS: Final[tuple[str, ...]] = ("device", KIND_KEY, KIND_SESSION)
EXPORT_PATH: Final[str] = "/ragon/v1/export/"

TEXT: Final[dict[str, str]] = {
    "lifecycle.removed": "{name} is disabled. Their keys and devices are revoked. Their data is kept until {date}.",
    "lifecycle.restored": "{name} is back as it was. Their old keys and sessions stay revoked.",
    "lifecycle.purged": "{name} and their data are removed.",
    "lifecycle.export_sent": "The export link was sent to {name} in {kind}. You do not see it.",
    "lifecycle.export_no_chat": "{name} has no chat bound, so the link cannot reach them.",
    "lifecycle.export_gone": "This export link is used up or has expired.",
    "lifecycle.export_message": "Your data export is ready. Open this link once: {link}",
    "lifecycle.ambiguous": "More than one removed account is named {name}; name it by its user id.",
    "lifecycle.not_removed": "{name} is not among the removed accounts.",
    "lifecycle.keep_over": "The 30 days for {name} are over; the data is removed.",
    "lifecycle.name_taken": "A live account named {name} exists already.",
    "lifecycle.self": "You cannot delete your own account here.",
    "lifecycle.service": "{name} is the node's own service account.",
    "lifecycle.password": "The password is wrong.",
    "lifecycle.stop_kind": "Stop one of: device, key or session.",
    "lifecycle.stop_unknown": "{name} has no {kind} {target}.",
    "lifecycle.stopped_device": "An admin signed out this device.",
    "lifecycle.stopped_session": "An admin stopped this session.",
    "lifecycle.stopped_key": "An admin revoked the key {target}.",
    "lifecycle.admin_stopped": "{kind} {target} of {name} is stopped.",
}

SCHEMA: Final[str] = """
CREATE TABLE IF NOT EXISTS lifecycle_removed (
    user_id TEXT PRIMARY KEY, username TEXT NOT NULL, removed REAL NOT NULL,
    purge_after REAL NOT NULL, removed_by TEXT NOT NULL, bindings TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS lifecycle_exports (
    token_hash TEXT PRIMARY KEY, user_id TEXT NOT NULL, expires REAL NOT NULL,
    consumed INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS lifecycle_notices (
    id INTEGER PRIMARY KEY AUTOINCREMENT, user_id TEXT NOT NULL, text TEXT NOT NULL,
    created REAL NOT NULL, seen INTEGER NOT NULL DEFAULT 0
);
"""

Sender = Callable[[str, str, str], None]
Exporter = Callable[[str, str], bytes]
Wiper = Callable[[str, str], None]


class AccountLifecycle:
    """Delete, restore, export, purge and stop, over one accounts store."""

    def __init__(
        self,
        store: AccountsStore,
        send: Sender | None = None,
        export: Exporter | None = None,
        wipe: Wiper | None = None,
        clock: Callable[[], float] = time.time,
    ) -> None:
        """Opens the lifecycle tables beside the store's.

        Args:
            store: The accounts store.
            send: ``send(chat_kind, chat_identity, text)`` delivers a message to a person's chat.
            export: ``export(user_id, username)`` returns the person's data as bytes; the default
                is the account's own record without any conversation content.
            wipe: ``wipe(user_id, username)`` removes the person's data held elsewhere.
            clock: Seconds since the epoch; a test passes its own.
        """
        self.store = store
        self.send = send
        self.export = export or self._account_record
        self.wipe = wipe
        self.clock = clock
        self.store.db.executescript(SCHEMA)
        self.store.db.commit()

    @staticmethod
    def text(key: str, **fields: str) -> str:
        """Returns a user-facing text by key."""
        return TEXT[key].format(**fields)

    @staticmethod
    def _hash(value: str) -> str:
        return hashlib.sha256(value.encode()).hexdigest()

    def _by_name(self, name: str) -> sqlite3.Row:
        rows = self.store.db.execute(
            "SELECT * FROM lifecycle_removed WHERE user_id = ?", (name,)
        ).fetchall()
        if not rows:
            rows = self.store.db.execute(
                "SELECT * FROM lifecycle_removed WHERE lower(username) = ?", (name.lower(),)
            ).fetchall()
        if not rows:
            raise AccountsError(self.text("lifecycle.not_removed", name=name))
        if len(rows) > 1:
            raise AccountsError(self.text("lifecycle.ambiguous", name=name))
        row = rows[0]
        if self.clock() >= row["purge_after"]:
            self._erase(row["user_id"], row["username"])
            raise AccountsError(self.text("lifecycle.keep_over", name=row["username"]))
        return row

    def _audit(self, event: str, name: str, admin: str, result: str = "ok") -> None:
        self.store.audit(event, name, f"admin:{admin}", result)

    def _account_record(self, user_id: str, username: str) -> bytes:
        row = self.store.db.execute("SELECT * FROM users WHERE user_id = ?", (user_id,)).fetchone()
        record = {"username": username, "role": row["role"], "created": row["created"]}
        return json.dumps(record, sort_keys=True).encode()

    def remove(self, name: str, admin: str) -> dict[str, Any]:
        """Disables the account, revokes its keys and devices at once and starts the 30-day keep.

        Returns:
            dict[str, Any]: ``name``, ``keptUntil`` (epoch seconds) and the admin's ``message``.

        Raises:
            AccountsError: For the admin's own account, a service account or the last admin.
        """
        user = self.store.user_by_name(name)
        if user["username"].lower() == admin.lower():
            raise AccountsError(self.text("lifecycle.self"))
        if user["service"]:
            raise AccountsError(self.text("lifecycle.service", name=user["username"]))
        uid = user["user_id"]
        # The removal ends a provider suspension; its time goes with the bindings, whose 30 days run on.
        since = self.store.provider_suspended_since(uid)
        bound = [
            [row["chat_kind"], row["chat_identity"], row["created"], since]
            for row in self.store.db.execute(
                "SELECT chat_kind, chat_identity, created FROM bindings WHERE user_id = ?", (uid,)
            )
        ]
        self.store.remove_user(name)  # revokes sessions, devices and keys, drops the bindings
        now = self.clock()
        until = now + KEEP_SECONDS
        self.store.db.execute(
            "INSERT OR REPLACE INTO lifecycle_removed VALUES (?, ?, ?, ?, ?, ?)",
            (uid, user["username"], now, until, admin, json.dumps(bound)),
        )
        self.store.db.commit()
        self._audit("delete", user["username"], admin)
        date = time.strftime("%Y-%m-%d", time.gmtime(until))
        return {
            "name": user["username"],
            "keptUntil": until,
            "message": self.text("lifecycle.removed", name=user["username"], date=date),
        }

    def removed(self) -> list[dict[str, Any]]:
        """Lists the kept accounts (the picker of restore and purge); an expired one is erased first."""
        self.sweep()
        rows = self.store.db.execute(
            "SELECT user_id, username, removed, purge_after FROM lifecycle_removed ORDER BY removed"
        ).fetchall()
        return [
            {
                "userId": row["user_id"],
                "name": row["username"],
                "removed": row["removed"],
                "keptUntil": row["purge_after"],
            }
            for row in rows
        ]

    def restore(self, name: str, admin: str) -> dict[str, Any]:
        """Brings a kept account back with its role and chat bindings; old keys stay revoked.

        Raises:
            AccountsError: When it is not kept, the keep is over, or the name is taken again.
        """
        row = self._by_name(name)
        taken = self.store.db.execute(
            "SELECT 1 FROM users WHERE username_lower = ? AND removed IS NULL", (name.lower(),)
        ).fetchone()
        if taken:
            raise AccountsError(self.text("lifecycle.name_taken", name=row["username"]))
        uid = row["user_id"]
        self.store.db.execute("UPDATE users SET removed = NULL WHERE user_id = ?", (uid,))
        for kind, identity, created, *since in json.loads(row["bindings"]):
            if since and since[0] and self.store.suspension_over(since[0], self.clock()):
                continue
            self.store.db.execute(
                "INSERT OR IGNORE INTO bindings VALUES (?, ?, ?, ?)", (kind, identity, uid, created)
            )
        self.store.db.execute("DELETE FROM lifecycle_removed WHERE user_id = ?", (uid,))
        self.store.db.execute("DELETE FROM lifecycle_exports WHERE user_id = ?", (uid,))
        self.store.db.commit()
        self._audit("restore", row["username"], admin)
        return {
            "name": row["username"],
            "message": self.text("lifecycle.restored", name=row["username"]),
        }

    def start_export(self, name: str, admin: str, base_url: str = "") -> dict[str, Any]:
        """Sends a one-time export link to the person's own bound chat; the admin never gets it.

        Returns:
            dict[str, Any]: ``sentTo`` (the chat kind) and the message; no link, no content.

        Raises:
            AccountsError: When the person has no bound chat or nothing can send.
        """
        row = self._by_name(name)
        bound = json.loads(row["bindings"])
        if not bound or self.send is None:
            raise AccountsError(self.text("lifecycle.export_no_chat", name=row["username"]))
        kind, identity, *_ = bound[0]
        token = secrets.token_urlsafe(32)
        self.store.db.execute(
            "INSERT INTO lifecycle_exports (token_hash, user_id, expires) VALUES (?, ?, ?)",
            (self._hash(token), row["user_id"], self.clock() + EXPORT_SECONDS),
        )
        self.store.db.commit()
        self.send(
            kind,
            identity,
            self.text("lifecycle.export_message", link=base_url.rstrip("/") + EXPORT_PATH + token),
        )
        self._audit("export-link", row["username"], admin)
        return {
            "sentTo": kind,
            "message": self.text("lifecycle.export_sent", name=row["username"], kind=kind),
        }

    def redeem_export(self, token: str) -> bytes:
        """Returns the export once to the holder of the link, then the link is dead.

        Raises:
            AccountsError: When the link is unknown, used or expired (one text for all three).
        """
        cursor = self.store.db.execute(
            "UPDATE lifecycle_exports SET consumed = 1 WHERE token_hash = ? AND consumed = 0 AND expires > ?",
            (self._hash(token), self.clock()),
        )
        self.store.db.commit()
        if cursor.rowcount == 0:
            raise AccountsError(self.text("lifecycle.export_gone"))
        user_id = self.store.db.execute(
            "SELECT user_id FROM lifecycle_exports WHERE token_hash = ?", (self._hash(token),)
        ).fetchone()["user_id"]
        kept = self.store.db.execute(
            "SELECT username, purge_after FROM lifecycle_removed WHERE user_id = ?", (user_id,)
        ).fetchone()
        if kept is None or self.clock() >= kept["purge_after"]:
            raise AccountsError(self.text("lifecycle.export_gone"))
        self.store.audit("export", kept["username"], "person", "ok")
        return self.export(user_id, kept["username"])

    def _erase(self, user_id: str, username: str) -> None:
        if self.wipe is not None:
            self.wipe(user_id, username)
        for table in (
            "tokens",
            "keys",
            "bindings",
            "pairing_codes",
            "usage",
            "lifecycle_exports",
            "lifecycle_removed",
        ):
            self.store.db.execute(f"DELETE FROM {table} WHERE user_id = ?", (user_id,))
        self.store.db.execute("DELETE FROM lifecycle_notices WHERE user_id = ?", (user_id,))
        self.store.db.execute("DELETE FROM users WHERE user_id = ?", (user_id,))
        self.store.db.commit()

    def purge(self, name: str, admin: str, password: str) -> dict[str, Any]:
        """Removes a kept account and its data now; the admin proves it with their own password.

        Raises:
            AccountsError: When the password is wrong or the account is not kept.
        """
        if self.store.verify_password(admin, password, client="admin-purge") is None:
            self._audit("purge", name, admin, "bad_password")
            raise AccountsError(self.text("lifecycle.password"))
        row = self._by_name(name)
        self._erase(row["user_id"], row["username"])
        self._audit("purge", row["username"], admin)
        return {
            "name": row["username"],
            "message": self.text("lifecycle.purged", name=row["username"]),
        }

    def sweep(self) -> list[str]:
        """Erases every kept account whose 30 days are over; returns their names."""
        rows = self.store.db.execute(
            "SELECT user_id, username FROM lifecycle_removed WHERE purge_after <= ?",
            (self.clock(),),
        ).fetchall()
        for row in rows:
            self._erase(row["user_id"], row["username"])
            self.store.audit("purge", row["username"], "keep-over", "ok")
        return [row["username"] for row in rows]

    def stop(self, name: str, admin: str, kind: str, target: str) -> dict[str, Any]:
        """Signs out a device or session, or revokes a key, and leaves the person a notice.

        Args:
            name: The person.
            admin: The admin who asks (named in the audit line, never in the notice).
            kind: ``device`` (every session of that machine), ``session`` (one session id) or ``key``.
            target: The machine name, the session id or the key name.

        Raises:
            AccountsError: For an unknown kind or target.
        """
        if kind not in STOP_KINDS:
            raise AccountsError(self.text("lifecycle.stop_kind"))
        user = self.store.user_by_name(name)
        uid = user["user_id"]
        if kind == KIND_KEY:
            if not any(key["name"] == target for key in self.store.keys(uid)):
                raise AccountsError(
                    self.text(
                        "lifecycle.stop_unknown", name=user["username"], kind=kind, target=target
                    )
                )
            self.store.revoke_key(name, target, client=f"admin:{admin}")
        else:
            live = self.store.sessions(uid)
            if kind == KIND_SESSION:
                ids = [row["id"] for row in live if str(row["id"]) == str(target)]
            else:
                ids = [row["id"] for row in live if row["machine"] == target]
            if not ids:
                raise AccountsError(
                    self.text(
                        "lifecycle.stop_unknown", name=user["username"], kind=kind, target=target
                    )
                )
            for session_id in ids:
                self.store.revoke_sessions(uid, session_id)
        self._stop_notice(uid, kind, target)
        self.store.db.commit()
        self._audit(f"stop-{kind}", user["username"], admin)
        return {
            "message": self.text(
                "lifecycle.admin_stopped", name=user["username"], kind=kind, target=target
            )
        }

    def stop_regular_key(self, user_id: str, key_ref: str, admin: str) -> dict[str, Any]:
        """Revokes one selected regular key and records its A13 notice.

        The Admin caller must have authorized this action on the authoritative primary and
        resolved the acting admin before calling this method.

        Args:
            user_id: The selected account's stable id.
            key_ref: The opaque reference from the primary inventory.
            admin: The authenticated admin's username.

        Returns:
            dict[str, Any]: The revoked key's display name and last use.

        Raises:
            AccountsError: When the selection is stale, mismatched or unavailable.
        """
        try:
            # Serialize selection and revocation against other Accounts connections.
            self.store.db.execute("BEGIN IMMEDIATE")
            with self.store.db:
                key = self.store._revoke_regular_key(user_id, key_ref)
                self._stop_notice(key["user_id"], KIND_KEY, key["name"])
        except sqlite3.Error:
            raise AccountsError(KEY_STORE_UNAVAILABLE) from None
        self._audit("revoke", key["username"], admin)
        self._audit("stop-key", key["username"], admin)
        return {"name": key["name"], "last_use": key["last_use"]}

    def _stop_notice(self, user_id: str, kind: str, target: str) -> None:
        self.store.db.execute(
            "INSERT INTO lifecycle_notices (user_id, text, created) VALUES (?, ?, ?)",
            (user_id, self.text(f"lifecycle.stopped_{kind}", target=target), self.clock()),
        )

    def notices(self, user_id: str) -> list[str]:
        """Returns the person's unseen notices once, oldest first, and marks them seen."""
        rows = self.store.db.execute(
            "SELECT id, text FROM lifecycle_notices WHERE user_id = ? AND seen = 0 ORDER BY id",
            (user_id,),
        ).fetchall()
        for row in rows:
            self.store.db.execute(
                "UPDATE lifecycle_notices SET seen = 1 WHERE id = ?", (row["id"],)
            )
        self.store.db.commit()
        return [row["text"] for row in rows]

    def catalogue_actions(self) -> dict[str, str]:
        """Names the catalogue actions this module serves, and those A1 must still add."""
        return {
            "node.user.remove": "remove",
            "node.user.restore": "restore",
            "node.user.purge": "purge",
            "node.user.stop": "stop",
            "node.user.removed": "removed",
            "node.user.export": "start_export",
        }
