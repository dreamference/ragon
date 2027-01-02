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
import os
import secrets
import shutil
import sqlite3
import time
from collections.abc import Callable
from contextlib import AbstractContextManager, nullcontext, suppress
from contextvars import ContextVar
from pathlib import Path
from typing import Any, Final

from dreamference.accounts.accounts_cutover import AccountsCutover
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_home import HOMES, AccountsHome
from dreamference.accounts.accounts_store import KEY_STORE_UNAVAILABLE, AccountsStore
from dreamference.accounts.accounts_thread_move import DATABASES, INDEX_FILES
from dreamference.accounts.groups import GROUPS_FILE, LIMIT_LABELS, AccountsGroups
from dreamference.accounts.groups_held_error import GroupsHeldError
from dreamference.config.file_lock import FileLock

KEEP_SECONDS: Final[int] = 30 * 24 * 3600
EXPORT_SECONDS: Final[int] = 24 * 3600
KIND_KEY: Final[str] = "key"
KIND_SESSION: Final[str] = "session"
STOP_KINDS: Final[tuple[str, ...]] = ("device", KIND_KEY, KIND_SESSION)
EXPORT_PATH: Final[str] = "/ragon/v1/export/"

# A server that serializes its requests sets this to let others run while an erasure waits on files.
WIPE_IO_SCOPE: Final[ContextVar[Callable[[], AbstractContextManager[None]] | None]] = ContextVar(
    "wipe_io_scope", default=None
)

TEXT: Final[dict[str, str]] = {
    "lifecycle.removed": "{name} is disabled. Their keys and devices are revoked. Their data is kept until {date}.",
    "lifecycle.restored": "{name} is restored. Their previous keys and sessions stay revoked.",
    "lifecycle.restored_settings": "They are {group}, {limits}.",
    "lifecycle.restored_group": "in the group {group}",
    "lifecycle.restored_no_group": "in no group",
    "lifecycle.restored_limits": "with limits of their own ({limits})",
    "lifecycle.restored_no_limits": "with no limits of their own",
    "lifecycle.restored_unknown": (
        "Their group and limits are unknown now: {cause} They were not changed."
    ),
    "lifecycle.purged": "Removed the account {name}.",
    "lifecycle.export_sent": "The export link was sent to {name} in {kind}. You do not see it.",
    "lifecycle.export_no_chat": "{name} has no chat bound, so the link cannot reach them.",
    "lifecycle.export_gone": "This export link is used up or has expired.",
    "lifecycle.export_message": "Your data export is ready. Open this link once: {link}",
    "lifecycle.ambiguous": "More than one removed account is named {name}; name it by its user id.",
    "lifecycle.not_removed": "{name} is not among the removed accounts.",
    "lifecycle.keep_over": "The keep for {name} is over.",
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
    "lifecycle.scope_store": "Automatic erasure covers the database only for this non-default store.",
    "lifecycle.scope_homes": (
        "Automatic erasure covers the account record and phone data in its registered default homes."
    ),
    "lifecycle.scope_copies": (
        "For account {uid}, separately check custom move-threads --root locations, "
        "system homes provisioned with node user home --out, and migration backups "
        "(including backups/move-threads-*). Copies outside the managed homes remain. "
        "Use the migration manifest to identify this account's copies in shared backups."
    ),
    "lifecycle.erasure_settings": "Account {uid} is disabled. Its erasure is pending. {blocked}",
    "lifecycle.erasure_pending": (
        "Account {uid} is disabled. Phone-data erasure is pending. The service will retry hourly. "
        "For a private home, ask a root operator to stop ragon-web-acct-{short}.service, "
        "verify the full account id in {homes}/{short}/.ragon/web/served-account.json, "
        "and give the accounts service user search access through the home, read access to "
        "the marker and read/write/search access to the directories containing the phone data. "
        "If the id differs, preserve the other account's files and correct the home mapping."
    ),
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
        self.wipe = wipe or self._wipe_home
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
            self._finish_erasure(row["user_id"], row["username"])
            raise AccountsError(
                self.text("lifecycle.keep_over", name=row["username"])
                + " "
                + self._scope(row["user_id"])
            )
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
        if name.casefold() == admin.casefold():
            raise AccountsError(self.text("lifecycle.self"))
        return self.start_removal(name, admin)

    def start_removal(
        self, name: str, actor: str, *, erase_id: str | None = None, allow_service: bool = False
    ) -> dict[str, Any]:
        """Disable the account and record the keep in the same commit as revocation.

        Self-deletion and the node operator's removal of a service account expire immediately.
        """
        db = self.store.db
        with db:
            db.execute("BEGIN IMMEDIATE")
            user = self.store.user_by_name(name)
            uid = user["user_id"]
            if user["service"] and not allow_service:
                raise AccountsError(self.text("lifecycle.service", name=name))
            if erase_id is not None and erase_id != uid:
                raise AccountsError("The account has changed.")
            immediate = erase_id is not None or user["service"]
            now = self.clock()
            until = now if immediate else now + KEEP_SECONDS
            db.execute(
                "INSERT INTO lifecycle_removed VALUES (?, ?, ?, ?, ?, ?)",
                (uid, user["username"], now, until, actor, self._kept_bindings(uid)),
            )
            self.store.remove_user(name)
        self._audit("delete", user["username"], actor)
        if immediate:
            return self._immediate_result(uid, user["username"])
        date = time.strftime("%Y-%m-%d", time.gmtime(until))
        return {
            "name": user["username"],
            "keptUntil": until,
            "message": self.text("lifecycle.removed", name=user["username"], date=date)
            + " "
            + self._scope(uid),
        }

    def _kept_bindings(self, uid: str) -> str:
        since = self.store.provider_suspended_since(uid)
        rows = self.store.db.execute(
            "SELECT chat_kind, chat_identity, created FROM bindings WHERE user_id = ?", (uid,)
        )
        return json.dumps(
            [[row["chat_kind"], row["chat_identity"], row["created"], since] for row in rows]
        )

    def _scope(self, uid: str) -> str:
        default = self.store.path == self.store.default_path()
        scope = self.text("lifecycle.scope_homes" if default else "lifecycle.scope_store")
        return scope + " " + self.text("lifecycle.scope_copies", uid=uid)

    @staticmethod
    def pending_message(uid: str, groups: AccountsGroups | None = None) -> str:
        """Describe the hourly retry and the operator step for what the erasure waits for.

        That is the groups file when it is damaged or still names the account, else the private
        home.
        """
        if groups is not None and (blocked := groups.blocked(uid)):
            return AccountLifecycle.text("lifecycle.erasure_settings", uid=uid, blocked=blocked)
        return AccountLifecycle.text(
            "lifecycle.erasure_pending",
            uid=uid,
            short=AccountsHome.short_id(uid),
            homes=str(HOMES),
        )

    def _immediate_result(self, uid: str, username: str) -> dict[str, Any]:
        try:
            self._finish_erasure(uid, username)
        except AccountsError as error:
            return {"name": username, "erasurePending": True, "message": str(error)}
        return {
            "name": username,
            "erasurePending": False,
            "message": self.text("lifecycle.purged", name=username) + " " + self._scope(uid),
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
        with self.store.db:
            self.store.db.execute("BEGIN IMMEDIATE")
            if not self.store.db.execute(
                "SELECT 1 FROM lifecycle_removed WHERE user_id = ? AND purge_after > ?",
                (row["user_id"], self.clock()),
            ).fetchone():
                raise AccountsError(self.text("lifecycle.not_removed", name=name))
            taken = self.store.db.execute(
                "SELECT 1 FROM users WHERE username_lower = ? AND removed IS NULL",
                (row["username"].lower(),),
            ).fetchone()
            if taken:
                raise AccountsError(self.text("lifecycle.name_taken", name=row["username"]))
            uid = row["user_id"]
            self.store.db.execute("UPDATE people SET removed = NULL WHERE user_id = ?", (uid,))
            for kind, identity, created, *since in json.loads(row["bindings"]):
                if since and since[0] and self.store.suspension_over(since[0], self.clock()):
                    continue
                self.store.db.execute(
                    "INSERT OR IGNORE INTO bindings VALUES (?, ?, ?, ?)",
                    (kind, identity, uid, created),
                )
            self.store.db.execute("DELETE FROM lifecycle_removed WHERE user_id = ?", (uid,))
            self.store.db.execute("DELETE FROM lifecycle_exports WHERE user_id = ?", (uid,))
        self._audit("restore", row["username"], admin)
        return {
            "name": row["username"],
            "message": self.text("lifecycle.restored", name=row["username"])
            + " "
            + self._restored_settings(uid),
        }

    @property
    def groups(self) -> AccountsGroups:
        """The groups file beside this store."""
        return AccountsGroups(self.store.path.with_name(GROUPS_FILE))

    def _restored_settings(self, uid: str) -> str:
        """What the restored account has now. The restore stands, whatever the file says."""
        try:
            data = self.groups.read()
        except AccountsError as error:
            return self.text("lifecycle.restored_unknown", cause=f"{GROUPS_FILE}: {error}")
        group = self.groups.membership(data).get(uid)
        own = [
            f"{value} {label}"
            for key, label in LIMIT_LABELS.items()
            if (value := self.groups.own_limits(data, uid)[key]) is not None
        ]
        return self.text(
            "lifecycle.restored_settings",
            group=self.text("lifecycle.restored_group", group=group)
            if group
            else self.text("lifecycle.restored_no_group"),
            limits=self.text("lifecycle.restored_limits", limits=", ".join(own))
            if own
            else self.text("lifecycle.restored_no_limits"),
        )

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

    def _wipe_home(self, user_id: str, username: str) -> None:
        """Remove the dedicated data root identified by the account's immutable id."""
        if self.store.path != self.store.default_path():
            return
        roots = self.store.path.parent.parent / "users"
        if not user_id or Path(user_id).name != user_id or user_id in (".", ".."):
            raise AccountsError("Cannot verify the account data directory.")
        if roots.is_symlink():
            raise AccountsError("Cannot verify the account data directory.")
        self._wipe_phone_data(roots / user_id, user_id)
        # A generated system home runs under a separate Unix account. A permission
        # failure leaves the erasure queued with the id needed to retry it.
        rendered = self.store.path.parent / "homes"
        if rendered.is_dir():
            short = AccountsHome.short_id(user_id)
            if (rendered / short / "served-account.json").is_file():
                self._wipe_phone_data(Path(HOMES) / short / ".ragon", user_id)

    @staticmethod
    def _wipe_phone_data(home: Path, user_id: str) -> None:
        try:
            home.lstat()
        except FileNotFoundError:
            return
        marker = home / "web/served-account.json"
        if (
            home.resolve() != home.absolute()
            or marker.resolve() != home / "web/served-account.json"
        ):
            raise AccountsError("Cannot verify the account data directory.")
        owner = json.loads(marker.read_text(encoding="utf-8"))
        if not isinstance(owner, dict) or owner.get("user_id") != user_id:
            raise AccountsError("The data directory belongs to another account.")
        # These are the data locations written by the bridge and thread migration.
        # Jobs, repositories and other unrelated contents of the home stay in place.
        paths = ["ask", "sessions", "archived_sessions", "shell_snapshots", "chat"]
        paths.extend(name for name, _ in INDEX_FILES)
        paths.extend(
            name + suffix for name in DATABASES for suffix in ("", "-wal", "-shm", "-journal")
        )
        for name in paths:
            entry = home / name
            if entry.is_symlink() or entry.is_file():
                entry.unlink()
            elif entry.is_dir():
                shutil.rmtree(entry)

    def _erase(self, user_id: str, username: str) -> bool:
        """Wipe an expired account's files without the write lock, then remove its rows.

        An expired keep is never restored, so nothing brings the account back in between; its rows
        stay until the files are gone, and a wipe that failed or was cut off is done again.
        One account has one wiper at a time, across processes: a second one waits and looks again.
        """
        db = self.store.db
        # Under the lock: a restore that began before the keep was over is finished by now.
        with db:
            db.execute("BEGIN IMMEDIATE")
            if not self._erasable(user_id):
                return False
        outside = WIPE_IO_SCOPE.get() or nullcontext
        lock = self.store.path.parent / f".erase-{user_id}.lock"
        # Closing the file releases the lock, so a killed wiper holds up nobody.
        with os.fdopen(os.open(lock, os.O_RDONLY | os.O_CREAT, 0o644), "rb") as handle:
            with outside():
                FileLock.lock(handle)
            erased = self._erase_locked(user_id, username, outside)
        if erased or not self._erasable(user_id):
            # Windows refuses while another wiper has it open; the last one removes it.
            with suppress(OSError):
                lock.unlink(missing_ok=True)
        return erased

    def _erase_locked(
        self, user_id: str, username: str, outside: Callable[[], AbstractContextManager[None]]
    ) -> bool:
        db = self.store.db
        if not self._erasable(user_id):
            return False
        # A name that another account has, live or kept, can be the one in an old file's entry.
        others = db.execute(
            "SELECT 1 FROM users WHERE username_lower = ? AND user_id <> ?",
            (username.lower(), user_id),
        ).fetchone()
        with outside():
            self.wipe(user_id, username)
            AccountsCutover.drop_pair(self.store.path)
            # Before the rows: while this fails they stay, and the erasure is tried again.
            self.groups.erase(user_id, None if others else username)
        with db:
            db.execute("BEGIN IMMEDIATE")
            if not self._erasable(user_id):
                return False
            for table in (
                "tokens",
                "keys",
                "bindings",
                "pairing_codes",
                "usage",
                "provider_suspensions",
                "lifecycle_exports",
                "lifecycle_notices",
                "lifecycle_removed",
                "people",
            ):
                db.execute(f"DELETE FROM {table} WHERE user_id = ?", (user_id,))
            db.execute("DELETE FROM device_codes WHERE approved_user_id = ?", (user_id,))
        return True

    def _erasable(self, user_id: str) -> bool:
        kept = self.store.db.execute(
            "SELECT 1 FROM lifecycle_removed JOIN users USING (user_id)"
            " WHERE user_id = ? AND users.removed IS NOT NULL AND purge_after <= ?",
            (user_id, self.clock()),
        ).fetchone()
        return kept is not None

    @staticmethod
    def _cause(error: Exception) -> str:
        """An erasure's failure for the audit line; the groups file's names the file and why."""
        return str(error) if isinstance(error, GroupsHeldError) else type(error).__name__

    def _finish_erasure(self, uid: str, username: str) -> None:
        try:
            erased = self._erase(uid, username)
        except (OSError, ValueError, AccountsError) as error:
            self.store.audit("purge", username, "erasure", self._cause(error))
            message = (
                self.text("lifecycle.erasure_settings", uid=uid, blocked=str(error))
                if isinstance(error, GroupsHeldError)
                else self.pending_message(uid)
            )
            raise AccountsError(message + " " + self._scope(uid)) from error
        if (
            not erased
            and self.store.db.execute("SELECT 1 FROM users WHERE user_id = ?", (uid,)).fetchone()
        ):
            raise AccountsError(self.text("lifecycle.not_removed", name=username))

    def purge(self, name: str, admin: str, password: str) -> dict[str, Any]:
        """Removes a kept account and its data now; the admin proves it with their own password.

        Raises:
            AccountsError: When the password is wrong or the account is not kept.
        """
        if self.store.verify_password(admin, password, client="admin-purge") is None:
            self._audit("purge", name, admin, "bad_password")
            raise AccountsError(self.text("lifecycle.password"))
        return self.purge_after_step_up(name, admin)

    def purge_after_step_up(self, name: str, admin: str) -> dict[str, Any]:
        """Expire and erase the kept account after its caller verified the admin's step-up."""
        row = self._by_name(name)
        # Once physical erasure starts, a failed wipe must be retried, never restored.
        with self.store.db:
            changed = self.store.db.execute(
                "UPDATE lifecycle_removed SET purge_after = ? WHERE user_id = ? AND removed = ?",
                (self.clock(), row["user_id"], row["removed"]),
            ).rowcount
            if not changed:
                raise AccountsError(self.text("lifecycle.not_removed", name=name))
        self._finish_erasure(row["user_id"], row["username"])
        self._audit("purge", row["username"], admin)
        return {
            "name": row["username"],
            "message": self.text("lifecycle.purged", name=row["username"])
            + " "
            + self._scope(row["user_id"]),
        }

    def sweep(self) -> list[str]:
        """Erases every kept account whose 30 days are over; returns their names."""
        with self.store.db:
            self.store.db.execute(
                "INSERT OR IGNORE INTO lifecycle_removed"
                " SELECT user_id, username, removed, removed + ?, 'legacy', '[]'"
                " FROM users WHERE removed IS NOT NULL",
                (KEEP_SECONDS,),
            )
        rows = self.store.db.execute(
            "SELECT user_id, username FROM lifecycle_removed WHERE purge_after <= ?",
            (self.clock(),),
        ).fetchall()
        erased = []
        for row in rows:
            try:
                if not self._erase(row["user_id"], row["username"]):
                    continue
            except (OSError, ValueError, AccountsError) as error:
                self.store.audit("purge", row["username"], "keep-over", self._cause(error))
                continue
            # Older removals have no caller to receive the account id and manual cleanup scope.
            self.store.audit(
                "erasure-scope", row["username"], "keep-over", self._scope(row["user_id"])
            )
            self.store.audit("purge", row["username"], "keep-over", "ok")
            erased.append(row["username"])
        return erased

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
