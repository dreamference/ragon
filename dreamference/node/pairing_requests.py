"""Primary-owned request queue and single-use node pairing grants."""

from __future__ import annotations

import hashlib
import json
import logging
import re
import secrets
import sqlite3
import time
from collections.abc import Callable, Iterator, Mapping
from contextlib import contextmanager
from http import HTTPStatus
from typing import TYPE_CHECKING, Any, Final

from cryptography.exceptions import InvalidTag
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey
from cryptography.hazmat.primitives.ciphers.aead import AESGCM
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat, load_ssh_public_key

from dreamference.node.join_transport import (
    CERTIFICATE_REQUEST,
    PAIRING_APPROVED,
    PAIRING_COMPLETED,
    PAIRING_NOT_ADVERTISED,
    SERVICE_KEY,
    SERVICE_KEY_RETRY,
    SERVICE_KEY_WANTED,
    comparison_code,
)
from dreamference.node.key_accounts import PAIRING_REQUEST
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_not_advertised_error import NodeNotAdvertisedError
from dreamference.node.node_pairing import NODE_ID, NodePairing
from dreamference.node.node_settings import NODE_PAIRING_V2, PAIRING_ID, ROLE_PRIMARY, NodeSettings
from dreamference.node.pairing_proof import PairingProof

if TYPE_CHECKING:
    from dreamference.accounts.accounts_store import AccountsStore

LOG: Final[logging.Logger] = logging.getLogger(__name__)
MAX_PENDING: Final[int] = 5
REPLY_NONCE_BYTES: Final[int] = 12
PENDING_TTL_S: Final[int] = 600
GRANT_TTL_S: Final[int] = 600
# After this long a drain of the due audit lines starts no further line.
AUDIT_DRAIN_S: Final[float] = 5.0
RECEIPT: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{64}")
REQUEST_ID: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{32}")
ED25519_TYPE: Final[str] = "ssh-ed25519"
ED25519_BLOB: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9+/]{68}")
MAX_KEY_LENGTH: Final[int] = 512
KEY_FIELDS: Final[int] = 2
PAIRING_HOST_KEY: Final[str] = "pairing_host_key"
SSH_USER: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9_][A-Za-z0-9_.-]{0,63}")
DNS_NAME: Final[re.Pattern[str]] = re.compile(
    r"(?=.{1,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+"
    r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?"
)


class PairingRequests:
    """Serializes queue changes, approval audit and grant consumption on the primary."""

    def __init__(self, store: AccountsStore, now: Callable[[], float] = time.time) -> None:
        """Binds to the primary account store and clock."""
        self.store = store
        self.now = now
        self.monotonic: Callable[[], float] = time.monotonic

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
            expired = db.execute(
                "SELECT * FROM pairing_requests"
                " WHERE receipt_hash IS NOT NULL AND approved_at IS NOT NULL AND expires <= ?",
                (current,),
            ).fetchall()
            for row in expired:
                # A member whose node never got the reply finishes with this receipt, also later.
                if not self._committed(row):
                    db.execute(
                        "UPDATE pairing_requests SET receipt_hash = NULL WHERE id = ?", (row["id"],)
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
            return {"status": PAIRING_APPROVED, "id": row["id"], "expires": row["expires"]}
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
            "SELECT * FROM pairing_requests WHERE receipt_hash = ?", (receipt_hash,)
        ).fetchone()
        return self._status_view(row) if self._usable(row, self.now()) else None

    def cancel(self, receipt: object) -> bool:
        """Withdraws a pending request using the secret receipt that submitted it."""
        receipt_hash = self._receipt_hash(receipt)
        if receipt_hash is None:
            return False
        with self._transaction():
            removed = self.store.db.execute(
                "DELETE FROM pairing_requests WHERE receipt_hash = ? AND approved_at IS NULL",
                (receipt_hash,),
            )
            self._clear_overflow()
            return bool(removed.rowcount)

    def pending(self, *, authorize: Callable[[], bool] | None = None) -> dict[str, object]:
        """Returns the admin view and the persistent overflow notification.

        Args:
            authorize: Optional check of the recipient under the same queue transaction.

        Returns:
            The queue view, or an empty mapping when authorization fails.
        """
        self.record_approvals()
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
        # Loading the accounts package imports this queue through AccountsOauth.
        from dreamference.accounts.accounts_store import ROLE_ADMIN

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
            self.store.db.execute(
                "INSERT INTO pairing_audit_due (id, tried) VALUES (?, 0)", (request_id,)
            )
            self._clear_overflow()
        self.record_approvals()
        return HTTPStatus.OK

    def record_approvals(self) -> None:
        """Writes the audit lines of approvals that have none yet, the longest waiting first.

        The approval commits together with the note that its line is due. Each note goes on its
        own, once the journal has taken its line, so a stop can repeat one line and lose none. A
        line that was tried before says so when it goes out again. A refused line goes to the end
        and holds back no other. The service calls this at its start and whenever an admin reads
        the queue; a journal that hangs costs each of them one try.
        """
        until = self.monotonic() + AUDIT_DRAIN_S
        tried: list[str] = []
        try:
            due = self.store.db.execute("SELECT COUNT(*) FROM pairing_audit_due").fetchone()[0]
            while len(tried) < due and (not tried or self.monotonic() < until):
                request_id = self._next_due_approval(tried)
                if request_id is None:
                    return
                tried.append(request_id)
                self._send_due_approval(request_id)
        except sqlite3.OperationalError as error:
            LOG.warning(f"The audit line of a node approval is still due: {error}")

    def _next_due_approval(self, tried: list[str]) -> str | None:
        """Counts a try of the first due line that is not in `tried`, and moves it to the end."""
        with self.store.db as db:
            row = db.execute(
                "UPDATE pairing_audit_due SET tried = tried + 1,"
                " rowid = (SELECT MAX(rowid) + 1 FROM pairing_audit_due)"
                " WHERE id = (SELECT id FROM pairing_audit_due"
                " WHERE id NOT IN (SELECT value FROM json_each(?)) ORDER BY rowid LIMIT 1)"
                " RETURNING id",
                (json.dumps(tried),),
            ).fetchone()
        return None if row is None else str(row["id"])

    def _send_due_approval(self, request_id: str) -> None:
        """Sends one due line; its note goes only when the journal took it."""
        with self.store.db as db:
            # Taken before the line goes out: another process that sends due lines waits here. The
            # count is read under this lock, so each earlier try, by whichever process, is in it.
            taken = db.execute(
                "DELETE FROM pairing_audit_due WHERE id = ? RETURNING tried", (request_id,)
            ).fetchone()
            if taken is None:  # Another process has sent it meanwhile.
                return
            row = db.execute(
                "SELECT node_id, admin_name, approved_at FROM pairing_requests WHERE id = ?",
                (request_id,),
            ).fetchone()
            repeat = ",repeat:possible" if taken["tried"] > 1 else ""
            if not self.store.audit_kept(
                "node_pairing_approved",
                row["admin_name"],
                "node-pairing",
                f"request:{request_id},node:{row['node_id']},time:{row['approved_at']}{repeat}",
            ):
                db.rollback()
                LOG.warning("The journal did not take the audit line of a node approval.")

    def end_approval(self, request_id: object) -> None:
        """Ends the approval behind a membership that is being removed, used or not.

        Without this a node whose primary stopped before it noted the use could come back with it.
        """
        with self.store.db as db:
            db.execute(
                "UPDATE pairing_requests SET receipt_hash = NULL, expires = approved_at"
                " WHERE id = ? AND approved_at IS NOT NULL",
                (request_id,),
            )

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

    def _approved(self, fields: Mapping[str, object], current: float) -> sqlite3.Row | None:
        receipt_hash = self._receipt_hash(fields.get("receipt"))
        canonical = self._canonical_key(fields.get("public_key"))
        request_id = fields.get("id")
        node_id = fields.get("node_id")
        primary = NodeIdentity.read()
        if (
            not self.enabled()
            or primary is None
            or fields.get("primary_id") != primary
            or receipt_hash is None
            or canonical is None
            or not isinstance(request_id, str)
            or not isinstance(node_id, str)
            or node_id == primary
        ):
            return None
        row = self.store.db.execute(
            "SELECT * FROM pairing_requests WHERE id = ? AND receipt_hash = ?"
            " AND node_id = ? AND public_key = ? AND approved_at IS NOT NULL",
            (request_id, receipt_hash, node_id, canonical),
        ).fetchone()
        return row if self._usable(row, current) else None

    def _usable(self, row: sqlite3.Row | None, current: float) -> bool:
        """Whether a request is open, or its membership is committed and only the reply is due."""
        return row is not None and (row["expires"] > current or self._committed(row))

    def _committed(self, row: sqlite3.Row) -> bool:
        return row["approved_at"] is not None and self._existing(row) == HTTPStatus.OK

    def _replaces(self, row: sqlite3.Row, record: dict[str, Any], host_key: str | None) -> bool:
        """Whether an unused approval is a later one for the very machine that the record names.

        A node that lost its half of a pairing asks again. Its node key and its host key are those
        of the member, so the new approval may take the place of the old one. A machine has one
        open request at a time, so the row that came in later is the later approval; the clock
        does not tell, for it can be set back.
        """
        if row["used_at"] is not None or (
            host_key is not None and record.get(PAIRING_HOST_KEY) != host_key
        ):
            return False
        earlier = self.store.db.execute(
            "SELECT 1 FROM pairing_requests WHERE id = ? AND node_id = ? AND public_key = ?"
            " AND approved_at IS NOT NULL"
            " AND rowid < (SELECT rowid FROM pairing_requests WHERE id = ?)",
            (record.get(PAIRING_REQUEST), row["node_id"], row["public_key"], row["id"]),
        ).fetchone()
        return earlier is not None

    def _existing(self, row: sqlite3.Row, host_key: str | None = None) -> HTTPStatus | None:
        # The atomic membership record also marks a write that survived an interrupted DB commit.
        try:
            record = json.loads(NodePairing.record_path(row["node_id"]).read_text())
        except FileNotFoundError:
            return HTTPStatus.NOT_FOUND if row["used_at"] is not None else None
        except ValueError:
            return HTTPStatus.CONFLICT
        if not isinstance(record, dict):
            return HTTPStatus.CONFLICT
        if record.get(PAIRING_REQUEST) == row["id"]:
            if NodePairing.leaving(record):
                return HTTPStatus.CONFLICT
            same_host = host_key is None or record.get(PAIRING_HOST_KEY) == host_key
            return HTTPStatus.OK if same_host else HTTPStatus.CONFLICT
        return None if self._replaces(row, record, host_key) else HTTPStatus.CONFLICT

    def prepare_completion(
        self, fields: Mapping[str, object]
    ) -> tuple[HTTPStatus, dict[str, object]]:
        """Returns the primary's restricted-key payload to the exact approved requester."""
        row = self._approved(fields, self.now())
        if row is None:
            return HTTPStatus.NOT_FOUND, {}
        existing = self._existing(row)
        if existing is not None and existing != HTTPStatus.OK:
            return existing, {}
        from dreamference.node.node_admin_runtime import NodeAdminRuntime

        primary_key = NodePairing.ensure_key()
        if primary_key is None:
            return HTTPStatus.SERVICE_UNAVAILABLE, {}
        return HTTPStatus.OK, {
            "status": PAIRING_COMPLETED if row["used_at"] is not None else PAIRING_APPROVED,
            "id": row["id"],
            SERVICE_KEY_RETRY: True,
            "key": NodeAdminRuntime.pairing_key(primary_key, row["node_id"]),
        }

    def complete(self, fields: Mapping[str, object]) -> tuple[HTTPStatus, dict[str, object]]:
        """Verifies the approved SSH peer and commits its membership once."""
        row = self._approved(fields, self.now())
        if row is None:
            return HTTPStatus.NOT_FOUND, {}
        host_key = self._canonical_key(fields.get("host_key"))
        record = self._completion_record(fields, row)
        if host_key is None or record is None:
            return HTTPStatus.BAD_REQUEST, {}
        if not PairingProof.verify(fields, row["public_key"]):
            return HTTPStatus.NOT_FOUND, {}
        record[PAIRING_HOST_KEY] = host_key
        try:
            with NodePairing.member_lock(row["node_id"], wait=False):
                return self._complete_locked(fields, row, record, host_key)
        except BlockingIOError:
            # It is being removed, or paired by a push. The approval stays unused.
            return HTTPStatus.SERVICE_UNAVAILABLE, {}

    def _complete_locked(
        self, fields: Mapping[str, object], row: sqlite3.Row, record: dict[str, Any], host_key: str
    ) -> tuple[HTTPStatus, dict[str, object]]:
        try:
            status = self._complete_verified_request(fields, row, record, host_key)
        except NodeNotAdvertisedError:
            # The status that an earlier release knows; a newer one reads why.
            return HTTPStatus.CONFLICT, {"reason": PAIRING_NOT_ADVERTISED}
        if status != HTTPStatus.OK:
            return status, {}
        from dreamference.node.node_certificate import NodeCertificate
        from dreamference.node.node_pool_check import NodePoolCheck

        # Signed only now that membership is confirmed. Without one the node is still paired, and
        # the primary's daily renewal gives it one.
        signed = NodeCertificate.answer_request(row["node_id"], fields.get(CERTIFICATE_REQUEST))
        # Asked again for its answer: the node shows the person who pairs that nothing renews.
        warning = NodeCertificate.prepare()
        NodePoolCheck.paired(row["node_id"])
        key = self._service_key(fields, row)
        answer = {"status": PAIRING_COMPLETED, "id": row["id"], **signed, **key}
        return status, {**answer, "warning": warning} if warning else answer

    def _service_key(self, fields: Mapping[str, object], row: sqlite3.Row) -> dict[str, str]:
        """Issues once, or recovers the unused key from this exact signed approval."""
        from dreamference.accounts.accounts_error import AccountsError

        wanted, receipt = fields.get(SERVICE_KEY), fields.get("receipt")
        if wanted not in (SERVICE_KEY_WANTED, SERVICE_KEY_RETRY) or not isinstance(receipt, str):
            return {}
        # The receipt is random and the database holds only its hash. An envelope from
        # another approval cannot be opened here.
        cipher = AESGCM(bytes.fromhex(receipt))
        purpose = f"node-pairing-service-key:{row['id']}".encode("ascii")

        def keep_reply(key: str, key_hash: str) -> None:
            nonce = secrets.token_bytes(REPLY_NONCE_BYTES)
            envelope = nonce + cipher.encrypt(nonce, key.encode("ascii"), purpose)
            self.store.db.execute(
                "INSERT INTO pairing_service_keys (request_id, key_hash, envelope) VALUES (?, ?, ?)",
                (row["id"], key_hash, envelope),
            )

        try:
            if wanted == SERVICE_KEY_RETRY:
                saved = self.store.db.execute(
                    "SELECT p.envelope FROM pairing_service_keys p JOIN keys k USING (key_hash)"
                    " JOIN users u USING (user_id)"
                    " WHERE p.request_id = ? AND k.revoked IS NULL AND k.last_use IS NULL"
                    " AND u.removed IS NULL"
                    " AND u.user_id NOT IN (SELECT user_id FROM provider_suspensions)",
                    (row["id"],),
                ).fetchone()
                if saved is not None:
                    envelope = saved["envelope"]
                    nonce, sealed = envelope[:REPLY_NONCE_BYTES], envelope[REPLY_NONCE_BYTES:]
                    return {SERVICE_KEY: cipher.decrypt(nonce, sealed, purpose).decode("ascii")}
            key = self.store.first_node_key(row["node_id"], on_issue=keep_reply)
        except (AccountsError, sqlite3.Error, InvalidTag) as error:
            LOG.warning(f"A paired node got no service key: {error}")
            return {}
        return {SERVICE_KEY: key} if key else {}

    def _complete_verified_request(
        self, fields: Mapping[str, object], row: sqlite3.Row, record: dict[str, Any], host_key: str
    ) -> HTTPStatus:
        existing = self._existing(row, host_key)
        if existing is not None and existing != HTTPStatus.OK:
            return existing
        verified = existing is None
        if verified and not NodePairing.verify_approved_peer(record, host_key):
            return HTTPStatus.CONFLICT
        from dreamference.node.node_certificate import NodeCertificate
        from dreamference.node.node_pool_check import NodePoolCheck

        NodeCertificate.prepare()
        NodePoolCheck.expect(row["node_id"])
        return self._commit_completion(fields, record if verified else None, host_key)

    @staticmethod
    def _completion_record(fields: Mapping[str, object], row: sqlite3.Row) -> dict[str, Any] | None:
        user = fields.get("ssh_user")
        if not isinstance(user, str) or not SSH_USER.fullmatch(user):
            return None
        record = {
            "node": row["node_id"],
            "name": row["node_id"],
            "user": user,
            "ssh_port": 22,
            PAIRING_REQUEST: row["id"],
            PAIRING_ID: row["id"],
        }
        overlay = fields.get("overlay_name")
        if overlay is not None:
            if (
                not isinstance(overlay, str)
                or not DNS_NAME.fullmatch(overlay)
                or not NodePairing.is_overlay_name(overlay)
            ):
                return None
            record["overlay_name"] = overlay
        return record

    def _commit_completion(
        self, fields: Mapping[str, object], verified_record: dict[str, Any] | None, host_key: str
    ) -> HTTPStatus:
        with self._transaction() as current:
            row = self._approved(fields, current)
            if row is None:
                return HTTPStatus.NOT_FOUND
            existing = self._existing(row, host_key)
            if existing is not None and existing != HTTPStatus.OK:
                return existing
            if existing is None:
                if verified_record is None:
                    return HTTPStatus.CONFLICT
                if not NodePairing.pin_host_keys(row["node_id"], [host_key], exact=True):
                    return HTTPStatus.CONFLICT
                NodePairing.save_approved_peer(verified_record)
            else:
                NodePairing.settle(row["node_id"])
            self.store.db.execute(
                "UPDATE pairing_requests SET used_at = ? WHERE id = ? AND used_at IS NULL",
                (current, row["id"]),
            )
        return HTTPStatus.OK
