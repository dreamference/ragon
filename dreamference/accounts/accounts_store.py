"""The primary node's account store (specs/DREAMFERENCE_AUTH.md §9, §12, §13).

One SQLite file under the node's state directory, mode 0600. Passwords are hashed with argon2id
(the empty password too). Refresh tokens and API keys are checked by SHA-256 hash. A pending
pairing reply is sealed with its receipt, and an audit line never carries a credential.
"""

import base64
import contextlib
import hashlib
import ipaddress
import json
import math
import os
import re
import secrets
import socket
import sqlite3
import subprocess
import time
import uuid
from collections.abc import Callable, Iterator
from contextlib import closing, contextmanager
from pathlib import Path
from typing import Any, Final, Literal

from argon2 import PasswordHasher
from argon2.exceptions import InvalidHashError, VerificationError

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_forgejo_client import AccountsForgejoClient
from dreamference.accounts.accounts_limiter import (
    PASSWORD_BLOCK_S,
    PASSWORD_FAILURES,
    PASSWORD_GLOBAL_FAILURES,
    PASSWORD_GLOBAL_WINDOW_S,
)
from dreamference.accounts.accounts_password_policy import AccountsPasswordPolicy
from dreamference.accounts.accounts_source import LOCAL_SOURCE
from dreamference.node.service_key import KEY_NAME

# What `password_state` answers.
PASSWORD_OK: Final[str] = "ok"
PASSWORD_WRONG: Final[str] = "wrong"
PASSWORD_EMPTY: Final[str] = "empty"
PASSWORD_NONE: Final[str] = "none"
# "No password credential" (a person who signs in only with the company account): not a hash, so
# no password verifies against it, the empty one included.
NO_PASSWORD_HASH: Final[str] = "!"
NO_CREDENTIAL: Final[str] = (
    "{name} has no password: an admin sets a temporary one with"
    " `ragon-admin node sso temp-password`."
)
ROLE_ADMIN: Final[str] = "admin"
ROLE_USER: Final[str] = "user"
USERNAME_PATTERN: Final[re.Pattern[str]] = re.compile(r"^[A-Za-z0-9._-]{1,32}\Z")
MAX_PASSWORD_LENGTH: Final[int] = 256
MAX_ADMIN_KEY_LIFE: Final[int] = 90 * 86400
KEY_PREFIX: Final[str] = "sk-ragon-"
# The machine name of the sessions the node's internet sign-in opens (`ragon-rs/web/src/public_front.rs`
# PUBLIC_MACHINE): a password change revokes them, so every internet session of the account ends
# (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md PW-31); the account's other sessions are kept.
PUBLIC_WEB_MACHINE: Final[str] = "public-web"
KEY_REFERENCE: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{32}")
KEY_SECRET_IN_LABEL: Final[re.Pattern[str]] = re.compile(
    rf"{re.escape(KEY_PREFIX)}[A-Za-z0-9_-]{{43}}|[0-9a-fA-F]{{64}}"
)
KEY_UNAVAILABLE: Final[str] = "This account's API key is no longer available."
KEY_STORE_UNAVAILABLE: Final[str] = "The primary API key store is unavailable."
SERVICE_PREFIX: Final[str] = "ragon-node-"
AUDIT_TAG: Final[str] = "ragon-accounts-audit"
STORE_MODE: Final[int] = 0o600
# A browser device is valid while it was used within this long (each use renews it); the use is
# written at most once per `DEVICE_TOUCH_S`.
DEVICE_LIFE_S: Final[int] = 30 * 86400
DEVICE_TOUCH_S: Final[int] = 60
DEVICE_USE_COLUMN: Final[str] = "last_use"
EMPTY_PASSWORD_REFUSED: Final[str] = "A password cannot be empty."
ACCOUNT_CHANGED: Final[str] = "The account changed. Start sign-in again."
SessionEndReason = Literal["reset", "signed_out", "removed", "replaced"]

SCHEMA: Final[str] = """
CREATE UNIQUE INDEX IF NOT EXISTS users_name ON people(username_lower) WHERE removed IS NULL;
CREATE TABLE IF NOT EXISTS tokens (
    token_hash TEXT PRIMARY KEY, user_id TEXT NOT NULL, client_id TEXT NOT NULL,
    machine TEXT NOT NULL, created REAL NOT NULL, last_use REAL, revoked REAL
);
CREATE TABLE IF NOT EXISTS browser_password_attempts (
    account TEXT NOT NULL, source TEXT NOT NULL, failures INTEGER NOT NULL, until REAL NOT NULL,
    PRIMARY KEY (account, source)
);
CREATE INDEX IF NOT EXISTS browser_attempt_expiry ON browser_password_attempts(until);
CREATE TABLE IF NOT EXISTS browser_devices (
    cookie_hash TEXT PRIMARY KEY, session_id INTEGER NOT NULL UNIQUE, user_id TEXT NOT NULL,
    last_use REAL NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS browser_password_failures (
    account TEXT NOT NULL, at REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS browser_failure_account ON browser_password_failures(account, at);
CREATE TRIGGER IF NOT EXISTS forget_deleted_browser AFTER DELETE ON tokens BEGIN
    DELETE FROM browser_devices WHERE session_id = OLD.rowid;
END;
CREATE TRIGGER IF NOT EXISTS forget_revoked_browser AFTER UPDATE OF revoked ON tokens
WHEN NEW.revoked IS NOT NULL BEGIN
    DELETE FROM browser_devices WHERE session_id = NEW.rowid;
END;
CREATE TABLE IF NOT EXISTS keys (
    key_hash TEXT PRIMARY KEY, user_id TEXT NOT NULL, key_name TEXT NOT NULL,
    created REAL NOT NULL, last_use REAL, revoked REAL
);
CREATE UNIQUE INDEX IF NOT EXISTS keys_name ON keys(user_id, key_name) WHERE revoked IS NULL;
CREATE TABLE IF NOT EXISTS key_references (
    key_hash TEXT PRIMARY KEY NOT NULL, key_ref TEXT UNIQUE NOT NULL
);
CREATE TRIGGER IF NOT EXISTS assign_key_reference
AFTER INSERT ON keys
BEGIN
    INSERT INTO key_references (key_hash, key_ref)
        VALUES (NEW.key_hash, lower(hex(randomblob(16))));
END;
CREATE TRIGGER IF NOT EXISTS delete_key_reference
AFTER DELETE ON keys
BEGIN
    DELETE FROM key_references WHERE key_hash = OLD.key_hash;
END;
INSERT INTO key_references (key_hash, key_ref)
    SELECT key_hash, lower(hex(randomblob(16))) FROM keys
    WHERE revoked IS NULL
    AND key_hash NOT IN (SELECT key_hash FROM key_references);
CREATE TABLE IF NOT EXISTS admin_key_expiry (
    key_hash TEXT PRIMARY KEY, expires REAL NOT NULL
);
CREATE TRIGGER IF NOT EXISTS revoke_admin_keys_on_role_loss
AFTER UPDATE OF role, removed ON people
WHEN OLD.role = 'admin' AND OLD.removed IS NULL AND (NEW.role <> 'admin' OR NEW.removed IS NOT NULL)
BEGIN
    UPDATE keys SET revoked = CAST(strftime('%s', 'now') AS REAL)
        WHERE user_id = OLD.user_id AND revoked IS NULL
        AND key_hash IN (SELECT key_hash FROM admin_key_expiry);
END;
CREATE TRIGGER IF NOT EXISTS delete_admin_key_expiry
AFTER DELETE ON keys
BEGIN
    DELETE FROM admin_key_expiry WHERE key_hash = OLD.key_hash;
END;
CREATE TRIGGER IF NOT EXISTS free_expired_admin_key_name
BEFORE INSERT ON keys
BEGIN
    UPDATE keys SET revoked = NEW.created
        WHERE user_id = NEW.user_id AND key_name = NEW.key_name AND revoked IS NULL
        AND key_hash IN (SELECT key_hash FROM admin_key_expiry WHERE expires <= NEW.created);
END;
CREATE TABLE IF NOT EXISTS non_binding_keys (
    key_hash TEXT PRIMARY KEY
);
CREATE TRIGGER IF NOT EXISTS delete_non_binding_key
AFTER DELETE ON keys
BEGIN
    DELETE FROM non_binding_keys WHERE key_hash = OLD.key_hash;
END;
CREATE TABLE IF NOT EXISTS device_codes (
    code_hash TEXT PRIMARY KEY, user_code TEXT NOT NULL, client_id TEXT NOT NULL,
    expires REAL NOT NULL, approved_user_id TEXT, consumed INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS bindings (
    chat_kind TEXT NOT NULL, chat_identity TEXT NOT NULL, user_id TEXT NOT NULL,
    created REAL NOT NULL, PRIMARY KEY (chat_kind, chat_identity)
);
CREATE TABLE IF NOT EXISTS pairing_codes (
    code TEXT PRIMARY KEY, user_id TEXT NOT NULL, chat_kind TEXT NOT NULL,
    expires REAL NOT NULL, consumed INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS usage (
    day TEXT NOT NULL, user_id TEXT NOT NULL, client_kind TEXT NOT NULL,
    requests INTEGER NOT NULL DEFAULT 0, input_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (day, user_id, client_kind)
);
CREATE TABLE IF NOT EXISTS provider_suspensions (
    user_id TEXT PRIMARY KEY, since REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS forgejo_clients (
    client_id TEXT PRIMARY KEY, node_id TEXT NOT NULL, secret_hash TEXT NOT NULL,
    redirect_uris TEXT NOT NULL, updated REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS pairing_requests (
    id TEXT PRIMARY KEY, receipt_hash TEXT UNIQUE, node_id TEXT NOT NULL,
    public_key TEXT NOT NULL, code TEXT, expires REAL NOT NULL,
    approved_at REAL, admin_id TEXT, admin_name TEXT, used_at REAL
);
CREATE INDEX IF NOT EXISTS pairing_requests_pending ON pairing_requests(expires)
    WHERE approved_at IS NULL;
CREATE INDEX IF NOT EXISTS pairing_requests_active_node ON pairing_requests(node_id, expires)
    WHERE used_at IS NULL;
CREATE TABLE IF NOT EXISTS pairing_service_keys (
    request_id TEXT PRIMARY KEY, key_hash TEXT NOT NULL UNIQUE, envelope BLOB NOT NULL
);
CREATE TRIGGER IF NOT EXISTS pairing_service_key_used AFTER UPDATE OF last_use, revoked ON keys
    WHEN (OLD.last_use IS NULL AND NEW.last_use IS NOT NULL)
      OR (OLD.revoked IS NULL AND NEW.revoked IS NOT NULL)
    BEGIN DELETE FROM pairing_service_keys WHERE key_hash = NEW.key_hash; END;
CREATE TRIGGER IF NOT EXISTS pairing_service_key_removed AFTER DELETE ON keys
    BEGIN DELETE FROM pairing_service_keys WHERE key_hash = OLD.key_hash; END;
CREATE TRIGGER IF NOT EXISTS pairing_service_key_closed AFTER UPDATE OF receipt_hash ON pairing_requests
    WHEN NEW.receipt_hash IS NULL
    BEGIN DELETE FROM pairing_service_keys WHERE request_id = NEW.id; END;
CREATE TABLE IF NOT EXISTS pairing_audit_due (
    id TEXT PRIMARY KEY, tried INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS pairing_overflow (singleton INTEGER PRIMARY KEY CHECK (singleton = 1));
"""

REGULAR_KEY_METADATA: Final[str] = (
    "SELECT u.user_id, u.username, r.key_ref, k.key_name AS name, k.last_use"
    " FROM keys k JOIN users u USING (user_id) JOIN key_references r USING (key_hash)"
    " WHERE k.revoked IS NULL AND u.removed IS NULL"
    " AND k.key_hash NOT IN (SELECT key_hash FROM admin_key_expiry)"
)

# How long the keys and bindings of a person the provider refused are kept (enterprise spec §4.2).
SUSPENSION_KEEP_S: Final[int] = 30 * 86400

# A session's person `u` the company provider suspended is refused while the mark stands; a local
# admin's password sign-in, and so the sessions it opens, stay (enterprise spec §4.2, ruling 7).
NOT_SUSPENDED: Final[str] = (
    f" AND (u.role = '{ROLE_ADMIN}' OR u.user_id NOT IN (SELECT user_id FROM provider_suspensions))"
)


class AccountsStore:
    """The accounts of one primary node."""

    _hasher: PasswordHasher = PasswordHasher()

    def __init__(
        self,
        path: Path | None = None,
        primary_name: str | None = None,
        audit_sink: Callable[[str], Any] | None = None,
        *,
        throttle_clock: Callable[[], float] | None = None,
    ) -> None:
        """Opens (creating it, mode 0600) the store.

        Args:
            path: The SQLite file; defaults to `default_path()`.
            primary_name: The node's name for messages; defaults to the host name.
            audit_sink: Receives each audit line, and returns False when it could not keep it;
                defaults to the journal.
            throttle_clock: Wall-clock seconds for password throttling; defaults to system time.

        Raises:
            AccountsError: When this node's accounts are aside for a change of its cluster.
        """
        from dreamference.accounts.accounts_cutover import AccountsCutover
        from dreamference.accounts.primary_writer import PrimaryWriter

        self.path = path or self.default_path()
        if PrimaryWriter.local_store(self.path) and (refusal := PrimaryWriter.refusal()):
            raise AccountsError(refusal)
        if self.path == self.default_path() and not self.path.exists():
            self._refuse_while_aside()
        self.primary_name = primary_name or socket.gethostname()
        self.audit_sink: Callable[[str], Any] = audit_sink or self._journal
        self._throttle_clock = throttle_clock or (lambda: time.time())
        self.policy = AccountsPasswordPolicy(self)
        self.path.parent.mkdir(parents=True, exist_ok=True)
        fd = os.open(self.path, os.O_CREAT | os.O_RDWR, STORE_MODE)
        os.close(fd)
        self.path.chmod(STORE_MODE)
        # The accounts service may open the store on one thread and serve on another; it serves one
        # request at a time, so the connection is never used by two threads at once.
        self.db = sqlite3.connect(self.path, check_same_thread=False)
        self.db.row_factory = sqlite3.Row
        AccountsCutover.admit(self.db)
        AccountsCutover.fence(self)  # `people` and the view `users`
        self.db.executescript(SCHEMA)
        self._migrate_devices()
        self.db.commit()
        self._migrate_pairing_audit()
        self._migrate_session_reasons()
        AccountsCutover.finish(self)
        # Made before the first request, so an unknown name never pays for the generation.
        self._dummy = self._hasher.hash(secrets.token_urlsafe(24))

    def _migrate_devices(self) -> None:
        """Adds `browser_devices.last_use` to an older table; its rows count as used now."""
        columns = {row[1] for row in self.db.execute("PRAGMA table_info(browser_devices)")}
        if DEVICE_USE_COLUMN not in columns:
            self.db.execute(
                "ALTER TABLE browser_devices ADD COLUMN last_use REAL NOT NULL DEFAULT 0"
            )
            self.db.execute("UPDATE browser_devices SET last_use = ?", (time.time(),))

    def _migrate_pairing_audit(self) -> None:
        """Marks pending approvals in the older queue as possible redeliveries."""
        query = "SELECT 1 FROM pragma_table_info('pairing_audit_due') WHERE name = 'tried'"
        if self.db.execute(query).fetchone() is not None:
            return
        with self.db:
            self.db.execute("BEGIN IMMEDIATE")
            if self.db.execute(query).fetchone() is None:
                self.db.execute(
                    "ALTER TABLE pairing_audit_due ADD COLUMN tried INTEGER NOT NULL DEFAULT 1"
                )

    def _migrate_session_reasons(self) -> None:
        """Adds an optional reason without changing the layout an old writer uses."""
        query = "SELECT 1 FROM pragma_table_info('tokens') WHERE name = 'end_reason'"
        if self.db.execute(query).fetchone() is None:
            with self.db:
                self.db.execute("BEGIN IMMEDIATE")
                if self.db.execute(query).fetchone() is None:
                    self.db.execute(
                        "ALTER TABLE tokens ADD COLUMN end_reason TEXT"
                        " CHECK (end_reason IN ('reset', 'signed_out', 'removed', 'replaced'))"
                    )
        # Forced revocations elsewhere in the service (e.g. refresh reuse) replace the
        # credential. Only this release's connections can label events they initiated.
        self.db.execute(
            "CREATE TEMP TRIGGER record_forced_session_end AFTER UPDATE OF revoked ON main.tokens"
            " WHEN OLD.revoked IS NULL AND NEW.revoked IS NOT NULL AND NEW.end_reason IS NULL"
            " BEGIN UPDATE tokens SET end_reason = 'replaced' WHERE rowid = NEW.rowid; END"
        )

    @staticmethod
    def _refuse_while_aside() -> None:
        """Makes no empty accounts in the place of those that a stopped `node join` moved."""
        from dreamference.node.cluster_archive import ClusterArchive
        from dreamference.node.cluster_archive_error import ClusterArchiveError

        try:
            aside = ClusterArchive.open_archive()
        except ClusterArchiveError as error:
            raise AccountsError(f"the accounts may be in an archive: {error}") from error
        if aside is not None:
            raise AccountsError(
                f"this node's accounts are in {aside} until the change of its cluster has ended;"
                " run the ragon-admin command that was stopped again"
            )

    @classmethod
    def default_path(cls) -> Path:
        """Returns the store's path under the node's state directory.

        Returns:
            Path: `~/.local/share/dreamference/accounts/accounts.db`.
        """
        return Path.home() / ".local" / "share" / "dreamference" / "accounts" / "accounts.db"

    @staticmethod
    def _journal(line: str) -> bool:
        """Writes one audit line to the journal through `logger`; a missing tool is not an error.

        Returns:
            bool: Whether `logger` took the line.
        """
        with contextlib.suppress(OSError, subprocess.SubprocessError):
            command = ["logger", "-t", AUDIT_TAG, line]
            return subprocess.run(command, check=False, timeout=5).returncode == 0
        return False

    @staticmethod
    def _hash(value: str) -> str:
        return hashlib.sha256(value.encode()).hexdigest()

    def audit(self, event: str, username: str, client: str, result: str) -> None:
        """Emits one audit line: username, event, client kind, result. Never a secret.

        Args:
            event: What happened (signin, create, reset, revoke, failure, pairing, ...).
            username: The account concerned.
            client: The client kind (cli, ragon, web, ...).
            result: ok or the failure kind.
        """
        self.audit_kept(event, username, client, result)

    def audit_kept(self, event: str, username: str, client: str, result: str) -> bool:
        """Emits one audit line as `audit` does, for a caller that sends a lost line again.

        Returns:
            bool: False when the line could not be written.
        """
        clean = lambda text: re.sub(r"\s+", "_", str(text))  # noqa: E731
        kept = self.audit_sink(
            f"user={clean(username)} event={clean(event)} client={clean(client)} result={clean(result)}"
        )
        return kept is not False

    @classmethod
    def check_username(cls, name: str) -> None:
        """Raises AccountsError unless the name is 1-32 characters of A-Za-z0-9._-."""
        if not USERNAME_PATTERN.match(name):
            raise AccountsError(
                "A username is 1 to 32 characters using A-Z and a-z, digits, '.', '_' and '-'."
            )

    @classmethod
    def check_password(cls, password: str) -> None:
        """Raises AccountsError when the password is empty or longer than 256 characters."""
        if not password:
            raise AccountsError(EMPTY_PASSWORD_REFUSED)
        if len(password) > MAX_PASSWORD_LENGTH:
            raise AccountsError(f"A password is at most {MAX_PASSWORD_LENGTH} characters.")

    def _row(self, name: str) -> sqlite3.Row:
        row = self.db.execute(
            "SELECT * FROM users WHERE username_lower = ? AND removed IS NULL", (name.lower(),)
        ).fetchone()
        if row is None:
            raise AccountsError(f"No user named {name}.")
        return row

    def _has_account(self, name: str) -> bool:
        taken = "SELECT 1 FROM users WHERE username_lower = ? AND removed IS NULL"
        return self.db.execute(taken, (name.lower(),)).fetchone() is not None

    def _admins(self) -> int:
        return self.db.execute(
            "SELECT COUNT(*) FROM users WHERE role = ? AND removed IS NULL", (ROLE_ADMIN,)
        ).fetchone()[0]

    def first_account_open(self) -> bool:
        """Whether the next account made here would be the node's first admin (no admin yet).

        Service accounts do not count: a node `node migrate` prepared still has its first account
        to make (specs/DREAMFERENCE_AUTH.md §8.6).
        """
        return self._admins() == 0

    @staticmethod
    def _public(row: sqlite3.Row) -> dict[str, Any]:
        return {
            "user_id": row["user_id"],
            "username": row["username"],
            "role": row["role"],
            "service": bool(row["service"]),
            "must_change": bool(row["must_change"]),
            "has_password": row["password_hash"] != NO_PASSWORD_HASH,
            "created": row["created"],
        }

    def create_user(self, name: str, password: str, service: bool = False) -> dict[str, Any]:
        """Creates a user. The first account that is not a service account becomes admin.

        Args:
            name: The username (case-insensitively unique).
            password: 1-256 characters; a service account's is random.
            service: True for a node's service account.

        Returns:
            dict[str, Any]: The new user (no hash).

        Raises:
            AccountsError: On a bad name or password, or a name already taken.
        """
        self.check_username(name)
        if password or not service:
            self.check_password(password)
        if not service:
            self.policy.require(password, name)
        if self._has_account(name):
            raise AccountsError(f"{name} already exists.")
        has_admin = self._admins() > 0
        role = ROLE_ADMIN if not service and not has_admin else ROLE_USER
        user_id = self._insert_user(name, self._hasher.hash(password), role, service=service)
        self.db.commit()
        self.policy.after_new_password(user_id)
        self.audit("create", name, "admin", "ok")
        return self._public(self._row(name))

    def _insert_user(self, name: str, password_hash: str, role: str, *, service: bool) -> str:
        user_id = uuid.uuid4().hex
        self.db.execute(
            "INSERT INTO people (user_id, username, username_lower, password_hash, role, service,"
            " must_change, created) VALUES (?, ?, ?, ?, ?, ?, 0, ?)",
            (
                user_id,
                name,
                name.lower(),
                password_hash,
                role,
                int(service),
                time.time(),
            ),
        )
        return user_id

    def has_empty_password(self, row: sqlite3.Row) -> bool:
        """Whether the account's password is the empty one."""
        try:
            self._hasher.verify(row["password_hash"], "")
        except (VerificationError, InvalidHashError):
            return False
        return True

    def verify_password(
        self, name: str, password: str, client: str = "cli", *, may_set: bool = False
    ) -> dict[str, Any] | None:
        """Checks a password sign-in; a service account is refused here.

        The empty password never signs in: with `may_set` an account that still has it is
        flagged must-change and returned (the caller then asks for a new password, as after a
        reset); without it the check fails. While company sign-in is on, a below-policy password
        is flagged and a local admin's must be changed first
        (specs/DREAMFERENCE_ENTERPRISE_AUTH.md §6.3).

        Args:
            name: The username (any case).
            password: The password typed.
            client: The client kind, for the audit line.
            may_set: The caller answers a must-change account with the new-password step.

        Returns:
            dict[str, Any] | None: The user, or None when the sign-in fails.
        """
        user = self._checked_password(name, password, may_set=may_set)
        self.db.commit()
        self.audit("signin", name, client, "ok" if user else "invalid_grant")
        return user

    def _checked_password(
        self, name: str, password: str, *, may_set: bool = False
    ) -> dict[str, Any] | None:
        """Verifies the password before the caller audits the final outcome."""
        row = self.db.execute(
            "SELECT * FROM users WHERE username_lower = ? AND removed IS NULL", (name.lower(),)
        ).fetchone()
        if row is None or row["service"]:
            # The same hashing work as a human account, so the time does not name the usernames.
            with contextlib.suppress(VerificationError, InvalidHashError):
                self._hasher.verify(self._dummy_hash(), password)
            return None
        try:
            self._hasher.verify(row["password_hash"], password)
        except (VerificationError, InvalidHashError):
            return None
        if not password:
            if not may_set:
                return None
            return {**self._public(row), "must_change": True}
        if self.policy.active() and self.policy.signed_in(row, password):
            row = self._row(name)
        return self._public(row)

    def _dummy_hash(self) -> str:
        """The fixed hash of a random secret, made at start, for the missing-user timing path."""
        return self._dummy

    def password_state(self, name: str, password: str) -> str:
        """Checks a typed password for a step-up, without a sign-in audit line.

        Args:
            name: The username.
            password: The password typed again.

        Returns:
            str: `none` when the account has no password credential, `empty` when its password is
                the empty one (a step-up then proves nothing, so even a typed empty string is not
                accepted), `ok` when it matches, otherwise `wrong`.
        """
        row = self.db.execute(
            "SELECT password_hash, service FROM users WHERE username_lower = ? AND removed IS NULL",
            (name.lower(),),
        ).fetchone()
        if row is None or row["service"]:
            return PASSWORD_WRONG
        if row["password_hash"] == NO_PASSWORD_HASH:
            return PASSWORD_NONE
        try:
            self._hasher.verify(row["password_hash"], "")
            return PASSWORD_EMPTY
        except (VerificationError, InvalidHashError):
            pass
        try:
            self._hasher.verify(row["password_hash"], password)
        except (VerificationError, InvalidHashError):
            return PASSWORD_WRONG
        return PASSWORD_OK

    def set_password(
        self,
        name: str,
        password: str,
        *,
        empty_user_id: str | None = None,
        session_reason: SessionEndReason = "replaced",
    ) -> None:
        """Sets a new password, clears the must-change flag and ends the internet sessions (PW-31).

        Args:
            name: The user.
            password: The replacement password.
            empty_user_id: When replacing a legacy empty password, the account that proved it.
            session_reason: Why the existing internet sessions end with this password change.

        Raises:
            AccountsError: Also for an account with no password credential: only
                `reset_password(..., first=True)` gives one.
        """
        self.check_password(password)
        row = self._row(name)
        if row["password_hash"] == NO_PASSWORD_HASH:
            raise AccountsError(NO_CREDENTIAL.format(name=row["username"]))
        if empty_user_id is not None and (
            row["user_id"] != empty_user_id or not self.has_empty_password(row)
        ):
            raise AccountsError(ACCOUNT_CHANGED)
        self.policy.require(password, row["username"])
        new_hash = self._hasher.hash(password)
        with self.db:
            changed = self.db.execute(
                "UPDATE people SET password_hash = ?, must_change = 0"
                " WHERE user_id = ? AND removed IS NULL AND password_hash = ?",
                (new_hash, row["user_id"], row["password_hash"]),
            )
            if changed.rowcount != 1:
                raise AccountsError(ACCOUNT_CHANGED)
            self.db.execute(
                "UPDATE tokens SET revoked = ?, end_reason = ?"
                " WHERE user_id = ? AND revoked IS NULL AND machine = ?",
                (time.time(), session_reason, row["user_id"], PUBLIC_WEB_MACHINE),
            )
        self.policy.after_new_password(row["user_id"])
        self.audit("password", row["username"], "user", "ok")

    def reset_password(self, name: str, first: bool = False) -> str:
        """Sets a random one-time password, requires a change, revokes the refresh tokens.

        Args:
            name: The user.
            first: Also for an account with no password credential (the audited temporary
                password, which the second step guards).

        Returns:
            str: The one-time password, returned once and kept nowhere.
        """
        row = self._row(name)
        if row["password_hash"] == NO_PASSWORD_HASH and not first:
            raise AccountsError(NO_CREDENTIAL.format(name=row["username"]))
        one_time = secrets.token_urlsafe(12)
        self.db.execute(
            "UPDATE people SET password_hash = ?, must_change = 1 WHERE user_id = ?",
            (self._hasher.hash(one_time), row["user_id"]),
        )
        self.db.execute(
            "UPDATE tokens SET revoked = ?, end_reason = 'reset'"
            " WHERE user_id = ? AND revoked IS NULL",
            (time.time(), row["user_id"]),
        )
        self.db.commit()
        self.policy.after_new_password(row["user_id"])
        self.audit("reset", row["username"], "admin", "ok")
        return one_time

    def remove_user(self, name: str) -> None:
        """Removes a user and revokes tokens and keys, deleting bindings and pairing codes.

        Raises:
            AccountsError: When the user is the last admin.
        """
        row = self._row(name)
        if row["role"] == ROLE_ADMIN and self._admins() <= 1:
            raise AccountsError(f"{row['username']} is the last admin of {self.primary_name}.")
        now = time.time()
        uid = row["user_id"]
        self.db.execute("UPDATE people SET removed = ? WHERE user_id = ?", (now, uid))
        self.db.execute(
            "UPDATE tokens SET revoked = ?, end_reason = 'removed'"
            " WHERE user_id = ? AND revoked IS NULL",
            (now, uid),
        )
        self.db.execute(
            "UPDATE keys SET revoked = ? WHERE user_id = ? AND revoked IS NULL", (now, uid)
        )
        self.db.execute("DELETE FROM bindings WHERE user_id = ?", (uid,))
        self.db.execute("DELETE FROM pairing_codes WHERE user_id = ?", (uid,))
        self.db.commit()
        self.audit("remove", row["username"], "admin", "ok")

    def set_role(self, name: str, role: str) -> None:
        """Promotes or demotes a user; the last admin cannot be demoted.

        Raises:
            AccountsError: When demoting the last admin.
        """
        row = self._row(name)
        if role == ROLE_ADMIN and row["password_hash"] == NO_PASSWORD_HASH:
            raise AccountsError(NO_CREDENTIAL.format(name=row["username"]))
        if role == ROLE_ADMIN and row["role"] != ROLE_ADMIN:
            self.policy.require_admin_ready(row)
        if role != ROLE_ADMIN and row["role"] == ROLE_ADMIN and self._admins() <= 1:
            raise AccountsError(f"{row['username']} is the last admin of {self.primary_name}.")
        self.db.execute("UPDATE people SET role = ? WHERE user_id = ?", (role, row["user_id"]))
        self.db.commit()
        self.audit("role", row["username"], "admin", role)

    def issue_refresh_token(
        self, name: str, client_id: str, machine: str, *, expected_user_id: str | None = None
    ) -> str:
        """Mints a refresh token (32 random bytes, base64url), stored as SHA-256.

        Returns:
            str: The token, shown once.
        """
        row = self._row(name)
        if expected_user_id is not None and expected_user_id != row["user_id"]:
            raise AccountsError(ACCOUNT_CHANGED)
        token = base64.urlsafe_b64encode(secrets.token_bytes(32)).decode().rstrip("=")
        self.db.execute(
            "INSERT INTO tokens (token_hash, user_id, client_id, machine, created) VALUES (?, ?, ?, ?, ?)",
            (self._hash(token), row["user_id"], client_id, machine, time.time()),
        )
        self.db.commit()
        return token

    def refresh_token_valid(self, token: str) -> bool:
        """Returns True when the token is stored, not revoked, and its user may use a session."""
        row = self.db.execute(
            "SELECT t.revoked, u.removed FROM tokens t JOIN users u ON u.user_id = t.user_id"
            " WHERE t.token_hash = ?" + NOT_SUSPENDED,
            (self._hash(token),),
        ).fetchone()
        return row is not None and row["revoked"] is None and row["removed"] is None

    def open_session(
        self, name: str, client_id: str, machine: str, *, expected_user_id: str | None = None
    ) -> tuple[str, int]:
        """Mints a refresh token like `issue_refresh_token` and names its session.

        Args:
            name: The user.
            client_id: The grant's client.
            machine: The machine name the client gave.
            expected_user_id: The account that authenticated, when the caller can name it.

        Returns:
            tuple[str, int]: The token (shown once) and the session id.
        """
        token = self.issue_refresh_token(
            name, client_id, machine, expected_user_id=expected_user_id
        )
        row = self.db.execute(
            "SELECT rowid FROM tokens WHERE token_hash = ?", (self._hash(token),)
        ).fetchone()
        return token, int(row[0])

    @staticmethod
    def loopback_source(source: str) -> bool:
        """Whether a source string is the node itself (`local`, 127.0.0.0/8 or ::1)."""
        if source == LOCAL_SOURCE:
            return True
        try:
            return ipaddress.ip_address(source.strip("[]")).is_loopback
        except ValueError:
            return False

    def _global_wait(self, account: str, now: float) -> int:
        """Seconds until an account's non-loopback failures drop to the limit; 0 when under."""
        times = [
            row[0]
            for row in self.db.execute(
                "SELECT at FROM browser_password_failures WHERE account = ? AND at > ? ORDER BY at",
                (account, now - PASSWORD_GLOBAL_WINDOW_S),
            )
        ]
        if len(times) <= PASSWORD_GLOBAL_FAILURES:
            return 0
        return math.ceil(
            times[len(times) - PASSWORD_GLOBAL_FAILURES - 1] + PASSWORD_GLOBAL_WINDOW_S - now
        )

    def shared_password_lock(self, username: str) -> int:
        """Whole seconds left on the longest active remote address or hourly lock."""
        now = self._throttle_clock()
        account = username.lower()
        addresses = self.db.execute(
            "SELECT source, until FROM browser_password_attempts"
            " WHERE account = ? AND failures = 0 AND until > ?",
            (account, now),
        )
        return max(
            self._global_wait(account, now),
            max(
                (
                    math.ceil(until - now)
                    for source, until in addresses
                    if not self.loopback_source(source)
                ),
                default=0,
            ),
        )

    def browser_password(
        self, username: str, password: str, source: str
    ) -> tuple[dict[str, Any] | None, int]:
        """Checks a browser password with the pre-switch loopback behavior."""
        return self.password_sign_in(username, password, source, shared=False)

    def password_sign_in(
        self, username: str, password: str, source: str, *, shared: bool
    ) -> tuple[dict[str, Any] | None, int]:
        """Checks a password and updates both limits in one database transaction.

        An address gets growing delays for an account and a 15-minute lock after ten
        failures. Over 50 remote failures for one account in an hour block all its remote
        sources until the count drops to 50. With the shared throttle, loopback neither
        reads nor writes the counters. The caller audits the sign-in outcome.
        """
        remote = not self.loopback_source(source)
        if shared and not remote:
            with self.db:
                return self._checked_password(username, password, may_set=True), 0

        now = self._throttle_clock()
        account = username.lower()
        with self.db:
            self.db.execute("BEGIN IMMEDIATE")
            self.db.execute("DELETE FROM browser_password_attempts WHERE until < ?", (now - 86400,))
            self.db.execute(
                "DELETE FROM browser_password_failures WHERE at <= ?",
                (now - PASSWORD_GLOBAL_WINDOW_S,),
            )
            row = self.db.execute(
                "SELECT failures, until FROM browser_password_attempts WHERE account = ? AND source = ?",
                (account, source),
            ).fetchone()
            address_wait = math.ceil(row["until"] - now) if row else 0
            if address_wait > 0 and not shared:
                return None, address_wait
            # While the account's shared lock holds, no remote password is checked at all, so the
            # lock bounds the guesses across every address; the owner's recovery path is a local
            # sign-in (loopback is never locked). An empty password sets a first password only
            # from this machine: remotely it proves nothing about who is typing.
            locked = self._global_wait(account, now) if remote else 0
            wait = max(address_wait, locked)
            if wait > 0:
                return None, wait
            user = self._checked_password(username, password, may_set=not remote)
            if user:
                self.db.execute(
                    "DELETE FROM browser_password_attempts WHERE account = ? AND source = ?",
                    (account, source),
                )
                return user, 0
            failures = (row["failures"] if row else 0) + 1
            delay = PASSWORD_BLOCK_S if failures == PASSWORD_FAILURES else 2 ** (failures - 1)
            self.db.execute(
                "INSERT OR REPLACE INTO browser_password_attempts VALUES (?, ?, ?, ?)",
                (account, source, failures % PASSWORD_FAILURES, self._throttle_clock() + delay),
            )
            if remote:
                self.db.execute(
                    "INSERT INTO browser_password_failures VALUES (?, ?)", (account, now)
                )
                if shared:
                    delay = max(delay, self._global_wait(account, now))
            return None, delay

    def remember_browser(self, session_id: int, user_id: str) -> str:
        """Binds an opaque browser cookie to the account session that lists this device."""
        cookie = secrets.token_urlsafe(32)
        with self.db:
            self.db.execute(
                "INSERT INTO browser_devices VALUES (?, ?, ?, ?)",
                (self._hash(cookie), session_id, user_id, time.time()),
            )
        return cookie

    def browser_account(self, cookie: str, *, revoke: bool = False) -> str | None:
        """Returns the bound account while the session is live and the device used in 30 days.

        A valid use renews the device; the use is written at most once a minute.
        """
        now = time.time()
        row = self.db.execute(
            "SELECT d.user_id, d.session_id, d.last_use FROM browser_devices d JOIN tokens t"
            " ON t.rowid = d.session_id AND t.user_id = d.user_id JOIN users u"
            " ON u.user_id = t.user_id WHERE d.cookie_hash = ? AND t.revoked IS NULL"
            " AND u.removed IS NULL AND d.last_use > ?" + NOT_SUSPENDED,
            (self._hash(cookie), now - DEVICE_LIFE_S),
        ).fetchone()
        if row is None:
            return None
        if revoke:
            self.revoke_sessions(row["user_id"], row["session_id"], reason="signed_out")
        elif now - row["last_use"] >= DEVICE_TOUCH_S:
            with self.db:
                self.db.execute(
                    "UPDATE browser_devices SET last_use = ? WHERE cookie_hash = ?",
                    (now, self._hash(cookie)),
                )
        return str(row["user_id"])

    def session_for_refresh(self, token: str) -> dict[str, Any] | None:
        """Finds the live session of a refresh token and records its use.

        Args:
            token: The refresh token.

        Returns:
            dict[str, Any] | None: `session_id`, `client_id`, `machine` and `user` (as
                `_public`), or None when the token is unknown, revoked or its user removed.
        """
        row = self.db.execute(
            "SELECT t.rowid AS session_id, t.client_id, t.machine, u.* FROM tokens t"
            " JOIN users u ON u.user_id = t.user_id"
            " WHERE t.token_hash = ? AND t.revoked IS NULL AND u.removed IS NULL" + NOT_SUSPENDED,
            (self._hash(token),),
        ).fetchone()
        if row is None:
            return None
        self.db.execute(
            "UPDATE tokens SET last_use = ? WHERE rowid = ?", (time.time(), row["session_id"])
        )
        self.db.commit()
        return {
            "session_id": int(row["session_id"]),
            "client_id": row["client_id"],
            "machine": row["machine"],
            "user": self._public(row),
        }

    def session_alive(self, session_id: int, user_id: str) -> bool:
        """Returns True when the session is the user's, not revoked, and the user may use it."""
        row = self.db.execute(
            "SELECT 1 FROM tokens t JOIN users u ON u.user_id = t.user_id WHERE t.rowid = ?"
            " AND t.user_id = ? AND t.revoked IS NULL AND u.removed IS NULL" + NOT_SUSPENDED,
            (session_id, user_id),
        ).fetchone()
        return row is not None

    @classmethod
    def suspension_over(cls, since: float, now: float) -> bool:
        """Whether a suspension's keys and bindings are lost for good; at 30 days exactly not yet."""
        return now - since > SUSPENSION_KEEP_S

    def provider_suspended_since(self, user_id: str) -> float | None:
        """When the provider's refusal suspended this account, or None."""
        row = self.db.execute(
            "SELECT since FROM provider_suspensions WHERE user_id = ?", (user_id,)
        ).fetchone()
        return None if row is None else row["since"]

    def provider_suspended(self, user_id: str) -> bool:
        """Whether the company provider's refusal suspends this account now (enterprise §4.2)."""
        row = self.db.execute(
            "SELECT 1 FROM provider_suspensions WHERE user_id = ?", (user_id,)
        ).fetchone()
        return row is not None

    def user_by_name(self, name: str) -> dict[str, Any]:
        """Returns the live user of this name (as `_public`); raises AccountsError when none."""
        return self._public(self._row(name))

    def require_new_password(self, name: str) -> None:
        """Marks the user's password as one the next sign-in must replace."""
        self.db.execute(
            "UPDATE people SET must_change = 1 WHERE user_id = ?", (self._row(name)["user_id"],)
        )
        self.db.commit()

    def user_by_id(self, user_id: str) -> dict[str, Any] | None:
        """Returns the live user with this id (as `_public`), or None."""
        return self._active_user(self.db, user_id)

    @classmethod
    def _active_user(cls, db: sqlite3.Connection, user_id: str) -> dict[str, Any] | None:
        """Read a live account using an existing row-factory connection, including a read-only one."""
        row = db.execute(
            "SELECT * FROM users WHERE user_id = ? AND removed IS NULL", (user_id,)
        ).fetchone()
        return None if row is None else cls._public(row)

    @staticmethod
    @contextmanager
    def reading(path: Path, timeout: float = 5.0) -> Iterator[sqlite3.Connection]:
        """A read-only connection to a store of any release, which changes and migrates nothing."""
        from dreamference.accounts.accounts_cutover import AccountsCutover

        where = f"{path.resolve().as_uri()}?mode=ro"
        with closing(sqlite3.connect(where, uri=True, timeout=timeout)) as db:
            AccountsCutover.admit(db)
            yield db

    @classmethod
    def read_active_user(cls, path: Path, user_id: str) -> dict[str, Any] | None:
        """Look up a live account without creating, migrating or changing the store."""
        with cls.reading(path) as db:
            db.row_factory = sqlite3.Row
            return cls._active_user(db, user_id)

    def live_people(self) -> dict[str, str]:
        """Every live person's account, ID to username; the nodes' service accounts are no people."""
        return self._live_people(self.db)

    @classmethod
    def read_live_people(cls, path: Path) -> dict[str, str]:
        """`live_people` without creating, migrating or changing the store."""
        with cls.reading(path) as db:
            return cls._live_people(db)

    @staticmethod
    def _live_people(db: sqlite3.Connection) -> dict[str, str]:
        rows = db.execute(
            "SELECT user_id, username FROM users WHERE removed IS NULL AND NOT service"
        )
        return {row[0]: row[1] for row in rows}

    def sessions(self, user_id: str) -> list[dict[str, Any]]:
        """Lists the user's live sessions: id, client, machine, creation and last use."""
        rows = self.db.execute(
            "SELECT rowid AS id, client_id, machine, created, last_use FROM tokens"
            " WHERE user_id = ? AND revoked IS NULL ORDER BY rowid",
            (user_id,),
        ).fetchall()
        return [dict(row) for row in rows]

    def keys(self, user_id: str) -> list[dict[str, Any]]:
        """Lists the user's live API keys: name, creation and last use (never the hash)."""
        rows = self.db.execute(
            "SELECT key_name AS name, created, last_use FROM keys"
            " WHERE user_id = ? AND revoked IS NULL"
            " AND key_hash NOT IN (SELECT key_hash FROM admin_key_expiry) ORDER BY created, rowid",
            (user_id,),
        ).fetchall()
        return [dict(row) for row in rows]

    def key_references(self, user_id: str) -> dict[str, str]:
        """The reference of each of the user's live API keys, by the key's name."""
        rows = self.db.execute(
            "SELECT k.key_name, r.key_ref FROM keys k JOIN key_references r USING (key_hash)"
            " WHERE k.user_id = ? AND k.revoked IS NULL",
            (user_id,),
        ).fetchall()
        return {row["key_name"]: row["key_ref"] for row in rows}

    def regular_key_inventory(self) -> list[dict[str, Any]]:
        """Returns live regular-key metadata across the authoritative primary's accounts.

        The Admin caller must authorize the request and resolve the authoritative primary before
        opening this store. The opaque key reference is a selector.

        Returns:
            list[dict[str, Any]]: Account id, username, key reference, name and last use.

        Raises:
            AccountsError: When the store cannot be read or an account id cannot be represented.
        """
        try:
            rows = self.db.execute(
                REGULAR_KEY_METADATA + " ORDER BY u.username_lower, k.created, r.key_ref"
            ).fetchall()
        except sqlite3.Error:
            raise AccountsError(KEY_STORE_UNAVAILABLE) from None
        return [self._regular_key_metadata(row) for row in rows]

    @staticmethod
    def _selectable_account_id(user_id: object) -> bool:
        # Locally created account ids use UUID.hex. Imports retain their original spelling.
        return isinstance(user_id, str) and re.fullmatch(r"[0-9a-f]{32}", user_id) is not None

    @classmethod
    def _regular_key_metadata(cls, row: sqlite3.Row) -> dict[str, Any]:
        if not cls._selectable_account_id(row["user_id"]):
            raise AccountsError(KEY_STORE_UNAVAILABLE)
        metadata = dict(row)
        # A caller can use a credential or hash as a display name.
        metadata["name"] = KEY_SECRET_IN_LABEL.sub("[redacted]", metadata["name"])
        return metadata

    def _revoke_regular_key(self, user_id: str, key_ref: str) -> dict[str, Any]:
        # The lifecycle holds a write transaction through the revoke and notice.
        if not self._selectable_account_id(user_id):
            raise AccountsError(KEY_UNAVAILABLE)
        if not isinstance(key_ref, str) or not KEY_REFERENCE.fullmatch(key_ref):
            raise AccountsError(KEY_UNAVAILABLE)
        row = self.db.execute(
            REGULAR_KEY_METADATA + " AND u.user_id = ? AND r.key_ref = ?", (user_id, key_ref)
        ).fetchone()
        if row is None:
            raise AccountsError(KEY_UNAVAILABLE)
        cursor = self.db.execute(
            "UPDATE keys SET revoked = ? WHERE user_id = ? AND revoked IS NULL"
            " AND key_hash = (SELECT key_hash FROM key_references WHERE key_ref = ?)",
            (time.time(), user_id, key_ref),
        )
        if cursor.rowcount != 1:
            raise AccountsError(KEY_UNAVAILABLE)
        return self._regular_key_metadata(row)

    def session_end_reason(self, token: str, *, rotating: bool = False) -> str | None:
        """Reads the reason for an ended refresh credential without recording a use.

        A live credential, a spent predecessor and an end made by an old writer have no
        reportable reason. The OAuth caller can also resolve its outstanding legacy offer.
        """
        digest = self._hash(token)
        match = "token_hash = ?"
        params: tuple[str, ...] = (digest,)
        if rotating:
            match += " OR rowid IN (SELECT session_id FROM refresh_chain WHERE offer_hash = ?)"
            params += (digest,)
        row = self.db.execute(
            f"SELECT end_reason FROM tokens WHERE revoked IS NOT NULL AND ({match})", params
        ).fetchone()
        return str(row[0]) if row is not None and row[0] is not None else None

    def revoke_refresh_token(self, token: str, *, rotating: bool = False) -> bool:
        """Signs out a refresh credential; OAuth also accepts offers and spent predecessors.

        Returns:
            bool: True when a live session was revoked; an unknown token is not an error.
        """
        digest = self._hash(token)
        match = "token_hash = ?"
        params: tuple[float | str, ...] = (time.time(), digest)
        if rotating:
            match += (
                " OR rowid IN (SELECT session_id FROM refresh_chain WHERE offer_hash = ?)"
                " OR rowid IN (SELECT session_id FROM refresh_used WHERE token_hash = ?)"
            )
            params += (digest, digest)
        cursor = self.db.execute(
            f"UPDATE tokens SET revoked = ?, end_reason = 'signed_out'"
            f" WHERE revoked IS NULL AND ({match})",
            params,
        )
        self.db.commit()
        return cursor.rowcount > 0

    def revoke_sessions(
        self, user_id: str, session_id: int | None = None, *, reason: SessionEndReason = "replaced"
    ) -> int:
        """Revokes one of the user's sessions, or all of them.

        Args:
            user_id: The user.
            session_id: One session, or None for every session.
            reason: Why the caller ended these sessions.

        Returns:
            int: How many sessions were revoked.
        """
        query = (
            "UPDATE tokens SET revoked = ?, end_reason = ? WHERE user_id = ? AND revoked IS NULL"
        )
        params: tuple[Any, ...] = (time.time(), reason, user_id)
        if session_id is not None:
            query += " AND rowid = ?"
            params += (session_id,)
        cursor = self.db.execute(query, params)
        self.db.commit()
        return cursor.rowcount

    def mint_key(self, name: str, key_name: str = "default", client: str = "admin") -> str:
        """Mints an API key `sk-ragon-<32 random bytes, base64url>`; only its SHA-256 is stored.

        Raises:
            AccountsError: When the user already has a live key of that name.
        """
        row = self._row(name)
        with self.db:
            key = self._insert_plain_key(row, key_name)
        self.audit("key", row["username"], client, "ok")
        return key

    def _insert_plain_key(self, user: sqlite3.Row, name: str) -> str:
        key = self._insert_key(user, name, time.time())
        self.db.execute("INSERT INTO non_binding_keys (key_hash) VALUES (?)", (self._hash(key),))
        return key

    def _insert_key(self, user: sqlite3.Row, name: str, now: float) -> str:
        key = KEY_PREFIX + base64.urlsafe_b64encode(secrets.token_bytes(32)).decode().rstrip("=")
        cursor = self.db.execute(
            "INSERT OR IGNORE INTO keys (key_hash, user_id, key_name, created) VALUES (?, ?, ?, ?)",
            (self._hash(key), user["user_id"], name, now),
        )
        if cursor.rowcount == 0:
            raise AccountsError(f"{user['username']} already has a key named {name}.")
        return key

    def mint_admin_key(self, user_id: str, session_id: int, name: str, life: int) -> str:
        """Mints an admin-only key and records its expiry in the same transaction.

        Raises:
            AccountsError: When the caller lost their admin session or the name is taken.
        """
        if not 0 < life <= MAX_ADMIN_KEY_LIFE:
            raise AccountsError("An admin key expires in at most 90 days.")
        with self.db:
            # Serialize against CLI role changes and removal, including the session check.
            self.db.execute("BEGIN IMMEDIATE")
            row = self.db.execute(
                "SELECT * FROM users WHERE user_id = ? AND role = ? AND service = 0"
                " AND removed IS NULL",
                (user_id, ROLE_ADMIN),
            ).fetchone()
            if row is None or not self.session_alive(session_id, user_id):
                raise AccountsError("An active admin session is required.")
            now = time.time()
            key = self._insert_key(row, name, now)
            self.db.execute(
                "INSERT INTO admin_key_expiry (key_hash, expires) VALUES (?, ?)",
                (self._hash(key), now + life),
            )
        self.audit("key", row["username"], "admin-api", "ok")
        return key

    def admin_key_hashes(self, user_id: str) -> list[str]:
        """Returns the hashes of the user's live scoped keys for Admin rule reconciliation."""
        rows = self.db.execute(
            "SELECT k.key_hash FROM keys k JOIN admin_key_expiry a USING (key_hash)"
            " WHERE k.user_id = ? AND k.revoked IS NULL AND a.expires > ?",
            (user_id, time.time()),
        )
        return [row["key_hash"] for row in rows]

    def revoke_admin_key(self, user_id: str, key_hash: str) -> bool:
        """Revokes the exact scoped key, leaving ordinary and replacement keys alone."""
        with self.db:
            cursor = self.db.execute(
                "UPDATE keys SET revoked = ? WHERE user_id = ? AND key_hash = ? AND revoked IS NULL"
                " AND key_hash IN (SELECT key_hash FROM admin_key_expiry)",
                (time.time(), user_id, key_hash),
            )
        return cursor.rowcount > 0

    def revoke_key(self, name: str, key_name: str, client: str = "admin") -> None:
        """Revokes the user's key of that name.

        Raises:
            AccountsError: When there is no such live key.
        """
        row = self._row(name)
        cursor = self.db.execute(
            "UPDATE keys SET revoked = ? WHERE user_id = ? AND key_name = ? AND revoked IS NULL",
            (time.time(), row["user_id"], key_name),
        )
        self.db.commit()
        if cursor.rowcount == 0:
            raise AccountsError(f"{row['username']} has no key named {key_name}.")
        self.audit("revoke", row["username"], client, "ok")

    def verify_key(self, key: str, *, allow_admin: bool = False) -> dict[str, Any] | None:
        """Returns the key's user when the key is live and its user exists, else None.

        The user carries `key_name`, the key's own name, so a caller can tell a bridge's
        binding key (`bridge-…`, §14.1) from a person's own key, and `key_ref`, its reference.
        Only Admin identity checks opt into scoped keys.
        """
        row = self.db.execute(
            "SELECT u.*, k.key_name, r.key_ref, a.expires AS admin_expiry FROM keys k"
            " JOIN users u USING (user_id) LEFT JOIN admin_key_expiry a USING (key_hash)"
            " LEFT JOIN key_references r USING (key_hash)"
            " WHERE k.key_hash = ? AND k.revoked IS NULL AND u.removed IS NULL"
            " AND u.user_id NOT IN (SELECT user_id FROM provider_suspensions)"
            " AND (a.expires IS NULL OR (? AND a.expires > ? AND u.role = ? AND u.service = 0))",
            (self._hash(key), allow_admin, time.time(), ROLE_ADMIN),
        ).fetchone()
        if row is None:
            return None
        self.db.execute(
            "UPDATE keys SET last_use = ? WHERE key_hash = ?", (time.time(), self._hash(key))
        )
        self.db.commit()
        return {
            **self._public(row),
            "key_name": row["key_name"],
            "key_ref": row["key_ref"],
            "admin_key": row["admin_expiry"] is not None,
        }

    def ensure_service_account(self, node_id: str) -> dict[str, Any]:
        """Creates the node's service account `ragon-node-<8 hex>` if missing.

        Args:
            node_id: The node id (a UUID); its first 8 hex characters name the account.

        Returns:
            dict[str, Any]: The account.
        """
        name = self.service_name(node_id)
        try:
            return self._public(self._row(name))
        except AccountsError:
            return self.create_user(name, secrets.token_urlsafe(24), service=True)

    def register_node_account(self, node_id: str) -> tuple[str, str | None]:
        """Makes the service account of a node with its key, when it has none (AUTH §13).

        One step for every program that writes accounts: the key goes only with an account that
        this call made.

        Args:
            node_id: The node's id.

        Returns:
            The account's name and its key; no key for an account that was there.
        """
        name = self.service_name(node_id)
        if self._has_account(name):
            return name, None
        # Before the store is taken: a hash is slow by design.
        password_hash = self._hasher.hash(secrets.token_urlsafe(24))
        with self.db:
            self.db.execute("BEGIN IMMEDIATE")
            if self._has_account(name):  # Another program made it since the look above.
                return name, None
            user_id = self._insert_user(name, password_hash, ROLE_USER, service=True)
            key = self._insert_plain_key(self._row(name), KEY_NAME)
        self.policy.after_new_password(user_id)
        self.audit("create", name, "admin", "ok")
        self.audit("key", name, "admin", "ok")
        return name, key

    def first_node_key(
        self,
        node_id: str,
        client: str = "node-pairing",
        *,
        on_issue: Callable[[str, str], None] | None = None,
    ) -> str | None:
        """Mints the service key of a node whose account never had one (AUTH §13).

        Only for a pairing that an admin approved, or an account that the caller has just made. A
        key that was revoked counts as well: what the admin took away does not come back with a
        later pairing.

        Args:
            node_id: The node's id.
            client: The client kind for the audit line.
            on_issue: Saves a pairing reply inside the issuance transaction, given the key and hash.

        Returns:
            The key, or None when the account has or had one.

        Raises:
            AccountsError: When the account was removed meanwhile.
        """
        name = self.ensure_service_account(node_id)["username"]
        with self.db:
            # Another program writes keys too: none may come and go between the look and the key.
            self.db.execute("BEGIN IMMEDIATE")
            row = self._row(name)
            if self.db.execute(
                "SELECT 1 FROM keys WHERE user_id = ? AND key_name = ?", (row["user_id"], KEY_NAME)
            ).fetchone():
                return None
            key = self._insert_plain_key(row, KEY_NAME)
            if on_issue is not None:
                on_issue(key, self._hash(key))
        self.audit("key", name, client, "ok")
        return key

    @classmethod
    def service_name(cls, node_id: str) -> str:
        """The name of a node's service account, `ragon-node-<first 8 hex of the node id>`."""
        return SERVICE_PREFIX + node_id.replace("-", "")[:8].lower()

    def put_forgejo_client(self, node_id: str, client: AccountsForgejoClient) -> bool:
        """Keeps (or replaces) the OAuth client of a node's Forgejo (specs/DREAMFERENCE_AUTH.md §14.2).

        Args:
            node_id: The node the Forgejo belongs to.
            client: The record; only the hash of its secret is kept.

        Returns:
            bool: Whether the stored record changed (False when it was already the same).
        """
        uris = json.dumps(list(client.redirect_uris))
        row = self.db.execute(
            "SELECT secret_hash, redirect_uris FROM forgejo_clients WHERE client_id = ?",
            (client.client_id,),
        ).fetchone()
        if (
            row is not None
            and row["secret_hash"] == client.secret_hash
            and row["redirect_uris"] == uris
        ):
            return False
        self.db.execute(
            "INSERT OR REPLACE INTO forgejo_clients"
            " (client_id, node_id, secret_hash, redirect_uris, updated) VALUES (?, ?, ?, ?, ?)",
            (client.client_id, node_id, client.secret_hash, uris, time.time()),
        )
        self.db.commit()
        self.audit("forgejo_client", self.service_name(node_id), client.client_id, "ok")
        return True

    def forgejo_client(self, client_id: str) -> AccountsForgejoClient | None:
        """The registered Forgejo client with this id, if any."""
        row = self.db.execute(
            "SELECT client_id, secret_hash, redirect_uris FROM forgejo_clients WHERE client_id = ?",
            (client_id,),
        ).fetchone()
        if row is None:
            return None
        return AccountsForgejoClient(
            row["client_id"], row["secret_hash"], tuple(json.loads(row["redirect_uris"]))
        )

    def record_usage(
        self, name: str, client_kind: str, input_tokens: int, output_tokens: int
    ) -> None:
        """Adds one request to today's usage row for the user and client kind."""
        row = self._row(name)
        day = time.strftime("%Y-%m-%d", time.gmtime())
        self.db.execute(
            "INSERT INTO usage (day, user_id, client_kind, requests, input_tokens, output_tokens)"
            " VALUES (?, ?, ?, 1, ?, ?) ON CONFLICT(day, user_id, client_kind) DO UPDATE SET"
            " requests = requests + 1, input_tokens = input_tokens + excluded.input_tokens,"
            " output_tokens = output_tokens + excluded.output_tokens",
            (day, row["user_id"], client_kind, input_tokens, output_tokens),
        )
        self.db.commit()

    def usage(self, days: int = 7) -> list[dict[str, Any]]:
        """Returns requests and tokens per user per day and client kind for the last N days."""
        cutoff = time.strftime("%Y-%m-%d", time.gmtime(time.time() - max(days, 1) * 86400))
        rows = self.db.execute(
            "SELECT u.username, s.day, s.client_kind, s.requests, s.input_tokens, s.output_tokens"
            " FROM usage s JOIN users u ON u.user_id = s.user_id WHERE s.day >= ?"
            " ORDER BY s.day, u.username, s.client_kind",
            (cutoff,),
        ).fetchall()
        return [dict(r) for r in rows]

    def list_users(self, sessions: bool = False) -> list[dict[str, Any]]:
        """Lists users with role, service flag, created and last use; optionally every token."""
        result = []
        for row in self.db.execute(
            "SELECT * FROM users WHERE removed IS NULL ORDER BY username_lower"
        ):
            entry = self._public(row)
            last = self.db.execute(
                "SELECT MAX(m) FROM (SELECT MAX(last_use) m FROM tokens WHERE user_id = ?"
                " UNION ALL SELECT MAX(last_use) FROM keys WHERE user_id = ?)",
                (row["user_id"], row["user_id"]),
            ).fetchone()[0]
            entry["last_use"] = last
            if sessions:
                entry["tokens"] = [
                    {"client": t["client_id"], "machine": t["machine"], "last_use": t["last_use"]}
                    for t in self.db.execute(
                        "SELECT * FROM tokens WHERE user_id = ? AND revoked IS NULL",
                        (row["user_id"],),
                    )
                ]
                entry["bindings"] = [
                    {"kind": b["chat_kind"], "identity": b["chat_identity"]}
                    for b in self.db.execute(
                        "SELECT * FROM bindings WHERE user_id = ?", (row["user_id"],)
                    )
                ]
            result.append(entry)
        return result

    def export_json(self) -> str:
        """Exports users and ordinary key hashes; scoped keys stay with the primary."""
        users = []
        for row in self.db.execute("SELECT * FROM users WHERE removed IS NULL ORDER BY created"):
            entry = self._public(row)
            entry["password_hash"] = row["password_hash"]
            entry["keys"] = [
                {"key_hash": k["key_hash"], "key_name": k["key_name"], "created": k["created"]}
                for k in self.db.execute(
                    "SELECT * FROM keys WHERE user_id = ? AND revoked IS NULL"
                    " AND key_hash NOT IN (SELECT key_hash FROM admin_key_expiry)",
                    (row["user_id"],),
                )
            ]
            users.append(entry)
        return json.dumps({"version": 1, "users": users}, indent=2)

    def import_json(self, text: str) -> int:
        """Imports an export; users that already exist (any case) are skipped.

        So is an account that this store has by its ID: renamed or removed since, it stays so.

        Returns:
            int: The number of users added.

        Raises:
            AccountsError: When the text is not an export.
        """
        try:
            data = json.loads(text)
            users = data["users"]
        except (ValueError, KeyError, TypeError) as error:
            raise AccountsError("The file is not an accounts export.") from error
        added = 0
        for entry in users:
            self.check_username(entry["username"])
            if self.db.execute(
                "SELECT 1 FROM users WHERE user_id = ? OR (username_lower = ? AND removed IS NULL)",
                (entry["user_id"], entry["username"].lower()),
            ).fetchone():
                continue
            self.db.execute(
                "INSERT INTO people (user_id, username, username_lower, password_hash, role, service,"
                " must_change, created) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                (
                    entry["user_id"],
                    entry["username"],
                    entry["username"].lower(),
                    entry["password_hash"],
                    entry["role"],
                    int(entry["service"]),
                    int(entry["must_change"]),
                    entry["created"],
                ),
            )
            for key in entry.get("keys", []):
                self.db.execute(
                    "INSERT OR IGNORE INTO keys (key_hash, user_id, key_name, created) VALUES (?, ?, ?, ?)",
                    (key["key_hash"], entry["user_id"], key["key_name"], key["created"]),
                )
            added += 1
        self.db.commit()
        return added
