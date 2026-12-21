"""Primary-owned request queue and single-use node pairing grants."""

import hashlib
import re
import secrets
import sqlite3
import time
from collections.abc import Callable, Iterator, Mapping
from contextlib import contextmanager
from http import HTTPStatus
from typing import Final

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat, load_ssh_public_key

from dreamference.accounts.accounts_store import ROLE_ADMIN, AccountsStore
from dreamference.node.join_transport import comparison_code
from dreamference.node.node_pairing import NODE_ID
from dreamference.node.node_settings import NODE_PAIRING_V2, ROLE_PRIMARY, NodeSettings

MAX_PENDING: Final[int] = 5
PENDING_TTL_S: Final[int] = 600
GRANT_TTL_S: Final[int] = 600
RECEIPT: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{64}")
REQUEST_ID: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{32}")
ED25519_TYPE: Final[str] = "ssh-ed25519"
ED25519_BLOB: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9+/]{68}")
MAX_KEY_LENGTH: Final[int] = 512
KEY_FIELDS: Final[int] = 2


class PairingRequests:
    """Serializes queue changes, approval audit and grant consumption on the primary."""

    def __init__(self, store: AccountsStore, now: Callable[[], float] = time.time) -> None:
        """Binds to the primary account store and clock."""
        self.store = store
        self.now = now

    @staticmethod
    def enabled() -> bool:
        """Enables request admission only on an opted-in primary."""
        return NodeSettings.features()[NODE_PAIRING_V2] and NodeSettings.role() == ROLE_PRIMARY

    @contextmanager
    def _transaction(self) -> Iterator[float]:
        db = self.store.db
        with db:
            db.execute("BEGIN IMMEDIATE")
            current = self.now()
            db.execute(
                "DELETE FROM pairing_requests WHERE approved_at IS NULL AND expires <= ?",
                (current,),
            )
            db.execute(
                "UPDATE pairing_requests SET receipt_hash = NULL"
                " WHERE receipt_hash IS NOT NULL AND approved_at IS NOT NULL AND expires <= ?",
                (current,),
            )
            yield current

    @staticmethod
    def _receipt_hash(receipt: object) -> str | None:
        if isinstance(receipt, str) and RECEIPT.fullmatch(receipt):
            return hashlib.sha256(receipt.encode("ascii")).hexdigest()
        return None

    @staticmethod
    def _canonical_key(public_key: object) -> str | None:
        if (
            not isinstance(public_key, str)
            or len(public_key) > MAX_KEY_LENGTH
            or any(char in public_key for char in "\r\n\0")
        ):
            return None
        fields = public_key.split(maxsplit=KEY_FIELDS)
        if len(fields) < KEY_FIELDS or fields[0] != ED25519_TYPE:
            return None
        if not ED25519_BLOB.fullmatch(fields[1]):
            return None
        canonical = f"{fields[0]} {fields[1]}"
        raw = canonical.encode("ascii")
        try:
            key = load_ssh_public_key(raw)
        except ValueError:
            return None
        if isinstance(key, Ed25519PublicKey) and raw == key.public_bytes(
            Encoding.OpenSSH, PublicFormat.OpenSSH
        ):
            return canonical
        return None

    @staticmethod
    def _pending_view(row: sqlite3.Row) -> dict[str, object]:
        return {
            "id": row["id"],
            "node_id": row["node_id"],
            "code": row["code"],
            "expires": row["expires"],
        }

    @classmethod
    def _status_view(cls, row: sqlite3.Row) -> dict[str, object]:
        if row["approved_at"] is not None:
            return {"status": "approved", "id": row["id"], "expires": row["expires"]}
        return {"status": "pending", **cls._pending_view(row)}

    def _pending_count(self) -> int:
        return int(
            self.store.db.execute(
                "SELECT COUNT(*) FROM pairing_requests WHERE approved_at IS NULL"
            ).fetchone()[0]
        )

    def _clear_overflow(self) -> None:
        if self._pending_count() < MAX_PENDING:
            self.store.db.execute("DELETE FROM pairing_overflow")

    def submit(self, fields: Mapping[str, object]) -> tuple[HTTPStatus, dict[str, object]]:
        """Queues a validated request or returns its existing receipt-bound status.

        Args:
            fields: Node id, OpenSSH Ed25519 public key and a client-generated receipt.

        Use `secrets.token_hex(32)` on the secondary and reuse that receipt to retry or poll.

        Returns:
            HTTP status and the secondary view, or an empty mapping on refusal.
        """
        node_id = fields.get("node_id")
        public_key = self._canonical_key(fields.get("public_key"))
        receipt_hash = self._receipt_hash(fields.get("receipt"))
        if not (
            receipt_hash
            and isinstance(node_id, str)
            and NODE_ID.fullmatch(node_id)
            and public_key is not None
        ):
            return HTTPStatus.BAD_REQUEST, {}
        with self._transaction() as current:
            status, answer, notify = self._submit(node_id, public_key, receipt_hash, current)
        if notify:
            self.store.audit("node_pairing_overflow", "-", "node-pairing", "queue_full")
        return status, answer

    def _submit(
        self, node_id: str, public_key: str, receipt_hash: str, current: float
    ) -> tuple[HTTPStatus, dict[str, object], bool]:
        db = self.store.db
        self._clear_overflow()
        row = db.execute(
            "SELECT * FROM pairing_requests WHERE receipt_hash = ?", (receipt_hash,)
        ).fetchone()
        if row is not None:
            if row["node_id"] == node_id and row["public_key"] == public_key:
                return HTTPStatus.OK, self._status_view(row), False
            return HTTPStatus.CONFLICT, {}, False
        if self._pending_count() >= MAX_PENDING:
            notice = db.execute("INSERT OR IGNORE INTO pairing_overflow VALUES (1)")
            return HTTPStatus.TOO_MANY_REQUESTS, {}, bool(notice.rowcount)
        if db.execute(
            "SELECT 1 FROM pairing_requests WHERE node_id = ? AND expires > ? AND used_at IS NULL",
            (node_id, current),
        ).fetchone():
            return HTTPStatus.CONFLICT, {}, False
        request_id, code = secrets.token_hex(16), comparison_code()
        expires = current + PENDING_TTL_S
        db.execute(
            "INSERT INTO pairing_requests (id, receipt_hash, node_id, public_key, code, expires)"
            " VALUES (?, ?, ?, ?, ?, ?)",
            (request_id, receipt_hash, node_id, public_key, code, expires),
        )
        return (
            HTTPStatus.CREATED,
            {
                "id": request_id,
                "node_id": node_id,
                "code": code,
                "expires": expires,
                "status": "pending",
            },
            False,
        )

    def status(self, receipt: object) -> dict[str, object] | None:
        """Reads the status using the secondary's receipt, never the displayed code."""
        receipt_hash = self._receipt_hash(receipt)
        if receipt_hash is None:
            return None
        row = self.store.db.execute(
            "SELECT * FROM pairing_requests WHERE receipt_hash = ? AND expires > ?",
            (receipt_hash, self.now()),
        ).fetchone()
        return self._status_view(row) if row is not None else None

    def pending(self, *, authorize: Callable[[], bool] | None = None) -> dict[str, object]:
        """Returns the admin view and the persistent overflow notification.

        Args:
            authorize: Optional check of the recipient under the same queue transaction.

        Returns:
            The queue view, or an empty mapping when authorization fails.
        """
        with self._transaction():
            if authorize is not None and not authorize():
                return {}
            self._clear_overflow()
            db = self.store.db
            rows = db.execute(
                "SELECT * FROM pairing_requests WHERE approved_at IS NULL ORDER BY expires, id"
            )
            return {
                "requests": [self._pending_view(row) for row in rows],
                "overflow": bool(db.execute("SELECT 1 FROM pairing_overflow").fetchone()),
            }

    def admin(self, user_id: str, session_id: int) -> str | None:
        """Resolves an active human admin's username from the authoritative store."""
        user = self.store.user_by_id(user_id)
        if (
            user is not None
            and not user["service"]
            and user["role"] == ROLE_ADMIN
            and self.store.session_alive(session_id, user_id)
        ):
            return str(user["username"])
        return None

    def approve(self, request_id: object, user_id: str, session_id: int) -> HTTPStatus:
        """Approves a pending request and records the actor and grant in one transaction."""

        def actor() -> tuple[str, str] | None:
            name = self.admin(user_id, session_id)
            return (user_id, name) if name is not None else None

        return self.approve_as(request_id, actor)

    def approve_as(
        self, request_id: object, authorize: Callable[[], tuple[str, str] | None]
    ) -> HTTPStatus:
        """Approves and records a decision from an actor resolved in the queue transaction.

        Args:
            request_id: The pending request selected by the admin.
            authorize: Resolves the admin's id and name, or refuses the action with None.

        Returns:
            The status of the decision.
        """
        if not isinstance(request_id, str) or not REQUEST_ID.fullmatch(request_id):
            return HTTPStatus.NOT_FOUND
        with self._transaction() as current:
            actor = authorize()
            if actor is None:
                return HTTPStatus.FORBIDDEN
            user_id, admin_name = actor
            result = self.store.db.execute(
                "UPDATE pairing_requests SET approved_at = ?, admin_id = ?, admin_name = ?,"
                " code = NULL, expires = ? WHERE id = ? AND approved_at IS NULL"
                " RETURNING node_id",
                (current, user_id, admin_name, current + GRANT_TTL_S, request_id),
            ).fetchone()
            if result is None:
                return HTTPStatus.NOT_FOUND
            self._clear_overflow()
        self.store.audit(
            "node_pairing_approved",
            admin_name,
            "node-pairing",
            f"request:{request_id},node:{result['node_id']},time:{current}",
        )
        return HTTPStatus.OK

    def take_grant(self, receipt: object, node_id: str, public_key: str) -> bool:
        """Consumes one authorization for the exact node and key at the trusted pairing step."""
        receipt_hash = self._receipt_hash(receipt)
        canonical = self._canonical_key(public_key)
        if receipt_hash is None or canonical is None or not self.enabled():
            return False
        with self._transaction() as current:
            result = self.store.db.execute(
                "UPDATE pairing_requests SET used_at = ? WHERE receipt_hash = ?"
                " AND node_id = ? AND public_key = ? AND expires > ?"
                " AND approved_at IS NOT NULL AND used_at IS NULL",
                (current, receipt_hash, node_id, canonical, current),
            )
            return bool(result.rowcount)
