"""Backups of a node (Admin row A40): the encrypted backup, its key, the destination and the schedule.

A backup holds the account store and the settings, so every file is encrypted (AES-256-GCM) with a
key scrypt derives from the backup passphrase that ``backup.destination`` asks for. The node keeps
the derived key in a ``0600`` file in its state directory and never the passphrase; restoring on a
node that does not hold the key asks for the passphrase and keeps the derived key once the backup
decrypts. Nothing in a file is readable without it.

The primary's backup also holds what its nodes know it by, the users' folders and the certificate
authority (FRONTDOOR R37, R38: ``backup_identity``, ``backup_folders``, ``backup_authority``), so it
can be restored on another machine without pairing the nodes again. What had to be left out is
said in the backup's result.

A backup goes only to a place ``backup.destinations`` lists, and both that list and the mount's
identity are checked again when each backup (a scheduled one included) starts, so a share that was
unmounted or replaced is refused rather than written. The file name and ``createdAt`` are bound in
the AEAD associated data so a renamed old backup is refused on restore.

Everything lives under the ``home`` the class is built with, so tests use a temporary one. User-facing
text is in ``MESSAGES`` (English source; the keys move to the translation table in one step).
"""

from __future__ import annotations

import base64
import contextlib
import errno
import hashlib
import hmac
import json
import os
import re
import secrets
import sqlite3
import stat
import subprocess
import sys
import tempfile
import threading
import time
from collections.abc import Callable, Iterator, Mapping, Sequence
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import TYPE_CHECKING, Any, ClassVar, Final

from dreamference import toml_reader
from dreamference.accounts.accounts_cutover import AccountsCutover
from dreamference.accounts.accounts_enterprise_secret_box import SECRET_KEY_BYTES, SECRET_KEY_FILE
from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore
from dreamference.admin.backup_error import BackupError
from dreamference.config.file_lock import FileLock
from dreamference.config.kept_copy import KeptCopy
from dreamference.config.unit_log_directives import UnitLogDirectives

if TYPE_CHECKING:
    from dreamference.admin.fleet_transport import FleetTransport

FORMAT: Final[str] = "ragon-backup"
VERSION: Final[int] = 1
SALT_BYTES: Final[int] = 16
NONCE_BYTES: Final[int] = 12
KEY_BYTES: Final[int] = 32
SCRYPT_N: Final[int] = 2**15
SCRYPT_R: Final[int] = 8
SCRYPT_P: Final[int] = 1
MAX_SCRYPT_N: Final[int] = 2**17
MIN_PASSPHRASE: Final[int] = 8
MAX_BYTES: Final[int] = 512 * 1024 * 1024
MAX_LIST_VERIFY_BYTES: Final[int] = 64 * 1024 * 1024
#: Windows gives `st_ctime_ns` the creation time, which writing in place leaves as it was.
CTIME_IS_CHANGE_TIME: Final[bool] = os.name not in {"nt"}
HEADER_SCAN_BYTES: Final[int] = 8192
HEADER_DOUBLE_SCAN_BYTES: Final[int] = 2 * HEADER_SCAN_BYTES
HOP_TIMEOUT_S: Final[int] = 30
JOB_WAIT_TIMEOUT_S: Final[float] = 120.0
JOB_POLL_INTERVAL_S: Final[float] = 0.2
BACKUP_SUFFIX_BYTES: Final[int] = 6
MAX_PUBLISH_ATTEMPTS: Final[int] = 16
DAYS_PER_WEEK: Final[int] = 7
MAX_WEEKDAY: Final[int] = 6
# How far ahead of the clock a schedule's anchor may be before the clock counts as set back. The
# anchor is then put this far behind the clock, so a tick that fires at its own slot still runs.
CLOCK_STEP: Final[timedelta] = timedelta(minutes=5)
NONCE_HEX_BYTES: Final[int] = 16
STDERR_TAIL_CHARS: Final[int] = 200
FILE_PATTERN: Final[re.Pattern[str]] = re.compile(
    r"^ragon-backup-(\d{8}T\d{6}Z)(?:-[0-9a-f]{8,32})?\.bak$"
)
FOLDERS_PATTERN: Final[re.Pattern[str]] = re.compile(
    r"ragon-backup-\d{8}T\d{6}Z-[0-9a-f]{8,32}\.folders"
)
JOB_ID_PATTERN: Final[re.Pattern[str]] = re.compile(r"^[0-9a-f]{16}$")
TIME_PATTERN: Final[re.Pattern[str]] = re.compile(r"^([01]\d|2[0-3]):[0-5]\d$")
NODE_ID_PATTERN: Final[re.Pattern[str]] = re.compile(r"^[A-Za-z0-9][A-Za-z0-9-]{0,63}$")
WEEK: Final[str] = "week"
EVERY: Final[tuple[str, ...]] = ("day", WEEK)
WEEKDAYS: Final[tuple[str, ...]] = ("Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun")
KDF: Final[str] = "scrypt"
DATA: Final[str] = "data"
TIMEZONE: Final[str] = "UTC"
LINUX: Final[str] = "linux"
WINDOWS_OS_NAME: Final[str] = "nt"
SQLITE_OK: Final[str] = "ok"
STATE_DONE: Final[str] = "done"
BACKUP_NOW_ACTION: Final[str] = "backup.now"
RECORD_KEY: Final[str] = "record"
POLL_UNREACHABLE: Final[str] = "unreachable"
POLL_TERMINAL: Final[str] = "terminal"
POLL_FAILED: Final[str] = "failed"
POLL_OPEN: Final[str] = "open"
OPEN_JOB_STATES: Final[tuple[str, ...]] = ("queued", "running")
FINAL_JOB_STATES: Final[tuple[str, ...]] = ("done", "failed", "cancelled", "interrupted")
ALL_JOB_STATES: Final[frozenset[str]] = frozenset({*OPEN_JOB_STATES, *FINAL_JOB_STATES})
BUSY_REFUSALS: Final[frozenset[str]] = frozenset({"busy", "busy_now", "busy_unreadable"})
HARDLINK_FALLBACK_ERRNOS: Final[frozenset[int]] = frozenset(
    {errno.EOPNOTSUPP, errno.ENOTSUP, errno.ENOSYS, errno.EXDEV, errno.EPERM, errno.EINVAL}
)
MIN_MOUNTINFO_LEFT: Final[int] = 5
MIN_MOUNTINFO_RIGHT: Final[int] = 2
MAX_R: Final[int] = 16
MAX_P: Final[int] = 4
NODE_SECTIONS: Final[tuple[str, ...]] = ("accounts", "settings")
IDENTITY: Final[str] = "identity"
# An internal part of the encrypted accounts backup, never restored on its own.
ENTERPRISE_KEY: Final[str] = "enterprise-key"
SQLITE_SIDECARS: Final[tuple[str, ...]] = ("-journal", "-wal", "-shm")
FOLDERS: Final[str] = "folders"
AUTHORITY: Final[str] = "authority"
# The state's note of a primary whose restore on this machine has begun and is not complete: its
# node id, the folders its own files were moved to, the identity's files it was to write, and
# whether the authority's import had begun.
RESTORE_DUE: Final[str] = "restore_due"
RESTORE_FROM: Final[str] = "restore_from"
# The state's note of a CODEX_HOME other than the user's Ragon folder, whose sessions no backup
# holds. It is kept because the backup timer's environment does not carry the variable.
CUSTOM_HISTORY: Final[str] = "custom_history"
CUSTOM_HISTORY_LEFT_OUT: Final[str] = (
    "the sessions and Ask results under CODEX_HOME {path}; copy that folder yourself"
)
SECTIONS: Final[tuple[str, ...]] = (*NODE_SECTIONS, IDENTITY, FOLDERS, AUTHORITY)
SECTION_NAMES: Final[dict[str, str]] = {
    IDENTITY: "the pairing with its nodes",
    FOLDERS: "users' folders",
    AUTHORITY: "certificate authority",
}
OWN_NAME: Final[str] = "this-node"
UNIT_NAME: Final[str] = "ragon-admin-backup"
TIMER_UNIT: Final[str] = f"{UNIT_NAME}.timer"
SERVICE_UNIT: Final[str] = f"{UNIT_NAME}.service"
MOUNTINFO_PATH: Final[Path] = Path("/proc/self/mountinfo")
UNIT_QUOTED_CHARS: Final[str] = '"\\'
BACKUP_ACTIONS: Final[tuple[str, ...]] = (
    "backup.status",
    "backup.destinations",
    "backup.destination",
    "backup.set",
    "backup.now",
    "backup.restore",
)
MEMBER_BACKUP_ACTIONS: Final[frozenset[str]] = frozenset({"backup.destinations", "backup.now"})
PLATFORM_NAMES: Final[dict[str, str]] = {"linux": "Linux", "darwin": "macOS", "win32": "Windows"}

OTHER_HOMES_LEFT_OUT: Final[str] = (
    "the folders of {count} users with a Linux account of their own, their sessions and Ask results"
    " included; copy those homes yourself"
)

MESSAGES: Final[dict[str, str]] = {
    "backup.passphrase_short": "The backup passphrase must be at least 8 characters.",
    "backup.not_listed": "That place is not one of the backup destinations.",
    "backup.replaced": "The backup share was unmounted or replaced.",
    "backup.no_destination": "No backup destination is set yet.",
    "backup.no_key": "This node holds no backup key yet; set the destination first.",
    "backup.bad_schedule": "The schedule is every day or every week, at a UTC time such as 02:30.",
    "backup.timer_failed": "The scheduled backup timer could not be started.",
    "backup.platform": "This node runs {platform}; this action needs Linux for now.",
    "backup.remote_platform": "This node runs {platform}; remote node backups need Linux for now.",
    "backup.not_a_backup": "This is not a backup file.",
    "backup.name_mismatch": "The backup file's name does not match its recorded timestamp.",
    "backup.unknown": "That backup is not in the destination.",
    "backup.unknown_node": "This fleet does not know that node.",
    "backup.no_hop": "Another node's backups can only run through the primary's hop.",
    "backup.no_admin": "An authenticated admin account is required to run backups on another node.",
    "backup.job_timeout": "Timed out waiting for the member node's backup job to finish.",
    "backup.job_unknown": "state unknown: node unreachable",
    "backup.busy": "{holder} is running {running} on this node since {since}.",
    "backup.wrong_passphrase": "The passphrase is wrong or the file was changed.",
    "backup.need_passphrase": "This node does not hold the backup key; the passphrase is needed.",
    "backup.too_large": "The backup is too large.",
    "backup.written": "Backed up to {destination}: {file}.",
    "backup.restored": "Restored accounts and settings from {file} (created {created_at}).",
    "backup.restored_primary": "Restored {what} from {file} (created {created_at}).",
    "backup.left_out": " Not in this backup: {why}.",
    "backup.not_restored": " Not restored: {why}.",
    "backup.discovery_stale": (
        "Could not refresh discovery. Check the installed node service record and retry the restore."
    ),
    "backup.discovery_no_id": (
        "Could not refresh discovery. The restored node ID is unavailable. Retry the restore."
    ),
    "backup.folders_kept": " {count} files in the users' folders were there already and were kept.",
    "backup.company_carried": " Company sign-in setup was carried over.",
    "backup.company_setup": " Set up company sign-in again. This backup lacks the required key.",
    "backup.set_aside": " The identity files this machine had were moved to {folder}.",
    "backup.later_certificates": (
        " The old primary's certificate is revoked. Certificates that it or a node was given"
        " after this backup was made are not known here: they cannot be revoked and stay valid"
        " until they end, a node's also after it got a new one. A node that was removed after it"
        " is accepted again: remove it again. Keep the old machine off and erase it."
    ),
    "backup.nodes_missed": " These nodes have not got the new revocation list yet: {why}.",
    "backup.failed": "The backup failed: {why}",
}

Applier = Callable[[bytes], None]


class AdminBackups:
    """Backup destination, key, schedule, run and restore for one node (and fleet ``backup.now``)."""

    _PROCESS_LOCKS_GUARD: ClassVar[threading.Lock] = threading.Lock()
    _PROCESS_LOCKS: ClassVar[dict[str, threading.Lock]] = {}

    class Wire:
        """Primary ``FleetTransport`` over ``NodePairing`` and signed ``NodeAdminHop`` envelopes."""

        def __init__(self, backups: AdminBackups) -> None:
            """Bind this wire to ``backups`` for pairing records, signing key and lock state."""
            self._backups = backups

        @contextlib.contextmanager
        def lock(self, node: str, action: str) -> Iterator[None]:
            """Hold this primary's per-member change lock for ``node`` while ``action`` runs."""
            from dreamference.admin.fleet_busy_error import FleetBusyError

            if not NODE_ID_PATTERN.fullmatch(node):
                raise BackupError(MESSAGES["backup.unknown_node"])
            lock_dir = self._backups.state_dir / "locks"
            lock_dir.mkdir(parents=True, exist_ok=True, mode=0o700)
            lock_path = lock_dir / f"{node}.lock"
            if not self._backups._has_os_file_lock():
                guard = self._backups._process_lock(lock_path)
                if not guard.acquire(blocking=False):
                    raise FleetBusyError("admin", action, "")
                try:
                    yield
                finally:
                    guard.release()
                return
            actor = self._backups._acting_admin()
            holder_name = (actor or {}).get("username") or (actor or {}).get("id") or "admin"
            fd = os.open(lock_path, os.O_RDWR | os.O_CREAT, 0o600)
            with os.fdopen(fd, "r+", encoding="utf-8") as handle:
                try:
                    FileLock.lock(handle, wait=False)
                except BlockingIOError as error:
                    handle.seek(0)
                    try:
                        held = json.loads(handle.read())
                    except ValueError:
                        held = {}
                    raise FleetBusyError(
                        str(held.get("holder") or "admin"),
                        str(held.get("running") or action),
                        str(held.get("since") or ""),
                    ) from error
                try:
                    since = self._backups.clock().astimezone(UTC).isoformat()
                    handle.seek(0)
                    handle.truncate()
                    handle.write(
                        json.dumps({"holder": holder_name, "running": action, "since": since})
                    )
                    handle.flush()
                    yield
                finally:
                    FileLock.unlock(handle)

        def _envelope(
            self,
            node: str,
            action: str,
            inputs: Mapping[str, object],
            *,
            verb: str = "",
        ) -> tuple[dict[str, object] | None, str | None]:
            from dreamference.accounts.accounts_envelope_jwt import AccountsEnvelopeJwt
            from dreamference.accounts.accounts_jwt import KEY_FILE
            from dreamference.node.node_admin_hop import (
                ADMIN_ACTION,
                ADMIN_JOB,
                ENVELOPE_ISSUER,
                ENVELOPE_LIFETIME_S,
                START,
                NodeAdminHop,
            )

            admin = self._backups._acting_admin()
            if admin is None or not (admin.get("id") and admin.get("username")):
                return None, MESSAGES["backup.no_admin"]
            signing_key = self._backups.accounts_path.parent / KEY_FILE
            if not signing_key.is_file():
                return None, MESSAGES["backup.no_hop"]
            now = int(time.time())
            payload = dict(inputs)
            operation = f"{ADMIN_JOB}.{verb}" if verb else ADMIN_ACTION
            act_claim = operation if verb and verb != START else action
            claims: dict[str, object] = {
                "iss": ENVELOPE_ISSUER,
                "sub": admin["id"],
                "name": admin["username"],
                "op": operation,
                "node": node,
                "act": act_claim,
                "ih": NodeAdminHop.hop_hash(action, payload),
                "th": "",
                "nonce": secrets.token_hex(NONCE_HEX_BYTES),
                "iat": now,
                "exp": now + ENVELOPE_LIFETIME_S,
            }
            request_key = secrets.token_hex(32) if verb == START else None
            if request_key is not None:
                claims["rk"] = request_key
            envelope: dict[str, object] = {
                "token": AccountsEnvelopeJwt.open(signing_key.parent, "").sign(claims),
                "action": action,
                "inputs": payload,
                "admin": {"id": admin["id"], "username": admin["username"]},
                "ticket": "",
            }
            if request_key is not None:
                envelope["requestKey"] = request_key
            return envelope, None

        def _try_ssh(
            self, record: dict[str, object], request: str, envelope: Mapping[str, object]
        ) -> tuple[dict[str, object], bool]:
            from dreamference.node.node_pairing import NodePairing

            try:
                command = NodePairing.ssh_command(record, request)
                done = subprocess.run(
                    command,
                    input=json.dumps(dict(envelope), ensure_ascii=True),
                    capture_output=True,
                    text=True,
                    timeout=HOP_TIMEOUT_S,
                    check=False,
                )
            except (OSError, LookupError, subprocess.SubprocessError) as error:
                NodePairing.forget_resolved()
                return {"ok": False, "summary": str(error) or MESSAGES["backup.no_hop"]}, False
            if done.returncode != 0:
                NodePairing.forget_resolved()
                detail = done.stderr.strip()[-STDERR_TAIL_CHARS:]
                return {"ok": False, "summary": detail or MESSAGES["backup.no_hop"]}, False
            if not done.stdout.strip():
                NodePairing.forget_resolved()
                return {"ok": False, "summary": MESSAGES["backup.no_hop"]}, False
            return self._parse_reply(done.stdout), True

        def _call_ssh(
            self, record: dict[str, object], request: str, envelope: Mapping[str, object]
        ) -> dict[str, object]:
            answer, _ = self._try_ssh(record, request, envelope)
            return answer

        def _index_home(self) -> Path | None:
            return None if self._backups.home == Path.home().resolve() else self._backups.home

        @staticmethod
        def _valid_member_record(record: object, *, node: str, job_id: str, action: str) -> bool:
            if not isinstance(record, Mapping):
                return False
            return (
                record.get("id") == job_id
                and record.get("node") == node
                and record.get("action") == action
                and isinstance(state := record.get("state"), str)
                and state in ALL_JOB_STATES
            )

        def _record_member_job(
            self, record: Mapping[str, object], *, node: str, job_id: str, action: str
        ) -> bool:
            from dreamference.admin.jobs import AdminJobs

            if not self._valid_member_record(record, node=node, job_id=job_id, action=action):
                return False
            with contextlib.suppress(OSError, ValueError):
                AdminJobs.index_record(record, home=self._index_home())
                return True
            return False

        def _mark_member_unknown(self, node: str, job_id: str) -> None:
            from dreamference.admin.jobs import AdminJobs

            with contextlib.suppress(OSError, ValueError):
                AdminJobs.index_unknown(node, job_id, home=self._index_home())

        @staticmethod
        def _terminal_job_answer(job_id: str, record: Mapping[str, object]) -> dict[str, object]:
            state = str(record.get("state") or "")
            raw_result = record.get("result")
            result = raw_result if isinstance(raw_result, Mapping) else {}
            if state == STATE_DONE and result.get("ok", True) is not False:
                raw_fields = result.get("fields")
                fields = dict(raw_fields) if isinstance(raw_fields, Mapping) else {}
                summary = str(result.get("summary") or "Done.")
                return {"ok": True, "job": job_id, "summary": summary, "fields": fields}
            summary = str(
                result.get("summary")
                or result.get("error")
                or record.get("note")
                or f"Backup job {state or 'failed'}."
            )
            return {"ok": False, "job": job_id, "state": state, "summary": summary, "fields": {}}

        @staticmethod
        def _start_failure(started: Mapping[str, object]) -> dict[str, object]:
            refused = started.get("refused")
            busy = bool(started.get("busy")) or refused in BUSY_REFUSALS
            reply: dict[str, object] = {
                "ok": False,
                "summary": str(started.get("summary") or MESSAGES["backup.no_hop"]),
            }
            if busy:
                reply["busy"] = True
            if isinstance(refused, str):
                reply["refused"] = refused
            return reply

        def _poll_once(
            self, record: dict[str, object], node: str, job_id: str, action: str
        ) -> tuple[str, dict[str, object]]:
            from dreamference.node.node_admin_hop import ADMIN_JOB, STATUS

            status_action = f"{ADMIN_JOB}.{STATUS}"
            status_env, status_why = self._envelope(
                node, status_action, {"job": job_id}, verb=STATUS
            )
            if status_env is None:
                return POLL_FAILED, {
                    "ok": False,
                    "job": job_id,
                    "summary": status_why or MESSAGES["backup.no_hop"],
                }
            polled, reachable = self._try_ssh(record, f"{ADMIN_JOB} {STATUS} {job_id}", status_env)
            if not reachable:
                self._mark_member_unknown(node, job_id)
                return POLL_UNREACHABLE, {
                    "ok": False,
                    "job": job_id,
                    "state": "unknown",
                    "unknown": True,
                    "summary": MESSAGES["backup.job_unknown"],
                }
            if polled.get("ok") is not True:
                return POLL_FAILED, {
                    "ok": False,
                    "job": job_id,
                    "summary": str(polled.get("summary") or MESSAGES["backup.no_hop"]),
                }
            polled_rec = polled.get(RECORD_KEY)
            if not isinstance(polled_rec, Mapping) or not self._record_member_job(
                polled_rec, node=node, job_id=job_id, action=action
            ):
                return POLL_FAILED, {
                    "ok": False,
                    "job": job_id,
                    "summary": MESSAGES["backup.no_hop"],
                }
            kind = POLL_TERMINAL if polled_rec["state"] in FINAL_JOB_STATES else POLL_OPEN
            return kind, dict(polled_rec)

        def refresh_member_job(
            self, node: str, job_id: str, action: str = BACKUP_NOW_ACTION
        ) -> dict[str, object]:
            """Read one member job via ``admin-job status`` and reconcile the primary index."""
            reason = self._backups._remote_platform_reason()
            if reason is not None:
                return {"ok": False, "greyed": True, "reason": reason, "summary": reason}
            if not (NODE_ID_PATTERN.fullmatch(node) and JOB_ID_PATTERN.fullmatch(job_id)):
                return {"ok": False, "summary": MESSAGES["backup.no_hop"]}
            record = next(
                (item for item in self._backups._paired_records() if item.get("node") == node),
                None,
            )
            if record is None:
                return {"ok": False, "summary": MESSAGES["backup.no_hop"]}
            kind, answer = self._poll_once(record, node, job_id, action)
            if kind in (POLL_TERMINAL, POLL_OPEN):
                return {"ok": True, RECORD_KEY: answer}
            return answer

        def _poll_member_job(
            self, record: dict[str, object], node: str, job_id: str, action: str
        ) -> dict[str, object]:
            deadline = time.monotonic() + JOB_WAIT_TIMEOUT_S
            last_unreachable: dict[str, object] | None = None
            while True:
                kind, answer = self._poll_once(record, node, job_id, action)
                if kind == POLL_TERMINAL:
                    return self._terminal_job_answer(job_id, answer)
                if kind == POLL_FAILED:
                    return answer
                last_unreachable = answer if kind == POLL_UNREACHABLE else None
                if time.monotonic() >= deadline:
                    if last_unreachable is not None:
                        return last_unreachable
                    return {"ok": False, "job": job_id, "summary": MESSAGES["backup.job_timeout"]}
                self._backups.poll_sleep(JOB_POLL_INTERVAL_S)

        def _seed_started_job(
            self,
            started: Mapping[str, object],
            start_env: Mapping[str, object],
            node: str,
            job_id: str,
            action: str,
        ) -> dict[str, object] | None:
            if RECORD_KEY in started and started[RECORD_KEY] is not None:
                job_record = started[RECORD_KEY]
                if not isinstance(job_record, Mapping) or not self._record_member_job(
                    job_record, node=node, job_id=job_id, action=action
                ):
                    return {"ok": False, "summary": MESSAGES["backup.no_hop"]}
                if job_record.get("state") in FINAL_JOB_STATES:
                    return self._terminal_job_answer(job_id, job_record)
                return None
            stamp = (
                self._backups.clock()
                .astimezone(UTC)
                .isoformat(timespec="seconds")
                .replace("+00:00", "Z")
            )
            seed_record: dict[str, object] = {
                "id": job_id,
                "node": node,
                "action": action,
                "admin": start_env.get("admin"),
                "started": stamp,
                "ended": None,
                "state": "queued",
            }
            self._record_member_job(seed_record, node=node, job_id=job_id, action=action)
            return None

        def _run_member_job(
            self, record: dict[str, object], node: str, action: str, inputs: Mapping[str, object]
        ) -> dict[str, object]:
            from dreamference.node.node_admin_hop import ADMIN_JOB, START

            start_env, why = self._envelope(node, action, inputs, verb=START)
            if start_env is None:
                return {"ok": False, "summary": why or MESSAGES["backup.no_hop"]}
            started, reachable = self._try_ssh(record, f"{ADMIN_JOB} {START}", start_env)
            if not reachable or started.get("ok") is not True:
                return self._start_failure(started)
            job_id = started.get("job")
            if not isinstance(job_id, str) or not JOB_ID_PATTERN.fullmatch(job_id):
                return {"ok": False, "summary": MESSAGES["backup.no_hop"]}
            immediate = self._seed_started_job(started, start_env, node, job_id, action)
            if immediate is not None:
                return immediate
            return self._poll_member_job(record, node, job_id, action)

        def run(self, node: str, action: str, inputs: Mapping[str, object]) -> Mapping[str, object]:
            """Send one signed backup operation (`admin-action` read or `admin-job` change)."""
            reason = self._backups._remote_platform_reason()
            if reason is not None:
                return {"ok": False, "greyed": True, "reason": reason, "summary": reason}
            if action not in MEMBER_BACKUP_ACTIONS:
                return {"ok": False, "summary": MESSAGES["backup.no_hop"]}
            record = next(
                (item for item in self._backups._paired_records() if item.get("node") == node),
                None,
            )
            if record is None:
                return {"ok": False, "summary": MESSAGES["backup.no_hop"]}
            if action == BACKUP_NOW_ACTION:
                return self._run_member_job(record, node, action, inputs)
            from dreamference.node.node_admin_hop import ADMIN_ACTION

            envelope, why = self._envelope(node, action, inputs)
            if envelope is None:
                return {"ok": False, "summary": why or MESSAGES["backup.no_hop"]}
            return self._call_ssh(record, ADMIN_ACTION, envelope)

        @staticmethod
        def _parse_reply(stdout: str) -> dict[str, object]:
            try:
                answer = json.loads(stdout.strip().splitlines()[-1])
            except (ValueError, IndexError):
                return {"ok": False, "summary": MESSAGES["backup.no_hop"]}
            if not isinstance(answer, dict) or not isinstance(answer.get("ok"), bool):
                return {"ok": False, "summary": MESSAGES["backup.no_hop"]}
            return answer

    def __init__(  # noqa: PLR0913 - tests inject mount, clock, timer and fleet seams
        self,
        home: Path | None = None,
        *,
        is_mount: Callable[[Path], bool] | None = None,
        mount_source: Callable[[Path], str | None] | None = None,
        clock: Callable[[], datetime] | None = None,
        systemctl: Callable[[Sequence[str]], int] | None = None,
        node_id: str | None = None,
        fleet_nodes: Callable[[], Sequence[str]] | None = None,
        transport: FleetTransport | None = None,
        admin: Mapping[str, str] | None = None,
        poll_sleep: Callable[[float], None] | None = None,
    ) -> None:
        """Bind the class to a home directory and optional test seams.

        Args:
            home: The user's home; the real one by default.
            is_mount: Tells whether a folder under a backup root is a mounted share.
            mount_source: Returns the mounted source identity for a resolved path, if any.
            clock: The current time (UTC); tests pass a fixed one.
            systemctl: Runs ``systemctl --user`` arguments and returns the exit code.
            node_id: Override of this node's id; read from ``node-id`` under ``home`` when absent.
            fleet_nodes: Known fleet node ids; read from paired node records when absent.
            transport: The primary's ``FleetTransport`` for reaching paired member nodes.
            admin: Initiating admin ``{"id", "username"}`` for signed fleet hop envelopes.
            poll_sleep: Sleep function between ``admin-job status`` polls; ``time.sleep`` by default.
        """
        self.home = (home or Path.home()).resolve()
        self.is_mount = is_mount or os.path.ismount
        self.mount_source = mount_source or self._proc_mount_source
        self.clock = clock or (lambda: datetime.now(UTC))
        self.systemctl = systemctl or self.run_systemctl
        self._node_id = node_id
        self._fleet_nodes = fleet_nodes
        self._admin = dict(admin) if admin is not None else None
        self.poll_sleep = poll_sleep or time.sleep
        self.transport: FleetTransport | None = (
            transport if transport is not None else self.Wire(self)
        )

    # ---- places and mount identity ----------------------------------------------------------

    @property
    def state_dir(self) -> Path:
        """The node's backup state: the key file and the stored choices."""
        return self.home / ".local" / "share" / "dreamference" / "admin" / "backup"

    @property
    def own_folder(self) -> Path:
        """The node's own backup folder, always offered."""
        return self.home / ".local" / "share" / "dreamference" / "backups"

    @property
    def accounts_path(self) -> Path:
        """The account store."""
        return self.home / ".local" / "share" / "dreamference" / "accounts" / "accounts.db"

    @property
    def settings_path(self) -> Path:
        """The settings file."""
        return self.home / ".config" / "dreamference" / "config.toml"

    @property
    def unit_dir(self) -> Path:
        """The user's systemd unit directory under ``home``."""
        return self.home / ".config" / "systemd" / "user"

    def own_node_id(self) -> str:
        """This node's id from ``~/.config/dreamference/node-id``, or ``this-node`` when unset."""
        if self._node_id:
            return self._node_id
        try:
            raw = (self.home / ".config" / "dreamference" / "node-id").read_text(encoding="utf-8")
        except OSError:
            return OWN_NAME
        text = raw.strip()
        return text if NODE_ID_PATTERN.match(text) else OWN_NAME

    def _paired_records(self) -> list[dict[str, object]]:
        """Paired member records under ``self.home / .config / dreamference / nodes``."""
        nodes_dir = self.home / ".config" / "dreamference" / "nodes"
        if not nodes_dir.is_dir():
            return []
        records: list[dict[str, object]] = []
        for entry in sorted(nodes_dir.glob("*.json")):
            try:
                doc = json.loads(entry.read_text(encoding="utf-8"))
            except (OSError, ValueError):
                continue
            if (
                isinstance(doc, dict)
                and NODE_ID_PATTERN.fullmatch(str(doc.get("node") or ""))
                and doc.get("name")
            ):
                records.append(doc)
        return sorted(records, key=lambda item: str(item.get("name", "")))

    @classmethod
    def _process_lock(cls, key: Path) -> threading.Lock:
        resolved = str(key.resolve())
        with cls._PROCESS_LOCKS_GUARD:
            lock = cls._PROCESS_LOCKS.get(resolved)
            if lock is None:
                lock = threading.Lock()
                cls._PROCESS_LOCKS[resolved] = lock
            return lock

    @staticmethod
    def _has_os_file_lock() -> bool:
        from dreamference.config import file_lock

        return file_lock.fcntl is not None or file_lock.msvcrt is not None

    def _effective_platform(self) -> str:
        runner_mod = sys.modules.get("dreamference.admin.runner")
        override = (
            runner_mod.AdminRunner.current_platform()
            if runner_mod is not None and hasattr(runner_mod.AdminRunner, "current_platform")
            else None
        )
        return override or sys.platform

    def _remote_platform_reason(self) -> str | None:
        plat = self._effective_platform()
        if plat != LINUX:
            label = PLATFORM_NAMES.get(plat, plat)
            return MESSAGES["backup.remote_platform"].format(platform=label)
        try:
            import fcntl as _fcntl
        except ImportError:
            _fcntl = None  # type: ignore[assignment]
        if _fcntl is None:
            return MESSAGES["backup.remote_platform"].format(platform=PLATFORM_NAMES["win32"])
        return None

    def _accounts_enabled(self) -> bool:
        try:
            data = toml_reader.loads(self.settings_path.read_text(encoding="utf-8"))
        except (OSError, toml_reader.TOMLDecodeError):
            return True
        accounts = data.get("accounts")
        if isinstance(accounts, dict) and isinstance(accounts.get("enabled"), bool):
            return bool(accounts["enabled"])
        return True

    def _acting_admin(self) -> dict[str, str] | None:
        from dreamference.accounts.accounts_store import ROLE_ADMIN, AccountsStore

        raw = self._admin
        if raw is None:
            runner_mod = sys.modules.get("dreamference.admin.runner")
            if runner_mod is not None:
                raw = runner_mod.AdminRunner.current_admin()
        if not self._accounts_enabled():
            owner = {"id": "owner", "username": "owner"}
            valid = raw is None or (
                raw.get("id") == owner["id"]
                and raw.get("username") in (None, "", owner["username"])
            )
            return owner if valid else None
        if not raw or not (admin_id := raw.get("id")):
            return None
        try:
            account = AccountsStore.read_active_user(self.accounts_path, admin_id)
        except (sqlite3.Error, IndexError):
            return None
        if not account or account["role"] != ROLE_ADMIN or account["service"]:
            return None
        name = account["username"]
        if (
            not isinstance(name, str)
            or not name.strip()
            or raw.get("username") not in (None, "", name)
        ):
            return None
        return {"id": admin_id, "username": name}

    def read_member_job(self, job_id: object) -> dict[str, object]:
        """Resolve the job from the primary index before sending a signed status read."""
        from dreamference.admin.jobs import AdminJobs

        missing = {"ok": False, "refused": "no_job"}
        if not isinstance(job_id, str) or not JOB_ID_PATTERN.fullmatch(job_id):
            return missing
        wire = self.Wire(self)
        matches = [e for e in AdminJobs.index_entries(wire._index_home()) if e.get("id") == job_id]
        if len(matches) != 1 or matches[0].get("action") != BACKUP_NOW_ACTION:
            return missing
        entry = matches[0]
        node = entry.get("node")
        if not isinstance(node, str) or node == self.own_node_id() or AdminJobs.read(job_id):
            return missing
        answer = wire.refresh_member_job(node, job_id)
        if answer.get("unknown") is True and entry.get("state") in OPEN_JOB_STATES:
            return {"ok": True, RECORD_KEY: {**entry, "state": "unknown", "unknown": True}}
        return answer

    def known_nodes(self) -> list[str]:
        """The node ids ``backup.destinations`` and ``backup.now`` know on this node."""
        own = self.own_node_id()
        if self._fleet_nodes is not None:
            return list(dict.fromkeys([own, *self._fleet_nodes()]))
        paired = [str(record["node"]) for record in self._paired_records()]
        return list(dict.fromkeys([own, *paired]))

    def roots(self) -> list[Path]:
        """The roots of mounted shares: ``[admin] backup_roots`` of the settings file."""
        try:
            data = toml_reader.loads(self.settings_path.read_text(encoding="utf-8"))
        except (OSError, toml_reader.TOMLDecodeError):
            return []
        raw = data.get("admin", {}).get("backup_roots", [])
        if not isinstance(raw, list):
            return []
        return [Path(item) for item in raw if isinstance(item, str) and Path(item).is_absolute()]

    @staticmethod
    def _plain(path: Path) -> bool:
        """True when the folder's last component is not a link out of its parent."""
        parent = path.parent.resolve()
        return path.is_dir() and not path.is_symlink() and path.resolve() == parent / path.name

    @staticmethod
    def _unescape_mountinfo(text: str) -> str:
        return (
            text.replace(r"\040", " ")
            .replace(r"\011", "\t")
            .replace(r"\012", "\n")
            .replace(r"\134", "\\")
        )

    @classmethod
    def _proc_mount_source(cls, resolved: Path) -> str | None:
        """The ``fstype:source:root`` of the mount whose mountpoint equals ``resolved``, if any."""
        target = str(resolved)
        found: str | None = None
        try:
            lines = MOUNTINFO_PATH.read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError:
            return None
        for line in lines:
            left, sep, right = line.partition(" - ")
            if not sep:
                continue
            left_parts = left.split(" ")
            right_parts = right.split(" ")
            if len(left_parts) < MIN_MOUNTINFO_LEFT or len(right_parts) < MIN_MOUNTINFO_RIGHT:
                continue
            if cls._unescape_mountinfo(left_parts[4]) == target:
                root = cls._unescape_mountinfo(left_parts[3])
                fstype = cls._unescape_mountinfo(right_parts[0])
                source = cls._unescape_mountinfo(right_parts[1])
                found = f"{fstype}:{source}:{root}"
        return found

    def _mount_info(self, path: Path) -> dict[str, Any]:
        """Identity of a destination directory: resolved path, device, root inode and mount source."""
        resolved = path.resolve()
        info = resolved.stat()
        return {
            "path": str(resolved),
            "dev": info.st_dev,
            "ino": info.st_ino,
            "source": self.mount_source(resolved),
        }

    def places(self) -> dict[str, Path]:
        """The places a backup may go, by the plain name the picker shows.

        Returns:
            ``OWN_NAME`` for the node's own folder, then each mounted share directly under a backup
            root by its folder name (a repeated name or ``OWN_NAME`` is left out).
        """
        found = {OWN_NAME: self.own_folder}
        for root in self.roots():
            try:
                children = sorted(root.iterdir())
            except OSError:
                continue
            for child in children:
                if child.name not in found and self._plain(child) and self.is_mount(child):
                    found[child.name] = child
        begun = self._restore_from()
        if begun is not None:
            found.setdefault(*begun)
        return found

    def destinations(self) -> list[str]:
        """The names a backup may go to on this node (``backup.destinations``)."""
        return list(self.places())

    def destinations_for(self, node: str | None = None) -> dict[str, Any]:
        """Answer ``backup.destinations`` for ``node`` (this node or a paired member over the hop)."""
        own = self.own_node_id()
        target = own if not node else str(node)
        if target != OWN_NAME and target not in self.known_nodes():
            raise BackupError(MESSAGES["backup.unknown_node"])
        if target in (own, OWN_NAME):
            return {
                "summary": "backup.destinations",
                "fields": {"node": own, "items": self.destinations()},
            }
        if self.transport is None:
            raise BackupError(MESSAGES["backup.no_hop"])
        answer = dict(self.transport.run(target, "backup.destinations", {"node": target}))
        if not answer.get("ok"):
            if answer.get("greyed") is True and isinstance(answer.get("reason"), str):
                return {
                    "ok": False,
                    "summary": answer["reason"],
                    "fields": {},
                    "greyed": True,
                    "reason": answer["reason"],
                }
            raise BackupError(str(answer.get("summary") or MESSAGES["backup.no_hop"]))
        items = answer.get("fields", {}).get("items", [])
        return {"summary": "backup.destinations", "fields": {"node": target, "items": list(items)}}

    def check_destination(self, choice: str) -> Path:
        """Check a choice against the list as it is now.

        Args:
            choice: One name of ``destinations()``; a path is never one.

        Returns:
            The folder to write into.

        Raises:
            BackupError: The choice is not listed, or is not a plain folder any more.
        """
        path = self.places().get(choice) if isinstance(choice, str) else None
        if path is None:
            raise BackupError(MESSAGES["backup.not_listed"])
        if path == self.own_folder:
            path.mkdir(parents=True, exist_ok=True, mode=0o700)
        if not self._plain(path):
            raise BackupError(MESSAGES["backup.not_listed"])
        return path

    def check_stored_destination(self) -> Path:
        """Check that the stored destination is still listed and its share was not replaced."""
        state = self._state()
        choice = state.get("destination")
        if not choice or not isinstance(choice, str):
            raise BackupError(MESSAGES["backup.no_destination"])
        expected = state.get("destination_mount")
        begun = self._restore_from()
        if begun is not None and begun[0] == choice and self._mount_info(begun[1]) == expected:
            return begun[1]
        folder = self.check_destination(choice)
        if choice == OWN_NAME:
            if isinstance(expected, dict) and expected.get("path") != str(folder.resolve()):
                raise BackupError(MESSAGES["backup.replaced"])
            return folder
        if not isinstance(expected, dict) or self._mount_info(folder) != expected:
            raise BackupError(MESSAGES["backup.replaced"])
        return folder

    # ---- the key ----------------------------------------------------------------------------

    @staticmethod
    def _derive(passphrase: str, salt: bytes, n: int, r: int, p: int) -> bytes:
        from cryptography.hazmat.primitives.kdf.scrypt import Scrypt

        return Scrypt(salt=salt, length=32, n=n, r=r, p=p).derive(passphrase.encode("utf-8"))

    @staticmethod
    def fingerprint(key: bytes) -> str:
        """A short name for a key that does not reveal it."""
        return hashlib.sha256(b"ragon-backup-key-id" + key).hexdigest()[:16]

    @property
    def _key_path(self) -> Path:
        return self.state_dir / "key.json"

    @property
    def _state_path(self) -> Path:
        return self.state_dir / "state.json"

    def _write_private(self, path: Path, data: bytes) -> None:
        """Write a file atomically with mode 0600."""
        path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        fd, name = tempfile.mkstemp(dir=path.parent, prefix=".tmp-")
        try:
            if hasattr(os, "fchmod"):
                os.fchmod(fd, 0o600)
            with os.fdopen(fd, "wb") as handle:
                handle.write(data)
                # On disk before it gets its name: a power cut must not leave it empty.
                handle.flush()
                os.fsync(handle.fileno())
            Path(name).chmod(0o600)
            Path(name).replace(path)
        except BaseException:
            Path(name).unlink(missing_ok=True)
            raise

    @staticmethod
    def _link_or_rename(staged: Path, path: Path) -> None:
        """Give the synced file its name in one step; an error leaves nothing under that name."""
        if os.name == WINDOWS_OS_NAME:
            staged.rename(path)
            return
        try:
            os.link(staged, path)
        except FileExistsError:
            raise
        except OSError as link_error:
            if link_error.errno not in HARDLINK_FALLBACK_ERRNOS:
                raise
            from dreamference.advisor.rename_new import rename_new

            # Never a copy made under the final name: a power cut would leave it half written.
            try:
                rename_new(str(staged), str(path))
            except OSError as rename_error:
                if rename_error.errno not in HARDLINK_FALLBACK_ERRNOS:
                    raise
                # The last way, for a folder that can do neither: a look, then a plain rename. The
                # random part of a backup's name keeps another writer from taking it in between.
                if os.path.lexists(path):
                    raise FileExistsError(errno.EEXIST, os.strerror(errno.EEXIST), path) from None
                staged.rename(path)
            return
        staged.unlink(missing_ok=True)

    def _publish_exclusive(self, path: Path, data: bytes) -> None:
        """Publish ``data`` at ``path`` with mode 0600 without ever overwriting an existing file."""
        path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        fd, tmp_name = tempfile.mkstemp(dir=path.parent, prefix=".tmp-")
        staged = Path(tmp_name)
        try:
            if hasattr(os, "fchmod"):
                os.fchmod(fd, 0o600)
            with os.fdopen(fd, "wb") as handle:
                handle.write(data)
                handle.flush()
                os.fsync(handle.fileno())
            staged.chmod(0o600)
            self._link_or_rename(staged, path)
        except BaseException:
            staged.unlink(missing_ok=True)
            raise

    @staticmethod
    def _new_file_suffix() -> str:
        return secrets.token_hex(BACKUP_SUFFIX_BYTES)

    def _save_key(self, key: bytes, salt: bytes) -> str:
        fp = self.fingerprint(key)
        doc = {
            "key": base64.b64encode(key).decode("ascii"),
            "salt": base64.b64encode(salt).decode("ascii"),
            "fingerprint": fp,
        }
        self._write_private(self._key_path, json.dumps(doc).encode("ascii"))
        return fp

    def held_key(self) -> tuple[bytes, bytes] | None:
        """The key this node holds, with the salt it came from, if any."""
        try:
            doc = json.loads(self._key_path.read_text(encoding="utf-8"))
            return base64.b64decode(doc["key"]), base64.b64decode(doc["salt"])
        except (OSError, ValueError, KeyError, TypeError):
            return None

    def _state(self) -> dict[str, Any]:
        try:
            doc = json.loads(self._state_path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return {}
        return doc if isinstance(doc, dict) else {}

    def last_run(self) -> dict[str, Any] | None:
        """How the last backup of this node ended (`at`, `ok`, `message`), or None before the first."""
        last = self._state().get("last")
        return last if isinstance(last, dict) else None

    def _save_state(self, state: Mapping[str, Any]) -> None:
        self._write_private(self._state_path, json.dumps(dict(state), sort_keys=True).encode())

    # ---- the choices and the systemd timer --------------------------------------------------

    def set_destination(self, choice: str, passphrase: str) -> dict[str, Any]:
        """Store the destination (with its mount identity) and keep the derived backup key.

        Args:
            choice: One entry of ``destinations()``.
            passphrase: The backup passphrase; never stored.

        Returns:
            ``{"summary", "fields"}``; the fields hold the destination and the key's fingerprint.

        Raises:
            BackupError: A short passphrase or a destination that is not listed.
        """
        if len(passphrase) < MIN_PASSPHRASE:
            raise BackupError(MESSAGES["backup.passphrase_short"])
        folder = self.check_destination(choice)
        mount = self._mount_info(folder)
        salt = os.urandom(SALT_BYTES)
        key = self._derive(passphrase, salt, SCRYPT_N, SCRYPT_R, SCRYPT_P)
        with self._run_lock():
            fp = self._save_key(key, salt)
            state = self._state()
            state["destination"] = choice
            state["destination_mount"] = mount
            self._save_state(state)
        summary = f"{choice} · key {fp}"
        if self._is_primary():
            from dreamference.admin.backup_authority import BackupAuthority

            sealed_with, problem = BackupAuthority.seal_with(passphrase)
            self._note_authority(sealed_with, problem)
            if problem:
                summary += MESSAGES["backup.left_out"].format(why=problem)
        return {"summary": summary, "fields": {"destination": choice, "fingerprint": fp}}

    @staticmethod
    def _unit_word(text: str) -> str:
        escaped = text.replace("%", "%%")
        if not any(ch.isspace() or ch in UNIT_QUOTED_CHARS for ch in escaped):
            return escaped
        return '"' + escaped.replace("\\", "\\\\").replace('"', '\\"') + '"'

    @classmethod
    def render_timer_units(
        cls, every: str, at: str, nxt: datetime, python_bin: str | None = None
    ) -> tuple[str, str]:
        """Render ``ragon-admin-backup.timer`` and ``ragon-admin-backup.service``."""
        exe = cls._unit_word(python_bin or sys.executable)
        day_prefix = f"{WEEKDAYS[nxt.astimezone(UTC).weekday()]} " if every == WEEK else ""
        calendar = f"{day_prefix}*-*-* {at}:00 UTC"
        timer = (
            f"[Unit]\nDescription=Ragon scheduled node backup ({every} at {at} UTC)\n\n"
            f"[Timer]\nOnCalendar={calendar}\nPersistent=true\n\n"
            "[Install]\nWantedBy=timers.target\n"
        )
        service = (
            "[Unit]\nDescription=Ragon scheduled node backup\n\n"
            "[Service]\nType=oneshot\n"
            f"ExecStart={exe} -m dreamference.admin.backups\n"
            "MemoryMax=512M\nMemorySwapMax=0\nNice=10\n"
            "LimitCORE=0\n"
        )
        return timer, UnitLogDirectives.inject(service, "admin")

    @classmethod
    def run_systemctl(cls, arguments: Sequence[str]) -> int:
        """Run ``systemctl --user`` on Linux; refuse with the platform reason elsewhere."""
        if sys.platform != LINUX:
            label = PLATFORM_NAMES.get(sys.platform, sys.platform)
            raise BackupError(MESSAGES["backup.platform"].format(platform=label))
        env = dict(os.environ)
        runtime = f"/run/user/{os.getuid()}"
        if not env.get("XDG_RUNTIME_DIR") and Path(runtime).is_dir():
            env["XDG_RUNTIME_DIR"] = runtime
        try:
            proc = subprocess.run(
                ["systemctl", "--user", *arguments],
                capture_output=True,
                text=True,
                env=env,
                timeout=30,
                check=False,
            )
        except OSError:
            return 1
        return proc.returncode

    def _safe_systemctl(self, arguments: Sequence[str]) -> None:
        with contextlib.suppress(BaseException):
            self.systemctl(arguments)

    def _prior_timer_units(self, prior_state: Mapping[str, Any]) -> tuple[str | None, str | None]:
        timer_path = self.unit_dir / TIMER_UNIT
        service_path = self.unit_dir / SERVICE_UNIT
        prior_timer = timer_path.read_text(encoding="utf-8") if timer_path.is_file() else None
        prior_service = service_path.read_text(encoding="utf-8") if service_path.is_file() else None
        if prior_timer is not None and prior_service is not None:
            return prior_timer, prior_service
        schedule = prior_state.get("schedule")
        prior_next = self._next_from_state(prior_state)
        if (
            isinstance(schedule, dict)
            and schedule.get("every") in EVERY
            and isinstance(schedule.get("at"), str)
            and TIME_PATTERN.match(schedule["at"])
            and prior_next is not None
        ):
            rendered_timer, rendered_service = self.render_timer_units(
                str(schedule["every"]), schedule["at"], prior_next
            )
            return prior_timer or rendered_timer, prior_service or rendered_service
        return prior_timer, prior_service

    def _rollback_schedule(
        self,
        kept: Mapping[Path, KeptCopy],
        *,
        had_prior_schedule: bool,
        reloaded: bool,
        enable_attempted: bool,
    ) -> None:
        """Puts back the timer, service and state files kept before the change."""
        timer_path = self.unit_dir / TIMER_UNIT
        service_path = self.unit_dir / SERVICE_UNIT
        state = kept[self._state_path]
        if had_prior_schedule:
            self._restore_kept(timer_path, kept[timer_path])
            self._restore_kept(service_path, kept[service_path])
            self._restore_kept(self._state_path, state)
            if reloaded or enable_attempted:
                self._safe_systemctl(["daemon-reload"])
                self._safe_systemctl(["enable", "--now", TIMER_UNIT])
            return
        if enable_attempted:
            self._safe_systemctl(["disable", "--now", TIMER_UNIT])
        self._restore_kept(timer_path, None)
        self._restore_kept(service_path, None)
        KeptCopy.drop_all([kept[timer_path], kept[service_path]])
        self._restore_kept(self._state_path, state)
        if reloaded or enable_attempted:
            self._safe_systemctl(["daemon-reload"])

    @staticmethod
    def _restore_kept(path: Path, kept: KeptCopy | None) -> None:
        """Puts the kept copy back, or removes a file that was not there.

        A copy that cannot go back stays beside the file.
        """
        with contextlib.suppress(OSError):
            if kept is None or not kept.put_back():
                path.unlink(missing_ok=True)

    @staticmethod
    def _compute_next_run(
        since: datetime, every: str, at: str, weekday: int | None = None
    ) -> datetime:
        hour, minute = (int(part) for part in at.split(":"))
        base = since.astimezone(UTC) if since.tzinfo else since.replace(tzinfo=UTC)
        due = base.replace(hour=hour, minute=minute, second=0, microsecond=0)
        if every == WEEK:
            anchor = base.weekday() if weekday is None else weekday
            due += timedelta(days=(anchor - due.weekday()) % DAYS_PER_WEEK)
            if due <= base:
                due += timedelta(days=DAYS_PER_WEEK)
        elif due <= base:
            due += timedelta(days=1)
        return due

    def set_schedule(self, every: str, at: str) -> dict[str, Any]:
        """Store the UTC schedule (``backup.set``) transactionally with the user timer."""
        if every not in EVERY or not isinstance(at, str) or not TIME_PATTERN.match(at):
            raise BackupError(MESSAGES["backup.bad_schedule"])
        with self._run_lock():
            return self._set_schedule_locked(every, at)

    def _set_schedule_locked(self, every: str, at: str) -> dict[str, Any]:
        now_utc = self.clock().astimezone(UTC)
        nxt = self._compute_next_run(now_utc, every, at)
        prior_state = self._state()
        prior_timer, prior_service = self._prior_timer_units(prior_state)
        had_prior_schedule = prior_timer is not None or isinstance(
            prior_state.get("schedule"), dict
        )
        timer, service = self.render_timer_units(every, at, nxt)
        timer_path = self.unit_dir / TIMER_UNIT
        service_path = self.unit_dir / SERVICE_UNIT
        self.unit_dir.mkdir(parents=True, exist_ok=True)
        reloaded = False
        enable_attempted = False
        earlier = {timer_path: prior_timer, service_path: prior_service, self._state_path: None}
        kept = KeptCopy.of(
            {p: None if text is None else text.encode() for p, text in earlier.items()}, sync=True
        )
        try:
            self._write_private(timer_path, timer.encode("utf-8"))
            self._write_private(service_path, service.encode("utf-8"))
            if self.systemctl(["daemon-reload"]) != 0:
                raise BackupError(MESSAGES["backup.timer_failed"])
            reloaded = True
            enable_attempted = True
            if self.systemctl(["enable", "--now", TIMER_UNIT]) != 0:
                raise BackupError(MESSAGES["backup.timer_failed"])
            state = dict(prior_state)
            state["schedule"] = {"every": every, "at": at}
            state["since"] = now_utc.isoformat()
            if every == WEEK:
                state["schedule_weekday"] = nxt.weekday()
            else:
                state.pop("schedule_weekday", None)
            self._note_history(state)
            self._save_state(state)
        except BaseException:
            self._rollback_schedule(
                kept,
                had_prior_schedule=had_prior_schedule,
                reloaded=reloaded,
                enable_attempted=enable_attempted,
            )
            raise
        KeptCopy.drop_all(kept.values())
        return {
            "summary": f"every {every} at {at} {TIMEZONE}",
            "fields": {
                "every": every,
                "at": at,
                "timezone": TIMEZONE,
                "next": nxt.isoformat(),
            },
        }

    def next_run(self) -> datetime | None:
        """When the scheduled run is next due (UTC), or None without a schedule."""
        return self._next_from_state(self._state())

    def _next_from_state(self, state: Mapping[str, Any]) -> datetime | None:
        schedule = state.get("schedule")
        if not isinstance(schedule, dict):
            return None
        every = schedule.get("every")
        at = schedule.get("at")
        if every not in EVERY or not isinstance(at, str) or not TIME_PATTERN.match(at):
            return None
        parsed = self._anchor(state)
        if parsed is None:
            return None
        raw_day = state.get("schedule_weekday")
        weekday = (
            raw_day
            if isinstance(raw_day, int)
            and not isinstance(raw_day, bool)
            and 0 <= raw_day <= MAX_WEEKDAY
            else None
        )
        back = self._set_back_to(parsed)
        if back is not None:
            weekday = parsed.weekday() if weekday is None else weekday
            parsed = back
        return self._compute_next_run(parsed, str(every), at, weekday)

    @staticmethod
    def _anchor(state: Mapping[str, Any]) -> datetime | None:
        """The time the next run is counted from (UTC), or None when the state holds none."""
        try:
            parsed = datetime.fromisoformat(str(state.get("since")))
        except ValueError:
            return None
        return parsed.astimezone(UTC) if parsed.tzinfo else parsed.replace(tzinfo=UTC)

    def _set_back_to(self, anchor: datetime) -> datetime | None:
        """What replaces an anchor that the clock was set back behind; None while it holds."""
        now = self.clock().astimezone(UTC)
        return now - CLOCK_STEP if anchor > now + CLOCK_STEP else None

    def _keep_anchor_behind_clock(self) -> None:
        """Store the replaced anchor: recomputed on every tick it would never come due."""
        state = self._state()
        anchor = self._anchor(state)
        back = None if anchor is None else self._set_back_to(anchor)
        if anchor is None or back is None:
            return
        schedule = state.get("schedule")
        if isinstance(schedule, dict) and schedule.get("every") == WEEK:
            state.setdefault("schedule_weekday", anchor.weekday())
        state["since"] = back.isoformat()
        self._save_state(state)

    # ---- status and lists -------------------------------------------------------------------

    def status(self) -> dict[str, Any]:
        """The last result, the next UTC run and the verified backup entries (``backup.status``)."""
        state = self._state()
        nxt = self._next_from_state(state)
        key = self.held_key()
        last = self.last_run()
        return {
            "summary": (last or {}).get("message", "No backup has run yet."),
            "fields": {
                "destination": state.get("destination", ""),
                "schedule": state.get("schedule"),
                "timezone": TIMEZONE,
                "next": nxt.isoformat() if nxt else "",
                "last": last,
                "fingerprint": self.fingerprint(key[0]) if key else "",
                "backups": self.backup_entries(),
            },
        }

    def backups(self, *, destination: str | None = None) -> list[str]:
        """The backup file names in the destination, newest first (``backup.list``)."""
        try:
            return self._names_in(
                self.check_destination(destination)
                if destination is not None
                else self.check_stored_destination()
            )
        except (BackupError, OSError):
            return []

    @staticmethod
    def _names_in(folder: Path) -> list[str]:
        names = [path.name for path in folder.iterdir() if FILE_PATTERN.match(path.name)]
        return sorted(names, reverse=True)

    @classmethod
    def _open_regular_backup(
        cls, path: Path, *, max_bytes: int = MAX_BYTES, require_nonempty: bool = False
    ) -> tuple[int, int]:
        """Open a candidate backup with POSIX ``O_NONBLOCK | O_NOFOLLOW`` and verify ``S_ISREG``."""
        flags = os.O_RDONLY | getattr(os, "O_NONBLOCK", 0) | getattr(os, "O_NOFOLLOW", 0)
        try:
            fd = os.open(path, flags)
        except OSError as error:
            raise BackupError(MESSAGES["backup.not_a_backup"]) from error
        try:
            info = os.fstat(fd)
            if not stat.S_ISREG(info.st_mode) or (require_nonempty and info.st_size <= 0):
                raise BackupError(MESSAGES["backup.not_a_backup"])
            if info.st_size > max_bytes:
                raise BackupError(MESSAGES["backup.too_large"])
            if getattr(os, "O_NONBLOCK", 0) and hasattr(os, "set_blocking"):
                os.set_blocking(fd, True)
        except BaseException:
            with contextlib.suppress(OSError):
                os.close(fd)
            raise
        return fd, info.st_size

    @classmethod
    def _read_header_slice(cls, path: Path) -> tuple[bytes, int]:
        """Read bounded bytes sufficient to parse a backup header without allocating >16 KiB."""
        fd, size = cls._open_regular_backup(path, max_bytes=MAX_BYTES, require_nonempty=True)
        with os.fdopen(fd, "rb") as handle:
            if size <= HEADER_DOUBLE_SCAN_BYTES:
                return handle.read(HEADER_DOUBLE_SCAN_BYTES + 1), size
            head = handle.read(HEADER_SCAN_BYTES)
            handle.seek(size - HEADER_SCAN_BYTES)
            tail = handle.read(HEADER_SCAN_BYTES)
        start = re.search(rb'"data"\s*:\s*"', head)
        end = re.match(rb'^[A-Za-z0-9+/=\s]*"', tail)
        if not start or not end:
            raise BackupError(MESSAGES["backup.not_a_backup"])
        stitched = head[: start.end()] + b"AAAAAAAAAAAAAAAA" + tail[end.end() - 1 :]
        return stitched, size

    def _peek_header(self, path: Path, name: str) -> tuple[str, str, int] | None:
        """Validate a candidate backup's header within a 16 KiB read budget and ``MAX_BYTES`` cap."""
        try:
            sample, size = self._read_header_slice(path)
            _hdr, _salt, _nonce, _body, _n, _r, _p, key_id, created_at, file_name = (
                self._parse_header(sample)
            )
        except BackupError:
            return None
        if file_name != name:
            return None
        return key_id, created_at, size

    @property
    def _verified_path(self) -> Path:
        return self.state_dir / "verified.json"

    def _verified_lists(self) -> dict[str, Any]:
        """What earlier listings decrypted, by backup path: the file as it was, and its date."""
        try:
            doc = json.loads(self._verified_path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return {}
        return doc if isinstance(doc, dict) else {}

    def _entry_for(
        self, path: Path, name: str, held_fp: str | None, known: dict[str, Any]
    ) -> dict[str, Any] | None:
        """One row of the list; ``known`` is read for, and given, the files that were decrypted."""
        peeked = self._peek_header(path, name)
        if peeked is None:
            return None
        key_id, created_at, size = peeked
        other_key = held_fp is None or key_id != held_fp
        if other_key or size > MAX_LIST_VERIFY_BYTES:
            return {
                "file": name,
                "createdAt": created_at,
                "verified": False,
                "needsPassphrase": other_key,
            }
        # Looked at before it is read: a change during the read is seen by the next listing. The
        # change time and the inode are not set by whoever copies an old writing time onto a file.
        blob = None
        try:
            info = path.lstat()
            seen = [held_fp, info.st_size, info.st_mtime_ns, info.st_ctime_ns, info.st_ino]
            if not CTIME_IS_CHANGE_TIME:
                # Only the content says that it changed: it is read and hashed, not decrypted again.
                blob = self._read_bounded(path, MAX_LIST_VERIFY_BYTES)
                seen.append(hashlib.sha256(blob).hexdigest())
        except (OSError, BackupError):
            return None
        was = known.get(str(path))
        if isinstance(was, list) and was[:-1] == seen:
            return {"file": name, "createdAt": was[-1], "verified": True}
        try:
            if blob is None:
                blob = self._read_bounded(path, MAX_LIST_VERIFY_BYTES)
            _, verified_at, _, _ = self._open_verified(blob, None, expected_name=name)
        except BackupError:
            return None
        known[str(path)] = [*seen, verified_at]
        return {"file": name, "createdAt": verified_at, "verified": True}

    def backup_entries(self, *, destination: str | None = None) -> list[dict[str, Any]]:
        """Backups up to ``MAX_BYTES`` with explicit ``verified`` / ``needsPassphrase`` state."""
        try:
            folder = (
                self.check_destination(destination)
                if destination is not None
                else self.check_stored_destination()
            )
            names = sorted(
                (p.name for p in folder.iterdir() if FILE_PATTERN.match(p.name)),
                reverse=True,
            )
        except (BackupError, OSError):
            return []
        held = self.held_key()
        held_fp = self.fingerprint(held[0]) if held is not None else None
        before = self._verified_lists()
        here = {str(folder / name) for name in names}
        # Files that left this folder are forgotten; another destination's stay.
        known = {
            path: seen
            for path, seen in before.items()
            if path in here or Path(path).parent != folder
        }
        entries: list[dict[str, Any]] = []
        for name in names:
            entry = self._entry_for(folder / name, name, held_fp, known)
            if entry is not None:
                entries.append(entry)
        if known != before:
            # Only a shortcut: a list that cannot be kept is verified again next time.
            with contextlib.suppress(OSError):
                self._write_private(self._verified_path, json.dumps(known).encode())
        return entries

    def lists(self) -> dict[str, list[str]]:
        """The picker lists the runner checks ``pick:`` values against."""
        return {
            "backup.destinations": self.destinations(),
            "backup.list": self.backups(),
            "node.list": self.known_nodes(),
        }

    # ---- the file ---------------------------------------------------------------------------

    @staticmethod
    def file_name_for(when: datetime, suffix: str | None = None) -> str:
        """The canonical backup file name for a UTC timestamp (with optional collision-safe suffix)."""
        stamp = when.astimezone(UTC).strftime("%Y%m%dT%H%M%SZ")
        return f"ragon-backup-{stamp}-{suffix}.bak" if suffix else f"ragon-backup-{stamp}.bak"

    @classmethod
    def _file_matches_stamp(cls, file_name: str, when: datetime) -> bool:
        matched = FILE_PATTERN.fullmatch(file_name)
        return bool(matched and matched.group(1) == when.astimezone(UTC).strftime("%Y%m%dT%H%M%SZ"))

    @staticmethod
    def _aad(header: Mapping[str, Any]) -> bytes:
        return json.dumps(dict(header), sort_keys=True, separators=(",", ":")).encode("ascii")

    @classmethod
    def _read_prefix(cls, path: Path, limit: int) -> bytes:
        fd, _ = cls._open_regular_backup(path, max_bytes=MAX_BYTES)
        with os.fdopen(fd, "rb") as handle:
            return handle.read(limit)

    @classmethod
    def _read_bounded(cls, path: Path, limit: int = MAX_BYTES) -> bytes:
        """Read a regular file up to ``limit`` bytes, checking ``fstat`` before allocating."""
        fd, _ = cls._open_regular_backup(path, max_bytes=limit)
        with os.fdopen(fd, "rb") as handle:
            blob = handle.read(limit + 1)
        if len(blob) > limit:
            raise BackupError(MESSAGES["backup.too_large"])
        return blob

    def collect(self) -> dict[str, bytes]:
        """Read the account store (a consistent snapshot) and the settings."""
        sections: dict[str, bytes] = {}
        if self.accounts_path.exists():
            with tempfile.TemporaryDirectory() as tmp:
                copy = Path(tmp) / "accounts.db"
                source = sqlite3.connect(f"file:{self.accounts_path}?mode=ro", uri=True)
                target = sqlite3.connect(copy)
                try:
                    source.backup(target)
                finally:
                    target.close()
                    source.close()
                sections["accounts"] = copy.read_bytes()
            secret_key = self.accounts_path.with_name(SECRET_KEY_FILE)
            if secret_key.is_file():
                sections[ENTERPRISE_KEY] = secret_key.read_bytes()
        if ENTERPRISE_KEY in sections and len(sections[ENTERPRISE_KEY]) != SECRET_KEY_BYTES:
            raise BackupError("The company sign-in key file is damaged.")
        if self.settings_path.exists():
            sections["settings"] = self.settings_path.read_bytes()
        return sections

    def _is_primary(self) -> bool:
        from dreamference.node.node_certificate import NodeCertificate

        return self.home == Path.home().resolve() and NodeCertificate.is_primary()

    def _note_authority(self, name: str, problem: str) -> None:
        """Keep which backup key the authority is sealed with, or why it is left out."""
        with self._run_lock():
            self._save_state({**self._state(), AUTHORITY: {"key": name, "problem": problem}})

    def _due(self, node: str) -> dict[str, Any]:
        """The note of a restore of this primary that was stopped before its end; else empty."""
        due = self._state().get(RESTORE_DUE)
        return due if isinstance(due, dict) and due.get("node") == node else {}

    def _note_due(self, due: dict[str, Any] | None) -> None:
        """Keep that a primary's restore has begun, until it is complete."""
        self._note(RESTORE_DUE, due)

    def _note(self, name: str, value: dict[str, Any] | None) -> None:
        with self._run_lock():
            state = {key: kept for key, kept in self._state().items() if key != name}
            self._save_state({**state, name: value} if value else state)

    def _restore_from(self, file: str | None = None) -> tuple[str, Path] | None:
        """The place a stopped restore reads from, by its name; None when it is gone or replaced.

        The settings it brought may name other backup roots, and a retry still has to find it.
        With ``file``, only when that is the backup it restores.
        """
        begun = self._state().get(RESTORE_FROM)
        if not isinstance(begun, dict) or file not in (None, begun.get("file")):
            return None
        try:
            folder = Path(begun["mount"]["path"])
            same = (
                self._plain(folder)
                and self.is_mount(folder)
                and self._mount_info(folder) == begun["mount"]
            )
            return (str(begun["destination"]), folder) if same else None
        except (KeyError, TypeError, OSError):
            return None

    def _restore_folder(self, name: str, destination: str | None) -> Path:
        """The folder of the backup ``name``, also for the retry of a stopped restore."""
        begun = self._restore_from(name)
        if begun is not None and destination in (None, begun[0]):
            folder = begun[1]
        elif destination is not None:
            folder = self.check_destination(destination)
        else:
            folder = self.check_stored_destination()
        if name not in self._names_in(folder):
            raise BackupError(MESSAGES["backup.unknown"])
        return folder

    def _note_history(self, state: dict[str, Any]) -> bool:
        """Note the current custom history folder and return whether it could be identified."""
        raw = os.environ.get("CODEX_HOME", "").strip()
        if not raw:
            return False
        try:
            named = Path(raw).resolve()
            default = (self.home / ".ragon").resolve()
        except (OSError, RuntimeError, ValueError):
            return False
        if named == default:
            state.pop(CUSTOM_HISTORY, None)
        else:
            state[CUSTOM_HISTORY] = str(named)
        return True

    def _collect_primary(
        self, folder: Path, stamped: datetime, *, scheduled: bool
    ) -> tuple[dict[str, bytes], str]:
        """Read what only a primary has; the users' folders go into a file of their own.

        Returns:
            The sections, and what had to be left out with the reason ("" when nothing).
        """
        from dreamference.admin.backup_authority import NOT_SET, OTHER_PASSPHRASE, BackupAuthority
        from dreamference.admin.backup_folders import SUFFIX, BackupFolders
        from dreamference.admin.backup_identity import BackupIdentity
        from dreamference.node.old_way_nodes import OldWayNodes

        # The records say it themselves: what else tells it is not in the backup.
        OldWayNodes.mark()
        sections = {IDENTITY: BackupIdentity(self.home, self._write_private).collect()}
        noted = self._state().get(AUTHORITY) or {}
        authority, missing = BackupAuthority.sealed(str(noted.get("key") or ""))
        if missing == NOT_SET and noted.get("problem") == OTHER_PASSPHRASE:
            missing = OTHER_PASSPHRASE
        left_out = [missing] if missing else []
        others = BackupFolders.others()
        if others:
            left_out.append(OTHER_HOMES_LEFT_OUT.format(count=others))
        state = self._state()
        before = state.get(CUSTOM_HISTORY)
        confirmed = self._note_history(state)
        history = state.get(CUSTOM_HISTORY)
        if history != before:
            self._save_state(state)
        if not confirmed and (scheduled or history or os.environ.get("CODEX_HOME")):
            notice = "any custom sessions and Ask results (could not confirm the active CODEX_HOME"
            if history:
                notice += f", last seen at {history}"
            left_out.append(notice + ")")
        elif history:
            left_out.append(CUSTOM_HISTORY_LEFT_OUT.format(path=history))
        if authority:
            sections[AUTHORITY] = authority
        name = Path(self.file_name_for(stamped, self._new_file_suffix())).stem + SUFFIX
        key = os.urandom(KEY_BYTES)
        missing = BackupFolders(self.home).write(folder, name, key)
        if missing:
            left_out.append(missing)
        else:
            entry = {"file": name, "key": base64.b64encode(key).decode("ascii")}
            sections[FOLDERS] = json.dumps(entry).encode("ascii")
        return sections, "; ".join(left_out)

    @staticmethod
    def _folders_entry(data: bytes) -> tuple[str, bytes]:
        try:
            entry = json.loads(data)
            name, key = entry["file"], base64.b64decode(entry["key"], validate=True)
            if not FOLDERS_PATTERN.fullmatch(name) or len(key) != KEY_BYTES:
                raise ValueError("folders")
        except (ValueError, KeyError, TypeError) as error:
            raise BackupError(MESSAGES["backup.not_a_backup"]) from error
        return name, key

    def seal(
        self,
        sections: Mapping[str, bytes],
        *,
        created_at: datetime | None = None,
        file_name: str | None = None,
    ) -> bytes:
        """Encrypt sections with the key this node holds, binding file name and ``createdAt`` in AAD.

        Raises:
            BackupError: No key is held, the file name mismatches the stamp, or over the size cap.
        """
        from cryptography.hazmat.primitives.ciphers.aead import AESGCM

        held = self.held_key()
        if held is None:
            raise BackupError(MESSAGES["backup.no_key"])
        key, salt = held
        stamped = (created_at or self.clock()).astimezone(UTC).replace(microsecond=0)
        created_iso = stamped.strftime("%Y-%m-%dT%H:%M:%SZ")
        chosen_name = file_name if file_name is not None else self.file_name_for(stamped)
        if not self._file_matches_stamp(chosen_name, stamped):
            raise BackupError(MESSAGES["backup.name_mismatch"])
        plain = json.dumps(
            {
                "createdAt": created_iso,
                "file": chosen_name,
                "sections": {k: base64.b64encode(v).decode("ascii") for k, v in sections.items()},
            },
            sort_keys=True,
        ).encode("utf-8")
        nonce = os.urandom(NONCE_BYTES)
        header = {
            "format": FORMAT,
            "version": VERSION,
            "kdf": KDF,
            "n": SCRYPT_N,
            "r": SCRYPT_R,
            "p": SCRYPT_P,
            "salt": base64.b64encode(salt).decode("ascii"),
            "keyId": self.fingerprint(key),
            "nonce": base64.b64encode(nonce).decode("ascii"),
            "createdAt": created_iso,
            "file": chosen_name,
        }
        body = AESGCM(key).encrypt(nonce, plain, self._aad(header))
        out = json.dumps({**header, "data": base64.b64encode(body).decode("ascii")}).encode("ascii")
        if len(out) > MAX_BYTES:
            raise BackupError(MESSAGES["backup.too_large"])
        return out

    @classmethod
    def _parse_header(
        cls, blob: bytes
    ) -> tuple[dict[str, Any], bytes, bytes, bytes, int, int, int, str, str, str]:
        try:
            doc = json.loads(blob)
            if not isinstance(doc, dict):
                raise TypeError("root")
            if doc["format"] != FORMAT or doc["version"] != VERSION or doc["kdf"] != KDF:
                raise KeyError("format")
            header = {k: doc[k] for k in doc if k != DATA}
            salt = base64.b64decode(doc["salt"], validate=True)
            nonce = base64.b64decode(doc["nonce"], validate=True)
            body = base64.b64decode(doc[DATA], validate=True)
            if len(salt) != SALT_BYTES or len(nonce) != NONCE_BYTES:
                raise ValueError("lengths")
            n, r, p = doc["n"], doc["r"], doc["p"]
            if not all(isinstance(v, int) and not isinstance(v, bool) for v in (n, r, p)):
                raise TypeError("cost")
            if not (
                2**10 <= n <= MAX_SCRYPT_N
                and (n & (n - 1)) == 0
                and 1 <= r <= MAX_R
                and 1 <= p <= MAX_P
            ):
                raise ValueError("cost")
            key_id = doc["keyId"]
            created_at = doc["createdAt"]
            file_name = doc["file"]
            if not all(isinstance(s, str) and s for s in (key_id, created_at, file_name)):
                raise TypeError("meta")
            stamped = datetime.fromisoformat(created_at)
            if stamped.tzinfo is None or not cls._file_matches_stamp(file_name, stamped):
                raise ValueError("stamp")
        except (ValueError, KeyError, TypeError) as error:
            raise BackupError(MESSAGES["backup.not_a_backup"]) from error
        return header, salt, nonce, body, n, r, p, key_id, created_at, file_name

    def _open_verified(
        self,
        blob: bytes,
        passphrase: str | None,
        *,
        expected_name: str | None = None,
    ) -> tuple[dict[str, bytes], str, bytes, bytes]:
        from cryptography.exceptions import InvalidTag
        from cryptography.hazmat.primitives.ciphers.aead import AESGCM

        header, salt, nonce, body, n, r, p, key_id, created_at, file_name = self._parse_header(blob)
        if expected_name is not None and file_name != expected_name:
            raise BackupError(MESSAGES["backup.name_mismatch"])
        if passphrase:
            try:
                key = self._derive(passphrase, salt, n, r, p)
            except (ValueError, OverflowError, MemoryError) as error:
                raise BackupError(MESSAGES["backup.not_a_backup"]) from error
        else:
            held = self.held_key()
            if held is None or self.fingerprint(held[0]) != key_id:
                raise BackupError(MESSAGES["backup.need_passphrase"])
            key = held[0]
        try:
            plain = AESGCM(key).decrypt(nonce, body, self._aad(header))
            payload = json.loads(plain)
            if payload.get("createdAt") != created_at or payload.get("file") != file_name:
                raise ValueError("meta")
            raw = payload["sections"]
            sections = {
                name: base64.b64decode(value, validate=True)
                for name, value in raw.items()
                if name in SECTIONS or name == ENTERPRISE_KEY
            }
        except (InvalidTag, ValueError, KeyError, TypeError) as error:
            raise BackupError(MESSAGES["backup.wrong_passphrase"]) from error
        return sections, created_at, key, salt

    def open(
        self, blob: bytes, passphrase: str | None, *, expected_name: str | None = None
    ) -> dict[str, bytes]:
        """Decrypt a backup and return its sections.

        A given passphrase is always used and checked; without one the held key is used when it is
        the file's own. A wrong passphrase and a changed file are not told apart.

        Raises:
            BackupError: Not a backup, mismatched file name, missing or wrong passphrase.
        """
        sections, _, _, _ = self._open_verified(blob, passphrase, expected_name=expected_name)
        return sections

    # ---- run, schedule tick and restore -----------------------------------------------------

    def _record(self, ok: bool, message: str, *, scheduled: bool = False, **extra: object) -> None:
        state = self._state()
        now = self.clock().astimezone(UTC)
        state["last"] = {
            "at": now.isoformat(),
            "ok": ok,
            "message": message,
            "scheduled": scheduled,
            **extra,
        }
        if scheduled:
            state["since"] = now.isoformat()
        self._save_state(state)

    @contextlib.contextmanager
    def _run_lock(self) -> Iterator[None]:
        self.state_dir.mkdir(parents=True, exist_ok=True, mode=0o700)
        lock_path = self.state_dir / ".run.lock"
        with self._process_lock(lock_path):
            if not self._has_os_file_lock():
                yield
                return
            fd = os.open(lock_path, os.O_RDWR | os.O_CREAT, 0o600)
            with os.fdopen(fd, "r+b") as handle:
                FileLock.lock(handle)
                try:
                    yield
                finally:
                    FileLock.unlock(handle)

    def _seal_and_publish(
        self, folder: Path, sections: Mapping[str, bytes], stamped: datetime
    ) -> tuple[str, bytes]:
        for _attempt in range(MAX_PUBLISH_ATTEMPTS):
            candidate = self.file_name_for(stamped, self._new_file_suffix())
            sealed = self.seal(sections, created_at=stamped, file_name=candidate)
            try:
                self._publish_exclusive(folder / candidate, sealed)
            except FileExistsError:
                continue
            return candidate, sealed
        raise BackupError("could not allocate a unique backup file name")

    def run(self, *, scheduled: bool = False) -> dict[str, Any]:
        """Back up this node now, or as the schedule asks.

        The stored destination and its mount identity are checked again first, so an unmounted or
        replaced share is refused. Publication uses collision-safe names and never overwrites an
        existing backup file. The result, good or bad, is kept as the last result.

        Returns:
            ``{"ok", "summary", "fields"}``; never raises for a refusal or a write failure.
        """
        with self._run_lock():
            return self._run_locked(scheduled)

    def _run_locked(self, scheduled: bool) -> dict[str, Any]:
        left_out = ""
        beside: Path | None = None
        try:
            choice = self._state().get("destination")
            if not choice:
                raise BackupError(MESSAGES["backup.no_destination"])
            folder = self.check_stored_destination()
            stamped = self.clock().astimezone(UTC).replace(microsecond=0)
            sections = self.collect()
            if self._is_primary():
                own, left_out = self._collect_primary(folder, stamped, scheduled=scheduled)
                sections.update(own)
                if FOLDERS in own:
                    beside = folder / self._folders_entry(own[FOLDERS])[0]
            name, blob = self._seal_and_publish(folder, sections, stamped)
        except (BackupError, OSError, sqlite3.Error) as error:
            why = (
                str(error) if isinstance(error, BackupError) else "the folder could not be written"
            )
            message = MESSAGES["backup.failed"].format(why=why)
            if beside is not None:  # without the backup that holds its key nothing opens it
                beside.unlink(missing_ok=True)
            self._record(False, message, scheduled=scheduled)
            return {"ok": False, "summary": message, "fields": {}}
        message = MESSAGES["backup.written"].format(destination=choice, file=name)
        if left_out:
            message += MESSAGES["backup.left_out"].format(why=left_out)
        self._record(True, message, scheduled=scheduled, file=name, bytes=len(blob))
        return {"ok": True, "summary": message, "fields": {"file": name, "bytes": len(blob)}}

    def _run_remote_node(self, target: str) -> dict[str, Any]:
        from dreamference.admin.fleet_busy_error import FleetBusyError

        if self.transport is None:
            return {"node": target, "ok": False, "summary": MESSAGES["backup.no_hop"]}
        try:
            with self.transport.lock(target, "backup.now"):
                answer = dict(self.transport.run(target, "backup.now", {"nodes": [target]}))
        except FleetBusyError as error:
            summary = MESSAGES["backup.busy"].format(
                holder=error.holder, running=error.running, since=error.since
            )
            return {"node": target, "ok": False, "summary": summary, "busy": True}
        except Exception as error:  # noqa: BLE001 - one node's failure must not stop the others
            return {
                "node": target,
                "ok": False,
                "summary": f"The action failed on this node. ({type(error).__name__})",
            }
        ok = bool(answer.get("ok", False))
        summary = str(
            answer.get("summary") or ("Done." if ok else "The action failed on this node.")
        )
        step: dict[str, Any] = {"node": target, "ok": ok, "summary": summary}
        raw_fields = answer.get("fields")
        if isinstance(raw_fields, Mapping):
            for key, value in raw_fields.items():
                if key not in ("node", "ok", "summary", "results"):
                    step[key] = value
        for extra in ("job", "busy", "greyed", "reason", "state", "unknown"):
            if extra in answer:
                step[extra] = answer[extra]
        return step

    def run_nodes(self, nodes: Sequence[str] | None = None) -> dict[str, Any]:
        """Back up the requested nodes, or every known node by default (``backup.now``)."""
        known = self.known_nodes()
        own = self.own_node_id()
        targets = list(dict.fromkeys(nodes)) if nodes else known
        if any(target not in known for target in targets):
            raise BackupError(MESSAGES["backup.unknown_node"])
        # Check the signer before a mixed fleet request can start its local backup.
        if (
            any(target in (own, OWN_NAME) for target in targets)
            and isinstance(self.transport, self.Wire)
            and any(target != own and target != OWN_NAME for target in targets)
            and self._remote_platform_reason() is None
            and self._acting_admin() is None
        ):
            return {"ok": False, "summary": MESSAGES["backup.no_admin"], "fields": {}}
        results: list[dict[str, Any]] = []
        for target in targets:
            if target in (own, OWN_NAME):
                local = self.run()
                results.append(
                    {
                        "node": target,
                        "ok": bool(local["ok"]),
                        "summary": str(local["summary"]),
                        **local.get("fields", {}),
                    }
                )
            else:
                results.append(self._run_remote_node(target))
            sys.stdout.write(f"{target}: {results[-1]['summary']}\n")
        all_ok = all(item["ok"] for item in results)
        if len(results) == 1:
            summary = results[0]["summary"]
            fields: dict[str, Any] = {
                k: v for k, v in results[0].items() if k not in ("node", "ok", "summary")
            }
            fields["results"] = results
            out: dict[str, Any] = {"ok": all_ok, "summary": summary, "fields": fields}
            if results[0].get("greyed") is True and isinstance(results[0].get("reason"), str):
                out["greyed"] = True
                out["reason"] = results[0]["reason"]
            return out
        done = sum(1 for item in results if item["ok"])
        failed_reasons = [
            f"{item['node']}: {item['summary']}" for item in results if not item["ok"]
        ]
        summary = (
            f"{done} of {len(results)} nodes backed up."
            if all_ok
            else f"{done} of {len(results)} nodes backed up ({'; '.join(failed_reasons)})."
        )
        return {"ok": all_ok, "summary": summary, "fields": {"results": results}}

    def due(self) -> bool:
        """True when the schedule asks for a run by now."""
        nxt = self.next_run()
        return nxt is not None and nxt <= self.clock().astimezone(UTC)

    def tick(self) -> dict[str, Any] | None:
        """Run a scheduled backup if one is due by ``clock()``; return None otherwise."""
        with self._run_lock():
            self._keep_anchor_behind_clock()
            return self._run_locked(scheduled=True) if self.due() else None

    def _restore_accounts(self, data: bytes, *, enterprise_key: bytes | None = None) -> bool:
        """Restore the account store and its key, keeping any existing database inode."""
        if enterprise_key is not None and len(enterprise_key) != SECRET_KEY_BYTES:
            raise BackupError(MESSAGES["backup.not_a_backup"])
        with tempfile.TemporaryDirectory() as tmp:
            staged = Path(tmp) / "accounts.db"
            self._write_private(staged, data)
            try:
                with contextlib.closing(
                    sqlite3.connect(f"file:{staged}?mode=ro", uri=True)
                ) as check_conn:
                    verdict = check_conn.execute("PRAGMA quick_check").fetchone()
                    has_setup = AccountsEnterpriseStore.has_setup(check_conn)
                if not verdict or verdict[0] != SQLITE_OK:
                    raise BackupError(MESSAGES["backup.not_a_backup"])
                with self._run_lock():
                    AccountsCutover.take_over(staged, self.accounts_path)
                    self._install_accounts(staged, enterprise_key)
            except sqlite3.Error as error:
                raise BackupError(MESSAGES["backup.not_a_backup"]) from error
        return has_setup

    def _install_accounts(self, staged: Path, enterprise_key: bytes | None) -> None:
        """Install the key before SQLite commits the copy, undoing the key change on failure."""
        from dreamference.node.move_primary import MovePrimary

        db = self.accounts_path
        had_db = db.exists()
        db.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        key_change = (
            contextlib.nullcontext()
            if enterprise_key is None
            else MovePrimary.enterprise_key_installed(enterprise_key, db.with_name(SECRET_KEY_FILE))
        )
        try:
            with key_change:
                os.close(os.open(db, os.O_CREAT | os.O_RDWR, 0o600))
                db.chmod(0o600)
                with (
                    contextlib.closing(sqlite3.connect(staged)) as src,
                    contextlib.closing(sqlite3.connect(db)) as dst,
                ):
                    src.backup(dst)
        except BaseException:
            if not had_db:
                for suffix in ("", *SQLITE_SIDECARS):
                    db.with_name(db.name + suffix).unlink(missing_ok=True)
            raise

    def restore(
        self,
        name: str,
        passphrase: str | None,
        appliers: Mapping[str, Applier] | None = None,
        *,
        destination: str | None = None,
        only: Sequence[str] = SECTIONS,
    ) -> dict[str, Any]:
        """Restore a backup (``backup.restore``): accounts and settings, and a primary's own parts.

        On a machine with no part in a cluster, a primary's backup makes it that primary. One that
        follows another primary or has paired nodes of its own gets no identity and no authority,
        and the summary says so. Every part is checked before the first one is written.

        The file size is checked before reading, and the file is authenticated and decrypted whole
        (with its file name bound to ``createdAt``) before anything is written. When restoring with
        a passphrase on a node that holds no key yet, the derived key is kept for future backups.

        Args:
            name: A file name from ``backups()``; never a path.
            passphrase: The backup passphrase, or None when this node holds the key.
            appliers: Section name to a writer; the account store and the settings file by default.
            destination: Optional destination name when restoring onto a fresh node (RQ-25.1).
            only: The sections to restore, of those the backup holds.

        Raises:
            BackupError: Unlisted or oversized backup, mismatched name, wrong/missing passphrase.
        """
        try:
            folder = self._restore_folder(name, destination)
        except (BackupError, OSError) as error:
            raise BackupError(MESSAGES["backup.unknown"]) from error
        blob = self._read_bounded(folder / name, MAX_BYTES)
        sections, created_at, key, salt = self._open_verified(blob, passphrase, expected_name=name)
        enterprise_key = sections.pop(ENTERPRISE_KEY, None)
        sections = {name: data for name, data in sections.items() if name in only}
        notes: list[str] = []
        writers = (
            dict(appliers)
            if appliers is not None
            else {
                **self._default_appliers(enterprise_key, notes),
                **self._primary_appliers(sections, folder, passphrase, notes),
            }
        )
        # The authority last: its first new certificate goes to the nodes the identity names.
        done = [section for section in SECTIONS if section in sections and section in writers]
        if folder != self.own_folder:  # before the settings: theirs may not list this place
            place = destination or str(self._state().get("destination"))
            mount = self._mount_info(folder)
            self._note(RESTORE_FROM, {"file": name, "destination": place, "mount": mount})
        for section in done:
            writers[section](sections[section])
        with self._run_lock():
            key_kept = False
            if passphrase and self.held_key() is None:
                self._save_key(key, salt)
                key_kept = True
            if destination is not None and not self._state().get("destination"):
                state = self._state()
                state["destination"] = destination
                state["destination_mount"] = self._mount_info(folder)
                self._save_state(state)
        if AUTHORITY in done and passphrase:
            self._note_restored_authority(passphrase)
        if IDENTITY in done:
            self._refresh_restored_discovery()
            self._note_due(None)  # the last step: until here a retry does each one again
        self._note(RESTORE_FROM, None)
        summary = MESSAGES["backup.restored"].format(file=name, created_at=created_at)
        own = [SECTION_NAMES[section] for section in done if section in SECTION_NAMES]
        if own:
            what = [*(section for section in done if section in NODE_SECTIONS), *own]
            summary = MESSAGES["backup.restored_primary"].format(
                what=", ".join(what), file=name, created_at=created_at
            )
        return {
            "summary": summary + "".join(notes),
            "fields": {
                "restored": done,
                "file": name,
                "createdAt": created_at,
                "keyKept": key_kept,
            },
        }

    @staticmethod
    def _refresh_restored_discovery() -> None:
        from dreamference.node.node_identity import NodeIdentity
        from dreamference.node.node_service_file import NodeServiceFile

        node = NodeIdentity.read()
        if node is None:
            raise BackupError(MESSAGES["backup.discovery_no_id"])
        try:
            updated = NodeServiceFile.update(node_id=node)
        except (OSError, ValueError) as error:
            raise BackupError(MESSAGES["backup.discovery_stale"]) from error
        if updated is False:
            raise BackupError(MESSAGES["backup.discovery_stale"])

    def _note_restored_authority(self, passphrase: str) -> None:
        """The next backups hold the authority only when their passphrase is the one it has."""
        from dreamference.admin.backup_authority import OTHER_PASSPHRASE, BackupAuthority

        held = self.held_key()
        same = held is not None and hmac.compare_digest(
            held[0], self._derive(passphrase, held[1], SCRYPT_N, SCRYPT_R, SCRYPT_P)
        )
        self._note_authority(
            *(BackupAuthority.seal_with(passphrase) if same else ("", OTHER_PASSPHRASE))
        )

    def _primary_appliers(
        self,
        sections: Mapping[str, bytes],
        folder: Path,
        passphrase: str | None,
        notes: list[str],
    ) -> dict[str, Applier]:
        """Check a primary's own sections and return a writer for each one that may go here."""
        if not any(section in sections for section in SECTION_NAMES):
            return {}
        writers: dict[str, Applier] = {}
        if FOLDERS in sections:
            writers[FOLDERS] = self._folders_applier(sections[FOLDERS], folder, notes)
        if IDENTITY not in sections:
            return writers
        from dreamference.admin.backup_identity import NODE_ID, BackupIdentity

        identity = BackupIdentity(self.home, self._write_private)
        found = identity.read(sections[IDENTITY])
        node = found[NODE_ID].decode("utf-8", "replace").strip()
        foreign = identity.foreign(found)
        if foreign:
            why = f"{SECTION_NAMES[IDENTITY]} and the {SECTION_NAMES[AUTHORITY]}: {foreign}"
            notes.append(MESSAGES["backup.not_restored"].format(why=why))
            return writers

        def put_identity(_data: bytes) -> None:
            stamp = self.clock().astimezone(UTC).strftime("%Y%m%dT%H%M%SZ")
            aside = self.state_dir.parent.parent / "replaced" / f"{stamp}-{secrets.token_hex(4)}"
            begun = self._due(node)
            asides = [*begun.get("aside", []), str(aside)]
            names = identity.plan(found, begun.get("files", []))
            if names:  # before the first write: afterwards nothing tells which ones are missing
                self._note_due({**begun, "node": node, "aside": asides, "files": names})
            identity.restore(found, aside, names)
            moved = [folder for folder in asides if Path(folder).is_dir()]
            if moved:
                notes.append(MESSAGES["backup.set_aside"].format(folder=" and ".join(moved)))

        writers[IDENTITY] = put_identity
        authority = self._authority_applier(sections.get(AUTHORITY), passphrase, notes, node)
        if authority is not None:
            writers[AUTHORITY] = authority
        return writers

    def _folders_applier(self, data: bytes, folder: Path, notes: list[str]) -> Applier:
        from dreamference.admin.backup_folders import BackupFolders

        file, key = self._folders_entry(data)
        folders = BackupFolders(self.home)
        folders.check_restore(folder, file, key)

        def apply(_data: bytes) -> None:
            kept = folders.restore(folder, file, key)
            if kept:
                notes.append(MESSAGES["backup.folders_kept"].format(count=kept))

        return apply

    def _authority_applier(
        self, sealed: bytes | None, passphrase: str | None, notes: list[str], node: str
    ) -> Applier | None:
        from dreamference.admin.backup_authority import BackupAuthority

        if sealed is None:
            why = f"the {SECTION_NAMES[AUTHORITY]}, which this backup does not hold"
            notes.append(MESSAGES["backup.not_restored"].format(why=why))
            return None
        # Here already, unless a restore of it stopped before all that follows the import was done.
        if BackupAuthority.is_here(sealed) and not self._due(node).get("authority"):
            return None
        if not passphrase:
            raise BackupError(MESSAGES["backup.need_passphrase"])
        opener = BackupAuthority.check(sealed, passphrase)

        def apply(data: bytes) -> None:
            # The identity is complete by now: what goes missing later is not its to write.
            due = {"aside": [], **self._due(node), "node": node, "files": [], "authority": True}
            self._note_due(due)
            missed = BackupAuthority.restore(data, opener)
            notes.append(MESSAGES["backup.later_certificates"])
            if missed:
                notes.append(MESSAGES["backup.nodes_missed"].format(why="; ".join(missed)))

        return apply

    def _default_appliers(
        self, enterprise_key: bytes | None, notes: list[str]
    ) -> dict[str, Applier]:
        def accounts(data: bytes) -> None:
            if enterprise_key is None:
                if self._restore_accounts(data):
                    notes.append(MESSAGES["backup.company_setup"])
            elif self._restore_accounts(data, enterprise_key=enterprise_key):
                notes.append(MESSAGES["backup.company_carried"])

        return {
            "accounts": accounts,
            "settings": lambda data: self._write_private(self.settings_path, data),
        }

    # ---- the runner's side ------------------------------------------------------------------

    def _now(self, inputs: Mapping[str, Any]) -> dict[str, Any]:
        raw_nodes = inputs.get("nodes")
        nodes = [str(item) for item in raw_nodes] if isinstance(raw_nodes, list) else None
        result = self.run_nodes(nodes)
        if not result["ok"]:
            if result.get("greyed") is True:
                return result
            raise BackupError(result["summary"])
        return result

    def handlers(self) -> dict[str, Callable[[Mapping[str, Any]], dict[str, Any]]]:
        """Result functions for the runner's ``HANDLERS``, one per backup action."""

        def guarded(call: Callable[[Mapping[str, Any]], dict[str, Any]]):
            def wrapper(inputs: Mapping[str, Any]) -> dict[str, Any]:
                try:
                    return call(inputs)
                except BackupError as error:
                    sys.stdout.write(f"{error}\n")
                    return {"ok": False, "summary": str(error), "fields": {}}

            return wrapper

        return {
            "backup.status": lambda _inputs: self.status(),
            "backup.destinations": guarded(
                lambda i: self.destinations_for(str(i["node"]) if i.get("node") else None)
            ),
            "backup.destination": guarded(
                lambda i: self.set_destination(str(i["destination"]), str(i["passphrase"]))
            ),
            "backup.set": guarded(lambda i: self.set_schedule(str(i["every"]), str(i["at"]))),
            "backup.now": guarded(self._now),
            "backup.restore": guarded(
                lambda i: self.restore(str(i["backup"]), str(i.get("passphrase") or "") or None)
            ),
        }

    @classmethod
    def runner_handlers(cls) -> dict[str, Callable[[Mapping[str, Any]], dict[str, Any]]]:
        """Handlers registered on ``AdminRunner.HANDLERS``; each binds ``Path.home()`` at call time."""

        def make(action_name: str) -> Callable[[Mapping[str, Any]], dict[str, Any]]:
            return lambda inputs: cls().handlers()[action_name](inputs)

        return {name: make(name) for name in BACKUP_ACTIONS}

    @classmethod
    def main(cls) -> int:
        """Entrypoint for ``ragon-admin-backup.service``: run a scheduled backup when due."""
        outcome = cls().tick()
        if outcome is None:
            return 0
        sys.stdout.write(f"{outcome['summary']}\n")
        return 0 if outcome["ok"] else 1


if __name__ == "__main__":  # pragma: no cover - invoked by ragon-admin-backup.service
    raise SystemExit(AdminBackups.main())
