"""The audit side of an administrator's read-only watch of a remote-control host (ruling S23).

Spec: specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.4 (F23-F25). The owner's ruling S23
(2026-12-18): an administrator may WATCH another account's linked host read-only, and every watch
writes an audit line at its start and at its end. The gate (`model_gate_control_access.Watch`)
calls these routes with the watcher's own bearer; the lines go to the Admin audit
(`AdminAudit`, file and journal), the record the Admin Audit area reads.

- `POST /ragon/v1/control/watch` starts a watch. Only an administrator's signed-in session may
  (not an API key, not a service account): the same predicate as the admin key routes, and like
  them a refusal writes no line. The watcher is the account the bearer names, never a body
  field. The start line is written before the answer; a watch whose line could not be written
  gets no id (it never starts). The answer holds the watch's secret (what the gate sends back)
  and the public id the lines carry, once the open watch is durable.
- `POST .../check` is the re-check and the heartbeat (the gate calls it every 60 s). The secret
  authorises it; it answers 200 while the store still has the watcher as an administrator with
  the session that started the watch. When the store says otherwise (demoted, removed, signed
  out) the service writes the end line itself with the reason `revoked` and answers 403. An
  unknown or ended watch answers 404.
- `POST .../end` writes the end line once, with the reason and the thread ids the watcher read.
  The secret alone authorises it, so a watcher who was just signed out still gets its line; a
  second end, or an end after the service ended the watch, answers `ended: false`.
- A watch with no check for `LOST_AFTER_S` gets its end line from the sweeper (`lost`), so a
  killed gate still leaves one. Open watches are kept in a file beside the store, so a restarted
  service keeps them; the sweeper ends those whose gate stopped checking.
"""

import contextlib
import hashlib
import json
import os
import secrets
import tempfile
import threading
import time
from collections.abc import Callable
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final

from dreamference.accounts.accounts_store import ROLE_ADMIN
from dreamference.audit.admin_audit import CLIENTS, ORIGINS, AdminAudit, AdminAuditError

if TYPE_CHECKING:
    from dreamference.accounts.accounts_oauth import AccountsOauth, Answer

WATCH_PATH: Final[str] = "/ragon/v1/control/watch"
CHECK_PATH: Final[str] = WATCH_PATH + "/check"
END_PATH: Final[str] = WATCH_PATH + "/end"
POST: Final[str] = "POST"
ACTION_START: Final[str] = "session.watch.start"
ACTION_END: Final[str] = "session.watch.end"
FILE_NAME: Final[str] = "control-watches.json"
LOST_AFTER_S: Final[float] = 180.0
SWEEP_S: Final[float] = 30.0
MAX_ID_TEXT: Final[int] = 256
MAX_THREADS: Final[int] = 64
REASON_LOST: Final[str] = "lost"
REASON_REVOKED: Final[str] = "revoked"
REASON_ERROR: Final[str] = "error"
REASONS: Final[frozenset[str]] = frozenset(
    {"closed", REASON_REVOKED, REASON_ERROR, "protocol", REASON_LOST}
)
DEFAULT_ORIGIN: Final[str] = "lan"


class AccountsControlWatch:
    """The watch routes and the sweeper over one `AccountsOauth`."""

    @dataclass
    class Open:
        """One started watch, as its end line will need it (no secret: the secret's hash is the key).

        Attributes:
            public: The id both lines carry.
            user: The watcher's name.
            user_id: The watcher's stable id.
            sid: The watcher's session id.
            owner: The host owner's stable id.
            owner_name: The host owner's name.
            host: The relayed host's id.
            session: The controller connection's id on that host.
            client: The client kind.
            origin: Where the watcher came from (node, lan, overlay).
            last: When the gate last checked (epoch seconds).
            threads: The thread ids the watcher read so far (bounded).
        """

        public: str
        user: str
        user_id: str
        sid: int
        owner: str
        owner_name: str
        host: str
        session: str
        client: str
        origin: str
        last: float
        threads: list[str] = field(default_factory=list)

        def add_threads(self, threads: list[str]) -> None:
            """Adds thread ids, keeping the first `MAX_THREADS` distinct ones."""
            for thread in threads:
                if len(self.threads) >= MAX_THREADS:
                    return
                if thread not in self.threads:
                    self.threads.append(thread)

    def __init__(
        self,
        oauth: "AccountsOauth",
        audit: AdminAudit | None = None,
        path: Path | None = None,
        now: Callable[[], float] = time.time,
    ) -> None:
        """Binds to the primary's handler and ends the watches a previous run left open.

        Args:
            oauth: The primary's handler (caller, store, signer, answers).
            audit: The Admin audit; the node's own when None.
            path: The open-watch file; beside the accounts store when None.
            now: The clock (epoch seconds).
        """
        self.oauth = oauth
        self.audit = audit or AdminAudit()
        self.path = path or Path(oauth.store.path).parent / FILE_NAME
        self.now = now
        self.lock = threading.Lock()
        self.open: dict[str, AccountsControlWatch.Open] = {}
        self.stop = threading.Event()
        self.load()

    def routes(self) -> dict[str, tuple[tuple[str, ...], Any]]:
        """The fixed routes this adds to the handler's table."""
        return {
            WATCH_PATH: ((POST,), self.start),
            CHECK_PATH: ((POST,), self.check),
            END_PATH: ((POST,), self.end),
        }

    # ---- helpers -------------------------------------------------------------------------

    @staticmethod
    def key(secret: object) -> str | None:
        """The table key of a watch secret (its SHA-256), or None for a value that is not one."""
        if not isinstance(secret, str) or not secret or len(secret) > MAX_ID_TEXT:
            return None
        return hashlib.sha256(secret.encode()).hexdigest()

    @staticmethod
    def text(fields: dict[str, Any], name: str) -> str | None:
        """A non-empty string field of at most `MAX_ID_TEXT` characters, or None."""
        value = fields.get(name)
        if isinstance(value, str) and value and len(value) <= MAX_ID_TEXT:
            return value
        return None

    @staticmethod
    def word(value: object, allowed: frozenset[str]) -> str | None:
        """`value` when it is one of the `allowed` strings, else None."""
        return value if isinstance(value, str) and value in allowed else None

    @staticmethod
    def threads(fields: dict[str, Any]) -> list[str]:
        """The `threads` field cut to bounded, well-formed ids (anything else is dropped)."""
        value = fields.get("threads")
        if not isinstance(value, list):
            return []
        return [
            item
            for item in value[:MAX_THREADS]
            if isinstance(item, str) and item and len(item) <= MAX_ID_TEXT
        ]

    def node(self) -> str:
        """The primary's node id, as the lines name it."""
        return str(getattr(self.oauth.signer, "node_id", "") or "-")

    def event(
        self, watch: "AccountsControlWatch.Open", action: str, extra: dict[str, Any]
    ) -> AdminAudit.Event:
        """The audit event of one watch line."""
        inputs = {
            "watch": watch.public,
            "owner": watch.owner,
            "ownerName": watch.owner_name,
            "host": watch.host,
            "session": watch.session,
            **extra,
        }
        return AdminAudit.Event(
            user=watch.user,
            user_id=watch.user_id,
            client=watch.client,
            origin=watch.origin,
            node=self.node(),
            action=action,
            risk="read",
            result="ok",
            inputs=inputs,
        )

    def save(self) -> None:
        """Saves the open watches durably (call with the lock held)."""
        rows = {key: asdict(watch) for key, watch in self.open.items()}
        fd, name = tempfile.mkstemp(dir=self.path.parent, prefix=f".{self.path.name}.")
        temp = Path(name)
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as out:
                json.dump(rows, out)
                out.flush()
                os.fsync(out.fileno())
            temp.replace(self.path)
            self._sync_parent()
        finally:
            temp.unlink(missing_ok=True)

    def _sync_parent(self) -> None:
        """Flushes the rename on platforms that support directory descriptors."""
        if hasattr(os, "O_DIRECTORY"):
            directory = os.open(self.path.parent, os.O_RDONLY | os.O_DIRECTORY)
            try:
                os.fsync(directory)
            finally:
                os.close(directory)

    def finish(self, key: str, reason: str) -> bool:
        """Writes the end line of an open watch and forgets it (call with the lock held).

        Returns:
            bool: True when the line was written; the watch stays open (the sweeper tries again)
                when the audit refused or failed.
        """
        watch = self.open.get(key)
        if watch is None:
            return False
        extra = {"reason": reason, "threads": list(watch.threads)}
        try:
            self.audit.record(self.event(watch, ACTION_END, extra))
        except (AdminAuditError, OSError):
            return False
        del self.open[key]
        with contextlib.suppress(OSError):
            self.save()
        return True

    def load(self) -> None:
        """Reads the watches a previous run left open; the sweeper ends the stale ones as `lost`.

        Only the service's own sweeper ends them: a handler built by another process over the
        same store (a command, a test) reads the file and changes nothing.
        """
        try:
            rows = json.loads(self.path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return
        if not isinstance(rows, dict):
            return
        with self.lock:
            for key, row in rows.items():
                with contextlib.suppress(TypeError):
                    self.open[str(key)] = self.Open(**row)

    def still_admin(self, watch: "AccountsControlWatch.Open") -> bool:
        """Whether the store still has the watcher as an administrator with a live session."""
        user = self.oauth.store.user_by_id(watch.user_id)
        return (
            user is not None
            and not user["service"]
            and user["role"] == ROLE_ADMIN
            and self.oauth.store.session_alive(watch.sid, watch.user_id)
        )

    # ---- routes --------------------------------------------------------------------------

    def start(self, headers: dict[str, str], body: bytes) -> "Answer":
        """`POST /ragon/v1/control/watch`: `{owner, host, session, client, from?}` -> the watch."""
        found = self.oauth.caller(headers)
        if found is None:
            return self.oauth.unauthorized()
        user, sid = found
        fields = self.oauth.parse_body(headers, body) or {}
        owner, host, session = (self.text(fields, name) for name in ("owner", "host", "session"))
        client = self.word(fields.get("client"), CLIENTS)
        origin = self.word(fields.get("from", DEFAULT_ORIGIN), ORIGINS)
        if owner is None or host is None or session is None or client is None or origin is None:
            return self.oauth.api_error(
                400, "invalid_request", "owner, host, session and client are required."
            )
        if sid is None or user["service"] or user["role"] != ROLE_ADMIN:
            return self.oauth.api_error(
                403, "forbidden", "Only an administrator's session may watch."
            )
        owner_user = self.oauth.store.user_by_id(owner)
        if owner_user is None:
            return self.oauth.api_error(404, "unknown_owner", "The host's account does not exist.")
        secret = secrets.token_urlsafe(32)
        watch = self.Open(
            public="w-" + secrets.token_hex(8),
            user=str(user["username"]),
            user_id=str(user["user_id"]),
            sid=sid,
            owner=owner,
            owner_name=str(owner_user["username"]),
            host=host,
            session=session,
            client=client,
            origin=origin,
            last=self.now(),
        )
        with self.lock:
            try:
                self.audit.record(self.event(watch, ACTION_START, {}))
                self.open[str(self.key(secret))] = watch
                self.save()
            except (AdminAuditError, OSError):
                # If only the save failed, the sweeper can still close the audited watch.
                return self.oauth.api_error(
                    503, "audit_unavailable", "The watch audit could not be saved."
                )
        return 200, {}, {"watch": secret, "id": watch.public}

    def check(self, headers: dict[str, str], body: bytes) -> "Answer":
        """`POST .../check`: `{watch, threads?}` -> 200 while allowed, 403 (ended `revoked`), 404.

        The secret authorises it and the store decides: the watcher's stored role and session,
        not the bearer the gate holds (an access token expires within the hour, a watch need not).
        """
        fields = self.oauth.parse_body(headers, body) or {}
        key = self.key(fields.get("watch"))
        with self.lock:
            watch = None if key is None else self.open.get(key)
        if key is None or watch is None:
            return self.oauth.api_error(404, "unknown_watch", "No such watch.")
        allowed = self.still_admin(watch)
        with self.lock:
            if self.open.get(key) is not watch:  # ended meanwhile by `/end` or the sweeper
                return self.oauth.api_error(404, "unknown_watch", "No such watch.")
            watch.add_threads(self.threads(fields))
            if not allowed:
                self.finish(key, REASON_REVOKED)
                return self.oauth.api_error(403, "revoked", "The watch was revoked.")
            watch.last = self.now()
            with contextlib.suppress(OSError):
                self.save()
        return 200, {}, {"ok": True}

    def end(self, headers: dict[str, str], body: bytes) -> "Answer":
        """`POST .../end`: `{watch, reason, threads?}` -> `{ended}`; the secret authorises it."""
        fields = self.oauth.parse_body(headers, body) or {}
        key = self.key(fields.get("watch"))
        reason = self.word(fields.get("reason"), REASONS) or REASON_ERROR
        with self.lock:
            watch = None if key is None else self.open.get(key)
            if key is None or watch is None:
                return 200, {}, {"ended": False}
            watch.add_threads(self.threads(fields))
            if not self.finish(key, reason):
                return self.oauth.api_error(
                    503, "audit_unavailable", "The audit line could not be written."
                )
        return 200, {}, {"ended": True}

    # ---- sweeper -------------------------------------------------------------------------

    def sweep(self) -> int:
        """Ends, as `lost`, every watch with no check for `LOST_AFTER_S`; returns how many."""
        cutoff = self.now() - LOST_AFTER_S
        with self.lock:
            stale = [key for key, watch in self.open.items() if watch.last < cutoff]
            return sum(self.finish(key, REASON_LOST) for key in stale)

    def start_sweeper(self, log: Callable[[str], None]) -> threading.Thread:
        """Starts the daemon thread that sweeps every `SWEEP_S` seconds."""

        def run() -> None:
            while not self.stop.wait(SWEEP_S):
                try:
                    self.sweep()
                except Exception as error:  # noqa: BLE001 - the sweeper must outlive a bad sweep
                    log(f"control watch sweep: {type(error).__name__}")

        thread = threading.Thread(target=run, name="control-watch-sweep", daemon=True)
        thread.start()
        return thread
