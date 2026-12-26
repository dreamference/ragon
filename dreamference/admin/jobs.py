"""The Admin mode job store: one long action as a unit of its own (specs/DREAMFERENCE_RAGON_ADMIN_UI.md §5).

A long action becomes a job on its target node. Its record sits in
`~/.local/state/dreamference/admin-jobs/<id>/record.json` with `log.txt` beside it, and it runs in
the user unit `ragon-admin-job@<id>.service`, so closing the page, a restart of `ragon web` or a
dropped connection changes nothing for it (§5.4). Four rules shape the store:

* **secrets never reach the record**: every secret input is written as `"<secret>"`; the real
  value waits in a private file that the job reads and deletes as it starts;
* **the end of the log is kept**: `log.txt` is capped at 5 MB, the oldest lines go first;
* **an ended job keeps its state**: a cancel is not overwritten by the function's own result, and
  a record whose unit is gone without a result becomes `interrupted`;
* **history is pruned when a new job starts**: 200 jobs or 90 days, whichever keeps fewer.

The primary keeps an index of every job on every node (`admin-jobs-index.json`), which the Jobs
page reads; a member's record is read through `admin-job status`.
"""

import codecs
import copy
import hashlib
import heapq
import hmac
import json
import os
import re
import secrets
import selectors
import shutil
import sqlite3
import stat
import subprocess
import sys
import threading
import time
from collections import Counter
from collections.abc import Callable, Iterable, Iterator, Mapping, Sequence
from contextlib import closing, contextmanager, redirect_stderr, redirect_stdout, suppress
from datetime import UTC, datetime, timedelta
from io import IncrementalNewlineDecoder, TextIOWrapper
from pathlib import Path, PurePosixPath
from threading import Thread
from typing import Any, ClassVar, Final, TypeGuard, TypeVar, cast

from dreamference.admin import catalogue
from dreamference.admin.job_units import NativeJobUnits
from dreamference.config.file_lock import FileLock
from dreamference.node.service_key import set_windows_acl

JOB_ID: Final[re.Pattern] = re.compile(r"[0-9a-f]{16}")
PRUNE_RECORD: Final[re.Pattern[str]] = re.compile(r"\.prune-([0-9a-f]{16})-[0-9]+-[0-9]+")
NODE_ID: Final[re.Pattern] = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}")
UNIT_PREFIX: Final[str] = "ragon-admin-job@"
UNIT_TEMPLATE: Final[str] = "ragon-admin-job@.service"
SECRET_PLACEHOLDER: Final[str] = "<secret>"
_LF: Final[str] = "\n"
_CRLF: Final[str] = "\r\n"
# The result envelope's field that is shown once and never stored (§4.3).
ONCE_FIELD: Final[str] = "once"
# In a cancelled job's result: what to answer while its program may still run. Not shown.
REFUSAL_FIELD: Final[str] = "refusal"
# A submitted command answers its retry with the same job for a day (Admin REST API contract).
RECEIPT_LIFE: Final = timedelta(hours=24)
INTENT_KEY_BYTES: Final = 32
# The catalogue's type of an input whose absence means false.
BOOL_KIND: Final = "bool"
INTENT_COLUMN: Final = "intent"
LOG_FIELD: Final[str] = "log"
PRESENT_LOG_TAIL: Final[int] = 200
PRESENT_LOG_TAIL_BYTES: Final[int] = 65_536
PRESENT_LOG_LINE_CHARS: Final[int] = 1_024
# A destination reserved before a member start outlives the member's own receipt, which the
# member writes up to an envelope's life (two minutes) and a hop's timeout after the reservation.
RESERVATION_LIFE: Final = RECEIPT_LIFE + timedelta(minutes=5)

NO_CANCEL_ACTIONS: Final[frozenset[str]] = frozenset(
    {"forge.restore", "node.user.import", "node.migrate", "fleet.import", "backup.restore"}
)

# `ragon-rescue` does it, outside the job's unit.
ROLLBACK: Final[str] = "update.rollback"

STATE_QUEUED: Final[str] = "queued"
STATE_RUNNING: Final[str] = "running"
STATE_DONE: Final[str] = "done"
STATE_FAILED: Final[str] = "failed"
STATE_CANCELLED: Final[str] = "cancelled"
STATE_INTERRUPTED: Final[str] = "interrupted"
OPEN_STATES: Final[tuple[str, ...]] = (STATE_QUEUED, STATE_RUNNING)
FINAL_STATES: Final[tuple[str, ...]] = (
    STATE_DONE,
    STATE_FAILED,
    STATE_CANCELLED,
    STATE_INTERRUPTED,
)
ACTIVE_UNIT_STATES: Final[tuple[str, ...]] = ("active", "activating", "deactivating", "reloading")
UNIT_ACTIVE: Final[str] = "active"
# `systemctl is-active` says `inactive`: not there (yet) or no longer running.
UNIT_GONE: Final[str] = "gone"
# It says `failed`: the unit ran and ended badly, so a job still `queued` will never start.
UNIT_FAILED: Final[str] = "failed"
ENDED_UNIT_STATES: Final[tuple[str, ...]] = (UNIT_GONE, UNIT_FAILED)
# The manager could not be asked, or answered something else: the unit may still run.
UNIT_UNKNOWN: Final[str] = "unknown"

LOG_CAP_BYTES: Final[int] = 5 * 1024 * 1024
UNIT_LINE_MAX_BYTES: Final[int] = 64 * 1024
KEEP_JOBS: Final[int] = 200
KEEP_AGE: Final[timedelta] = timedelta(days=90)
# A queued job whose unit has not come up within this time never will (a failed start).
QUEUED_GRACE: Final[timedelta] = timedelta(minutes=5)
STAGE_MAX: Final[int] = 200
ERROR_MAX: Final[int] = 500

RECORD_FILE: Final[str] = "record.json"
LOG_FILE: Final[str] = "log.txt"
# When the record was made, in nanoseconds: two jobs of one second share the same `started`.
CREATED_FIELD: Final[str] = "created_ns"
# The context (tokens) a `server.start` was given, written with its end and never before.
CONTEXT_FIELD: Final[str] = "context"
BUNDLE_FILE: Final[str] = "bundle.tar.gz"
BUNDLE_CAP_BYTES: Final[int] = 16 * 1024 * 1024
SHA256_HEX_LEN: Final[int] = 64
DIAG_BUNDLE_ACTION: Final[str] = "diag.bundle"
HIDDEN_BUNDLE_FIELDS: Final[frozenset[str]] = frozenset(
    {"bundle", "bytes", "data", "dataBase64", "archive", "content"}
)
SECRETS_FILE: Final[str] = ".secrets.json"
LOCK_FILE: Final[str] = ".lock"
WORKER_LOCK_FILE: Final[str] = ".worker.lock"
# The node's change lock (§5.2, RQ-24.1): held while a changing request checks and starts.
CHANGE_LOCK_FILE: Final[str] = ".change.lock"
INDEX_FILE: Final[str] = "admin-jobs-index.json"
INDEX_FIELDS: Final[tuple[str, ...]] = (
    "id",
    "node",
    "action",
    "admin",
    "started",
    "ended",
    "state",
)
PRIVATE_MODE: Final[int] = 0o600
Scrubbed = TypeVar("Scrubbed")
# The job store and every job folder: only the Ragon user reads inputs, results and logs.
PRIVATE_DIR_MODE: Final[int] = 0o700
# A backstop for callers that leave `secret_fields` out: the same name rule as the audit store.
SECRET_FIELDS: Final[frozenset[str]] = frozenset({"password", "hfToken", "apiKey", "botToken"})
SECRET_NAME: Final[re.Pattern[str]] = re.compile(
    r"(password|passphrase|token|secret|apikey|privatekey)$", re.IGNORECASE
)
# Every user-facing line of the job store, in one place for the translation table (row A3).
TEXT: Final[dict[str, str]] = {
    "start_failed": "could not start the job's unit: {reason}",
    "may_still_run": "The job was not contained: a process it started may still run.",
    "stop_failed": "could not stop the job's unit (exit code {code})",
    "interrupted": "the job's unit ended without a result: the node restarted, or the job passed "
    "its time limit or its memory cap",
    "no_cancel": "{action} must not stop half-way and has no cancel",
    "already_ended": "the job already ended ({state})",
    # What a cancel did not do: the job's result, in the words of the native runner.
    "cancel_gone": "The job was cancelled. Its program no longer ran, so nothing was stopped.",
    "cancel_failed": "The job was cancelled, but its program could not be stopped (exit code "
    "{code}); it goes on until it has finished.",
    "cancel_unknown": "The job was cancelled, but whether its program has ended could not be read.",
    # The answer to that cancel while the program may still run.
    "still_runs": "The job still runs, because its program could not be stopped (exit code {code}).",
    "still_unknown": "The job may still run: whether its program has ended could not be read.",
    "no_such_job": "no such job on this node",
}


WINDOWS_OS_NAME = "nt"


class AdminJobs:
    """The record, the unit, progress, cancel, pruning and the primary's index of Admin mode jobs."""

    _WORKER_GUARD: ClassVar[threading.Lock] = threading.Lock()
    _ACTIVE_WORKERS: ClassVar[set[str]] = set()
    CLOUD_JOB_ACTION: ClassVar[str] = "cloud.node_job"

    @classmethod
    def internal_handler(cls, action: object) -> Callable[..., Mapping[str, Any]] | None:
        """Return the unit worker for a node-internal job action not exposed in the catalogue."""
        if action != cls.CLOUD_JOB_ACTION:
            return None
        from dreamference.remote.cloud_job_consumer import run_unit_job

        return run_unit_job

    # -- where things live -----------------------------------------------------------------------

    @classmethod
    def state_dir(cls) -> Path:
        """Returns: Path: `~/.local/state/dreamference`, computed per call so tests get their own home."""
        return Path.home() / ".local" / "state" / "dreamference"

    @classmethod
    def jobs_dir(cls) -> Path:
        """Returns: Path: The folder holding one folder per job on this node."""
        return cls.state_dir() / "admin-jobs"

    @classmethod
    def index_path(cls, home: Path | None = None) -> Path:
        """Returns: Path: The primary's index of every job on every node."""
        base = cls.state_dir() if home is None else home / ".local" / "state" / "dreamference"
        return base / INDEX_FILE

    @classmethod
    def unit_dir(cls) -> Path:
        """Returns: Path: The user's systemd unit folder."""
        return Path.home() / ".config" / "systemd" / "user"

    @classmethod
    def private_dir(cls, directory: Path) -> Path:
        """Creates a job folder (and the store above it) readable by the Ragon user only.

        Args:
            directory: The job folder, or the store itself.

        Returns:
            Path: The folder, mode 0700 whatever the umask.
        """
        store = cls.jobs_dir()
        for folder in (store, directory) if directory != store else (store,):
            folder.mkdir(mode=PRIVATE_DIR_MODE, parents=True, exist_ok=True)
            folder.chmod(PRIVATE_DIR_MODE)
            set_windows_acl(folder, private=True)
        return directory

    @staticmethod
    def private_open(path: Path, flags: int) -> int:
        """Args: path: A file of a job, flags: `os.open` flags.

        Returns:
            int: A descriptor; a file it creates is 0600 whatever the umask.
        """
        return os.open(path, flags | getattr(os, "O_BINARY", 0), PRIVATE_MODE)

    @classmethod
    def job_dir(cls, job_id: object) -> Path:
        """Args: job_id: The job's id.

        Returns:
            Path: The job's folder.

        Raises:
            ValueError: When the id is not 16 hex characters; no path is built from it.
        """
        if not isinstance(job_id, str) or not JOB_ID.fullmatch(job_id):
            raise ValueError("not a job id")
        return cls.jobs_dir() / job_id

    @classmethod
    def bundle_path(cls, job_id: object) -> Path:
        """Return the private on-disk path for a `diag.bundle` job's verified `.tar.gz` archive.

        Args:
            job_id: The 16-hex job identifier.

        Returns:
            Path: `~/.local/state/dreamference/admin-jobs/<id>/bundle.tar.gz`.
        """
        return cls.job_dir(job_id) / BUNDLE_FILE

    @classmethod
    def unit_name(cls, job_id: str) -> str:
        """Args: job_id: The job's id.

        Returns:
            str: The job's unit, `ragon-admin-job@<id>.service`.
        """
        cls.job_dir(job_id)
        return f"{UNIT_PREFIX}{job_id}.service"

    @classmethod
    def now(cls) -> datetime:
        """Returns: datetime: The time in UTC (one place for tests to move the clock)."""
        return datetime.now(UTC)

    @classmethod
    def stamp(cls) -> str:
        """Returns: str: The time in UTC, RFC 3339 to the second."""
        return cls.now().isoformat(timespec="seconds").replace("+00:00", "Z")

    @staticmethod
    def parse_time(value: object) -> datetime | None:
        """Args: value: A stamp of `stamp()`.

        Returns:
            Optional[datetime]: The time, or None when it is missing or unreadable.
        """
        if not isinstance(value, str):
            return None
        try:
            parsed = datetime.fromisoformat(value.replace("Z", "+00:00"))
        except ValueError:
            return None
        return parsed if parsed.tzinfo else parsed.replace(tzinfo=UTC)

    # -- the service manager (a fake replaces it in tests) ---------------------------------------

    @classmethod
    def user_bus_environment(cls) -> dict[str, str]:
        """Returns: Dict[str, str]: The environment in which `systemctl --user` finds the user's manager."""
        environment = dict(os.environ)
        getuid = getattr(os, "getuid", None)
        if callable(getuid):
            runtime = f"/run/user/{getuid()}"
            if not environment.get("XDG_RUNTIME_DIR") and Path(runtime).is_dir():
                environment["XDG_RUNTIME_DIR"] = runtime
        return environment

    @classmethod
    def systemctl(cls, arguments: Sequence[str]) -> subprocess.CompletedProcess:
        """Runs `systemctl --user` with the arguments, or its equivalent on macOS and Windows.

        Args:
            arguments: What follows `systemctl --user`.

        Returns:
            CompletedProcess: Its outcome, text mode.
        """
        if NativeJobUnits.needed():
            return NativeJobUnits.control(arguments, cls.jobs_dir())
        return subprocess.run(
            ["systemctl", "--user", *arguments],
            capture_output=True,
            text=True,
            env=cls.user_bus_environment(),
            check=False,
        )

    @classmethod
    def unit_active(cls, job_id: str) -> bool:
        """Args: job_id: The job's id.

        Returns:
            bool: True while the job's unit is starting, running or stopping.
        """
        return (
            cls.systemctl(["is-active", cls.unit_name(job_id)]).stdout.strip() in ACTIVE_UNIT_STATES
        )

    @classmethod
    def unit_state(cls, job_id: str) -> str:
        """Whether the job's unit runs, is gone, or cannot be told (which counts as running).

        Args:
            job_id: The job's id.

        Returns:
            str: `active`, `gone` (`inactive`), `failed`, or `unknown` (no answer from the manager).
        """
        try:
            answer = cls.systemctl(["is-active", cls.unit_name(job_id)]).stdout.strip()
        except (OSError, subprocess.SubprocessError):
            return UNIT_UNKNOWN
        if answer in ACTIVE_UNIT_STATES:
            return UNIT_ACTIVE
        return {"inactive": UNIT_GONE, "failed": UNIT_FAILED}.get(answer, UNIT_UNKNOWN)

    @classmethod
    def render_unit(cls, admin_bin: str) -> str:
        """The unit template with this node's `ragon-admin` and job folder filled in.

        Args:
            admin_bin: This node's `ragon-admin`, by absolute path.

        Returns:
            str: The unit file's text.

        Raises:
            ValueError: When the path is not absolute or could break the unit file.
        """
        state = str(cls.jobs_dir())
        for path in (admin_bin, state):
            if not PurePosixPath(path).is_absolute() or any(char in path for char in "\n\r%\\ \t"):
                raise ValueError(f"cannot write a unit for the path {path!r}")
        template = (Path(__file__).parent / "units" / UNIT_TEMPLATE).read_text()
        return template.replace("{admin}", admin_bin).replace("{state}", state)

    @classmethod
    def install_unit(cls, admin_bin: str) -> bool:
        """Writes the unit template when it is missing or differs, then reloads the manager.

        Args:
            admin_bin: This node's `ragon-admin`, by absolute path.

        Returns:
            bool: True when the file was written.
        """
        if NativeJobUnits.needed():
            # launchd and Task Scheduler take a definition per job, written when it starts.
            NativeJobUnits.admin_bin = admin_bin
            return False
        text = cls.render_unit(admin_bin)
        target = cls.unit_dir() / UNIT_TEMPLATE
        try:
            if target.read_text() == text:
                return False
        except OSError:
            pass
        target.parent.mkdir(parents=True, exist_ok=True)
        staging = target.with_name(f".{UNIT_TEMPLATE}.{os.getpid()}.tmp")
        staging.write_text(text)
        staging.replace(target)
        cls.systemctl(["daemon-reload"])
        return True

    # -- the record ------------------------------------------------------------------------------

    @classmethod
    @contextmanager
    def locked(cls, job_id: str) -> Iterator[None]:
        """Holds the job's lock, so the unit's progress and an admin's cancel never interleave.

        Args:
            job_id: The job's id.

        Yields:
            None: While the lock is held.
        """
        directory = cls.private_dir(cls.job_dir(job_id))
        descriptor = cls.private_open(directory / LOCK_FILE, os.O_WRONLY | os.O_CREAT | os.O_APPEND)
        with os.fdopen(descriptor, "a") as handle:
            FileLock.lock(handle)
            try:
                yield
            finally:
                FileLock.unlock(handle)

    @classmethod
    def read(cls, job_id: str) -> dict[str, Any] | None:
        """Args: job_id: The job's id.

        Returns:
            Optional[Dict[str, Any]]: Its record, or None.
        """
        if not isinstance(job_id, str) or not JOB_ID.fullmatch(job_id):
            return None
        try:
            with cls._directory_fd(cls.jobs_dir()) as store_fd:
                entry = cls._job_at(store_fd, job_id)
                if entry is not None:
                    return entry[0]
                return cls._pending_record(store_fd, job_id)
        except OSError:
            return None

    @classmethod
    def _pending_record(cls, store_fd: int | Path, job_id: str) -> dict[str, Any] | None:
        for name in cls._list_dir_at(store_fd):
            match = PRUNE_RECORD.fullmatch(name)
            if match and match[1] == job_id:
                record = cls._read_record_at(store_fd, name, job_id)
                if record and record.get("state") in FINAL_STATES:
                    return record
        return None

    @staticmethod
    def _has_dir_fd() -> bool:
        return (
            hasattr(os, "O_DIRECTORY")
            and hasattr(os, "O_NOFOLLOW")
            and os.open in os.supports_dir_fd
            and os.listdir in os.supports_fd
        )

    @staticmethod
    def _list_dir_at(directory: int | Path) -> list[str]:
        return (
            os.listdir(directory)  # noqa: PTH208
            if isinstance(directory, int)
            else os.listdir(str(directory))  # noqa: PTH208
        )

    @staticmethod
    def _stat_dir_at(directory: int | Path) -> os.stat_result:
        return os.fstat(directory) if isinstance(directory, int) else directory.lstat()

    @staticmethod
    def _stat_child_at(directory: int | Path, name: str) -> os.stat_result:
        if isinstance(directory, int):
            return os.stat(name, dir_fd=directory, follow_symlinks=False)
        return (directory / name).lstat()

    @staticmethod
    def _unlink_at(directory: int | Path, name: str) -> None:
        if isinstance(directory, int):
            os.unlink(name, dir_fd=directory)
        else:
            (directory / name).unlink()

    @staticmethod
    def _rmdir_at(directory: int | Path, name: str) -> None:
        if isinstance(directory, int):
            os.rmdir(name, dir_fd=directory)
        else:
            (directory / name).rmdir()

    @staticmethod
    def _rename_at(src_dir: int | Path, src_name: str, dst_dir: int | Path, dst_name: str) -> None:
        if isinstance(src_dir, int) and isinstance(dst_dir, int):
            os.rename(src_name, dst_name, src_dir_fd=src_dir, dst_dir_fd=dst_dir)
        elif isinstance(src_dir, Path) and isinstance(dst_dir, Path):
            (src_dir / src_name).replace(dst_dir / dst_name)

    @classmethod
    def _fsync_dir(cls, directory: Path) -> None:
        if cls._has_dir_fd():
            with suppress(OSError), cls._directory_fd(directory) as dir_fd:
                if isinstance(dir_fd, int):
                    os.fsync(dir_fd)

    @classmethod
    @contextmanager
    def _directory_fd(
        cls, path: Path | str, *, dir_fd: int | Path | None = None
    ) -> Iterator[int | Path]:
        if cls._has_dir_fd() and not isinstance(dir_fd, Path):
            descriptor = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=dir_fd)
            try:
                yield descriptor
            finally:
                os.close(descriptor)
            return
        target = (dir_fd / path) if isinstance(dir_fd, Path) else Path(path)
        if target.is_symlink():
            raise OSError("refusing symlinked job store path")
        if not stat.S_ISDIR(target.lstat().st_mode):
            raise NotADirectoryError(str(target))
        yield target

    @staticmethod
    def _read_json_fd(directory: int, name: str) -> object:
        flags = os.O_RDONLY | os.O_NOFOLLOW | getattr(os, "O_NONBLOCK", 0)
        descriptor = os.open(name, flags, dir_fd=directory)
        try:
            if not stat.S_ISREG(os.fstat(descriptor).st_mode):
                return None
            with os.fdopen(descriptor, closefd=False) as handle:
                return json.load(handle)
        finally:
            os.close(descriptor)

    @classmethod
    def _read_record_at(
        cls, directory: int | Path, name: str, job_id: str
    ) -> dict[str, Any] | None:
        try:
            if isinstance(directory, int):
                record = cls._read_json_fd(directory, name)
            else:
                target = directory / name
                if target.is_symlink() or not stat.S_ISREG(target.lstat().st_mode):
                    return None
                record = json.loads(target.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return None
        return record if isinstance(record, dict) and record.get("id") == job_id else None

    @classmethod
    def write(cls, record: Mapping[str, Any]) -> None:
        """Replaces the job's record whole, atomically.

        Args:
            record: The job's record.
        """
        directory = cls.private_dir(cls.job_dir(record["id"]))
        staging = directory / f".{RECORD_FILE}.{os.getpid()}.{threading.get_ident()}.tmp"
        flags = os.O_WRONLY | os.O_CREAT | os.O_TRUNC
        with os.fdopen(cls.private_open(staging, flags), "w") as handle:
            handle.write(json.dumps(record, indent=2) + "\n")
            handle.flush()
            os.fsync(handle.fileno())
        staging.chmod(PRIVATE_MODE)
        staging.replace(directory / RECORD_FILE)
        cls._fsync_dir(directory)

    @classmethod
    def update(
        cls,
        job_id: str,
        change: Callable[[dict[str, Any]], bool],
        *,
        discard_secrets_if_unreadable: bool = False,
    ) -> dict[str, Any] | None:
        """Reads, changes and writes a record under its lock.

        Args:
            job_id: The job's id.
            change: Changes the record in place; returns False to leave the file as it was.
            discard_secrets_if_unreadable: Removes the secret file if the record cannot be read.

        Returns:
            Optional[Dict[str, Any]]: The record as it now stands, or None when there is none.
        """
        if not cls.job_dir(job_id).is_dir():
            return None
        with cls.locked(job_id):
            record = cls.read(job_id)
            if record is None:
                if discard_secrets_if_unreadable:
                    cls._discard_secrets(job_id)
                return None
            if change(record):
                cls.write(record)
                if record.get("state") in FINAL_STATES:
                    cls.forget_secrets(job_id)
            return record

    @classmethod
    def records(cls) -> list[dict[str, Any]]:
        """Returns: List[Dict[str, Any]]: Every readable record on this node, newest first."""
        try:
            with cls._directory_fd(cls.jobs_dir()) as store_fd:
                history, _ = cls._history_at(store_fd)
                return [record for record, _ in history]
        except OSError:
            return []

    @staticmethod
    def _prune_name(job_id: str, identity: os.stat_result) -> str:
        return f".prune-{job_id}-{identity.st_dev}-{identity.st_ino}"

    @classmethod
    def _job_at(cls, store_fd: int | Path, job_id: str) -> tuple[dict[str, Any], str] | None:
        try:
            with cls._directory_fd(job_id, dir_fd=store_fd) as job_fd:
                record = cls._read_record_at(job_fd, RECORD_FILE, job_id)
                if record:
                    return record, cls._prune_name(job_id, cls._stat_dir_at(job_fd))
        except OSError:
            return None
        return None

    @staticmethod
    def creation_order(record: Mapping[str, Any]) -> tuple[str, int]:
        """Sorts records by when they were made: `started` has one second, `created_ns` splits it.

        A record from before `created_ns` counts as the oldest of its second.
        """
        created = record.get(CREATED_FIELD)
        return str(record.get("started", "")), created if type(created) is int else 0

    @classmethod
    def _history_at(cls, store_fd: int | Path) -> tuple[list[tuple[dict[str, Any], str]], set[str]]:
        """Return the sorted history and each job's inode-bound prune record name."""
        records: dict[str, tuple[dict[str, Any], str]] = {}
        pending: dict[str, tuple[dict[str, Any], str]] = {}
        for name in cls._list_dir_at(store_fd):
            match = PRUNE_RECORD.fullmatch(name)
            if match:
                record = cls._read_record_at(store_fd, name, match[1])
                if record and record.get("state") in FINAL_STATES:
                    pending[match[1]] = (record, name)
            elif JOB_ID.fullmatch(name):
                entry = cls._job_at(store_fd, name)
                if entry:
                    records[name] = entry
        # A pending record owns this ID until the original directory has been removed.
        records.update(pending)
        history = sorted(
            records.values(), key=lambda entry: cls.creation_order(entry[0]), reverse=True
        )
        return history, set(pending)

    @staticmethod
    def redact(
        inputs: Mapping[str, Any], secret_fields: Sequence[str]
    ) -> tuple[dict[str, Any], dict[str, Any]]:
        """Splits the inputs into what the record shows and the secrets it must not.

        Args:
            inputs: The action's checked inputs.
            secret_fields: The names of its `secret` fields (from the catalogue); fields named
                like a secret (`SECRET_FIELDS`, `SECRET_NAME`) are hidden even when left out.

        Returns:
            Tuple[Dict[str, Any], Dict[str, Any]]: The inputs with each secret as `"<secret>"`,
            and the secrets alone.
        """
        shown = dict(inputs)
        hidden = {}
        for name in list(shown):
            if name in secret_fields or name in SECRET_FIELDS or SECRET_NAME.search(name):
                hidden[name] = shown[name]
                shown[name] = SECRET_PLACEHOLDER
        return shown, hidden

    @staticmethod
    def secret_values(value: object) -> list[object]:
        """The scalar secrets inside a value: a mapping's values and a collection's elements.

        `None` and empty text hold no secret; every other scalar (text, a number, a boolean)
        is kept as it is, so a typed field can be compared with it as well as its text.
        """
        if value is None or (isinstance(value, str) and not value):
            return []
        if isinstance(value, Mapping):
            return [part for item in value.values() for part in AdminJobs.secret_values(item)]
        if isinstance(value, (list, tuple, set, frozenset)):
            return [part for item in value for part in AdminJobs.secret_values(item)]
        if isinstance(value, bytes):
            return AdminJobs.secret_values(value.decode("utf-8", "replace"))
        return [value]

    @staticmethod
    def secret_texts(value: object) -> list[str]:
        """How a scalar secret can appear in text: as Python prints it and as JSON writes it."""
        if isinstance(value, bool):
            return []  # `True` and `true` are words of ordinary text; a boolean matches by type
        if isinstance(value, (int, float)):
            return [str(value), json.dumps(value)]
        return [str(value)]

    @classmethod
    def _secret_needles(cls, hidden: Mapping[str, Any]) -> list[str]:
        """Non-empty secret strings to redact, longest first, with LF and CRLF variants."""
        variants: set[str] = set()
        for secret in cls.secret_values(dict(hidden)):
            for text in cls.secret_texts(secret):
                if not text:
                    continue
                variants.add(text)
                if _CRLF in text:
                    variants.add(text.replace(_CRLF, _LF))
                elif _LF in text:
                    variants.add(text.replace(_LF, _CRLF))
        return sorted(variants, key=len, reverse=True)

    @classmethod
    def scrub(cls, value: Scrubbed, hidden: Mapping[str, Any]) -> Scrubbed:
        """Replaces every secret's value with `"<secret>"`, in text and in typed fields.

        What the function writes (log lines, the stage, the error, the result) may quote its own
        arguments, for example a failed command's argv; none of it reaches a file unscrubbed.
        A secret that is a mapping or a collection counts each value or element on its own. A
        number whose text holds a secret, and a boolean equal to a secret boolean, become
        `"<secret>"` too.

        Args:
            value: Text, a number, or a mapping or list holding them, at any depth (a tuple or a
                set comes back as a list).
            hidden: The job's secrets, by name.

        Returns:
            Scrubbed: The value with each secret replaced; other types as they were.
        """
        needles = cls._secret_needles(hidden)
        flags = {item for item in cls.secret_values(dict(hidden)) if isinstance(item, bool)}
        if isinstance(value, str) and not needles:
            return value
        # Containers are walked even with nothing to hide: their keys become JSON's text.
        return cast(Scrubbed, cls._scrub_with(value, needles, flags))

    @classmethod
    def _scrub_with(cls, value: object, needles: Sequence[str], flags: set[bool]) -> object:
        """`scrub` with its needles and secret booleans worked out once."""
        if isinstance(value, str):
            for needle in needles:
                value = value.replace(needle, SECRET_PLACEHOLDER)
            return value
        if isinstance(value, bool):
            return SECRET_PLACEHOLDER if value in flags else value
        if isinstance(value, (int, float)):
            texts = cls.secret_texts(value)
            hit = any(needle in text for text in texts for needle in needles)
            return SECRET_PLACEHOLDER if hit else value
        if isinstance(value, Mapping):
            # A key becomes the text JSON writes for it first, so a secret number used as a key
            # is hidden as its text is, and no key type can stop the record being written.
            return {
                cls._scrub_key(key, needles, flags): cls._scrub_with(item, needles, flags)
                for key, item in value.items()
            }
        if isinstance(value, (list, tuple, set, frozenset)):
            return [cls._scrub_with(item, needles, flags) for item in value]
        return value

    @classmethod
    def _scrub_key(cls, key: object, needles: Sequence[str], flags: set[bool]) -> str:
        """A mapping key as `scrub` leaves it: its JSON text, scrubbed; a secret boolean hidden."""
        if isinstance(key, bool) and key in flags:
            return SECRET_PLACEHOLDER
        return str(cls._scrub_with(cls._key_text(key), needles, flags))

    @staticmethod
    def _key_text(key: object) -> str:
        """A mapping key as JSON writes it: text as it is, `true`, `null`, a number's text.

        A boolean is tested before a number (it is one in Python); any other key becomes its
        text, which JSON would refuse to write at all.
        """
        if isinstance(key, str):
            return key
        if isinstance(key, bool) or key is None:
            return json.dumps(key)
        if isinstance(key, int):
            return str(key)
        if isinstance(key, float):
            return json.dumps(key)
        return str(key)

    @classmethod
    def new_id(cls) -> str:
        """Returns: str: A random job id, 16 hex characters, not used on this node."""
        while True:
            job_id = secrets.token_hex(8)
            if not cls.job_dir(job_id).exists() and all(
                entry.get("id") != job_id for entry in cls.index_entries(strict=True)
            ):
                return job_id

    @classmethod
    def create(
        cls,
        node: str,
        action: str,
        inputs: Mapping[str, Any],
        admin: Mapping[str, str],
        secret_fields: Sequence[str] = (),
        cancellable: bool = False,
    ) -> dict[str, Any]:
        """Writes a queued job's record, its empty log and, when it has any, its private secrets.

        Args:
            node: The target node's id (this node).
            action: The catalogue action, for example `models.download`.
            inputs: The action's checked inputs.
            admin: `{"id": ..., "username": ...}` of the admin who started it.
            secret_fields: The names of the action's `secret` fields.
            cancellable: True only for actions the catalogue gives a cancel (§5.3); absent means
                no cancel, so an action that must not stop half-way never gets one by omission.

        Returns:
            Dict[str, Any]: The record.

        Raises:
            ValueError: When the node id or the admin is not well formed.
        """
        if not isinstance(node, str) or not NODE_ID.fullmatch(node):
            raise ValueError("not a node id")
        if not isinstance(admin.get("id"), str) or not isinstance(admin.get("username"), str):
            raise ValueError("the admin needs an id and a username")
        shown, hidden = cls.redact(inputs, secret_fields)
        cls.private_dir(cls.jobs_dir())
        with cls._index_guard():
            job_id = cls.new_id()
            directory = cls.job_dir(job_id)
            directory.mkdir(mode=PRIVATE_DIR_MODE)
        record: dict[str, Any] = {
            "id": job_id,
            "node": node,
            "action": action,
            "inputs": shown,
            "admin": {"id": admin["id"], "username": admin["username"]},
            "started": cls.stamp(),
            CREATED_FIELD: time.time_ns(),
            "ended": None,
            "state": STATE_QUEUED,
            "stage": "",
            "cancellable": bool(cancellable),
        }
        # Distinguish a literal public "<secret>" from redactions in the queued record.
        if any(value == SECRET_PLACEHOLDER and key not in hidden for key, value in shown.items()):
            record["secret_fields"] = list(hidden)
        try:
            directory.chmod(PRIVATE_DIR_MODE)
        except Exception:
            # The umask may have made this empty directory unreadable.
            with suppress(OSError):
                directory.rmdir()
            raise
        try:
            os.close(cls.private_open(directory / LOG_FILE, os.O_WRONLY | os.O_CREAT | os.O_EXCL))
            cls.write(record)
        except Exception:
            with suppress(OSError):
                shutil.rmtree(directory)
            raise
        # Publish the record before persisting secrets so the job can be found for cleanup.
        if hidden:
            return cls._persist_secrets(directory, record, hidden)
        return record

    @classmethod
    def _write_secrets(cls, path: Path, hidden: Mapping[str, Any]) -> None:
        try:
            descriptor = cls.private_open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL)
            try:
                handle = os.fdopen(descriptor, "w")
            except BaseException:
                os.close(descriptor)
                raise
            with handle:
                json.dump(hidden, handle)
        except BaseException:
            with suppress(OSError):
                path.unlink(missing_ok=True)
            raise

    @classmethod
    def _persist_secrets(
        cls, directory: Path, record: dict[str, Any], hidden: Mapping[str, Any]
    ) -> dict[str, Any]:
        job_id = record["id"]
        if not directory.is_dir():
            return cls.read(job_id) or record
        with cls.locked(job_id):
            current = cls.read(job_id)
            if current is None or current.get("state") != STATE_QUEUED:
                cls.forget_secrets(job_id)
                return current or record
            cls._write_secrets(directory / SECRETS_FILE, hidden)
            current = cls.read(job_id)
            if current is None or current.get("state") != STATE_QUEUED:
                cls.forget_secrets(job_id)
                return current or record
        return record

    @classmethod
    def _discard_secrets(cls, job_id: str) -> None:
        with (
            suppress(FileNotFoundError, NotADirectoryError),
            cls._directory_fd(cls.jobs_dir()) as store_fd,
            cls._directory_fd(job_id, dir_fd=store_fd) as job_fd,
        ):
            cls._unlink_at(job_fd, SECRETS_FILE)

    @classmethod
    def forget_secrets(cls, job_id: str) -> dict[str, Any]:
        """Reads and deletes the job's private secrets.

        Args:
            job_id: The job's id.

        Returns:
            Dict[str, Any]: The secret inputs, empty when there were none.
        """
        path = cls.job_dir(job_id) / SECRETS_FILE
        try:
            hidden = json.loads(path.read_text())
        except (OSError, ValueError):
            hidden = {}
        path.unlink(missing_ok=True)
        return hidden if isinstance(hidden, dict) else {}

    # -- starting it -----------------------------------------------------------------------------

    @classmethod
    @contextmanager
    def request_receipts(cls) -> Iterator[sqlite3.Connection]:
        """Serializes start claims and retains durable receipts across history pruning.

        One row binds a caller's request (the digest of the user and the run nonce) to the job
        it started, for a day: the primary's own jobs and member bindings on the primary,
        and the jobs a member started for a signed request on the member. On the primary a
        second table reserves a request's destination (node and action) before a member hop,
        so a retry whose first outcome is unknown can only go where the first attempt went.
        A receipt of a job started here also keeps a keyed digest of its inputs (`intent`).
        """
        directory = cls.private_dir(cls.jobs_dir())
        path = directory / ".requests.sqlite"
        os.close(cls.private_open(path, os.O_CREAT | os.O_RDWR))
        with closing(sqlite3.connect(path)) as db:
            db.execute(
                "CREATE TABLE IF NOT EXISTS start_receipts "
                "(request TEXT PRIMARY KEY, node TEXT, job TEXT, action TEXT, expires INTEGER)"
            )
            db.execute(
                "CREATE TABLE IF NOT EXISTS start_reservations "
                "(request TEXT PRIMARY KEY, node TEXT, action TEXT, expires INTEGER)"
            )
            db.execute(
                "CREATE TABLE IF NOT EXISTS inline_receipts "
                "(request TEXT PRIMARY KEY, intent TEXT, answer TEXT, expires INTEGER)"
            )
            db.execute("BEGIN IMMEDIATE")
            columns = [row[1] for row in db.execute("PRAGMA table_info(start_receipts)")]
            if INTENT_COLUMN not in columns:
                db.execute("ALTER TABLE start_receipts ADD COLUMN intent TEXT")
            columns = [row[1] for row in db.execute("PRAGMA table_info(start_reservations)")]
            if INTENT_COLUMN not in columns:
                db.execute("ALTER TABLE start_reservations ADD COLUMN intent TEXT")
            now = int(cls.now().timestamp())
            db.execute("DELETE FROM start_receipts WHERE expires <= ?", (now,))
            db.execute("DELETE FROM start_reservations WHERE expires <= ?", (now,))
            db.execute("DELETE FROM inline_receipts WHERE expires <= ?", (now,))
            yield db
            db.commit()

    @classmethod
    def _intent_key(cls) -> bytes:
        """The node's receipt key, created once: a whole file is linked into place or nothing."""
        directory = cls.private_dir(cls.jobs_dir())
        path = directory / ".intent.key"
        if not path.exists():
            fresh = directory / f".intent.key.{secrets.token_hex(8)}"
            with os.fdopen(
                cls.private_open(fresh, os.O_WRONLY | os.O_CREAT | os.O_EXCL), "wb"
            ) as out:
                out.write(secrets.token_bytes(INTENT_KEY_BYTES))
            with suppress(FileExistsError):
                os.link(fresh, path)
            fresh.unlink()
        with os.fdopen(cls.private_open(path, os.O_RDONLY), "rb") as stream:
            key = stream.read()
        if len(key) != INTENT_KEY_BYTES:
            raise ValueError("unreadable receipt key")
        return key

    @classmethod
    def intent(cls, action: str, inputs: Mapping[str, Any]) -> str:
        """A digest of what a request asks for, keyed by a node-private key.

        Inputs may hold passwords and tokens, so a plain digest would let a reader of the
        store guess the short ones.
        """
        key = cls._intent_key()
        section = catalogue.load_catalogue()["actions"]
        asked = [action, cls._canonical(section, action, inputs)]
        text = json.dumps(asked, sort_keys=True, separators=(",", ":"))
        return hmac.new(key, text.encode(), hashlib.sha256).hexdigest()

    @classmethod
    def _canonical(
        cls, actions: Mapping[str, Any], action: str, inputs: Mapping[str, Any]
    ) -> dict[str, Any]:
        """The inputs with every omitted boolean as false, as Web compares them in memory."""
        result = dict(inputs)
        for name, kind in actions.get(action, {}).get("inputs", {}).items():
            if kind == BOOL_KIND:
                result.setdefault(name, False)
        inner, nested = result.get("action"), result.get("inputs")
        if isinstance(inner, str) and inner in actions and isinstance(nested, Mapping):
            result["inputs"] = cls._canonical(actions, inner, nested)
        return result

    @staticmethod
    def same_intent(db: sqlite3.Connection, key: str, intent: str) -> bool:
        """Whether a request's receipt, or its reservation, was for these inputs.

        One without a digest (from an earlier version, or a repair that knew no inputs) passes.
        """
        row = (
            db.execute("SELECT intent FROM start_receipts WHERE request = ?", (key,)).fetchone()
            or db.execute(
                "SELECT intent FROM start_reservations WHERE request = ?", (key,)
            ).fetchone()
            or db.execute("SELECT intent FROM inline_receipts WHERE request = ?", (key,)).fetchone()
        )
        return row is None or row[0] is None or hmac.compare_digest(row[0], intent)

    @staticmethod
    def receipt(db: sqlite3.Connection, key: str) -> dict[str, str] | None:
        """The live receipt of a request: the `node`, `job` and `action` it started, or None."""
        row = db.execute(
            "SELECT node, job, action FROM start_receipts WHERE request = ?", (key,)
        ).fetchone()
        return None if row is None else {"node": row[0], "job": row[1], "action": row[2]}

    @staticmethod
    def reservation(db: sqlite3.Connection, key: str) -> dict[str, str] | None:
        """The live reservation of a request: the `node` and `action` it may start, or None."""
        row = db.execute(
            "SELECT node, action FROM start_reservations WHERE request = ?", (key,)
        ).fetchone()
        return None if row is None else {"node": row[0], "action": row[1]}

    @classmethod
    def claim_inline(
        cls, db: sqlite3.Connection, key: str, intent: str
    ) -> tuple[bool, dict[str, Any] | None]:
        """Claims a request key for one inline run.

        Returns:
            Whether this caller is the first, and for a later one the answer kept, if any.
        """
        row = db.execute("SELECT answer FROM inline_receipts WHERE request = ?", (key,)).fetchone()
        if row is not None:
            return False, None if row[0] is None else json.loads(row[0])
        expires = int((cls.now() + RECEIPT_LIFE).timestamp())
        db.execute("INSERT INTO inline_receipts VALUES (?, ?, NULL, ?)", (key, intent, expires))
        return True, None

    @staticmethod
    def has_inline_claim(db: sqlite3.Connection, key: str) -> bool:
        """Whether an inline change has used this request key."""
        row = db.execute("SELECT 1 FROM inline_receipts WHERE request = ?", (key,)).fetchone()
        return row is not None

    @staticmethod
    def kept_inline(db: sqlite3.Connection, key: str) -> dict[str, Any] | None:
        """The answer kept for an inline run's key, or None."""
        row = db.execute("SELECT answer FROM inline_receipts WHERE request = ?", (key,)).fetchone()
        return None if row is None or row[0] is None else json.loads(row[0])

    @staticmethod
    def settle_inline(db: sqlite3.Connection, key: str, answer: Mapping[str, Any] | None) -> None:
        """Keeps an inline run's answer, or drops the claim of one that did not run (None).

        Once-only values and the log are never stored.
        """
        if answer is None:
            db.execute("DELETE FROM inline_receipts WHERE request = ?", (key,))
            return
        kept = json.dumps({**answer, "once": {}, "log": []})
        db.execute("UPDATE inline_receipts SET answer = ? WHERE request = ?", (kept, key))

    @classmethod
    def has_job_claim(cls, db: sqlite3.Connection, key: str) -> bool:
        """Whether `key` is already bound to or reserved for a queued job start."""
        return cls.receipt(db, key) is not None or cls.reservation(db, key) is not None

    @classmethod
    def check_request(
        cls, db: sqlite3.Connection, key: str, node: str, action: str, job: str | None = None
    ) -> dict[str, str] | None:
        """Checks a request's whole destination against its receipt and its reservation.

        Args:
            db: The open receipt store (`request_receipts`).
            key: The request key.
            node: The node the request goes to now.
            action: The action it runs.
            job: The job it is being bound to, when there is one.

        Returns:
            Optional[Dict[str, str]]: The live receipt (same node and action), or None.

        Raises:
            ValueError: When the receipt names another node, action or job, or the reservation
                another node or action.
        """
        found = cls.receipt(db, key)
        if found is not None:
            other_job = job is not None and job != found["job"]
            if (found["node"], found["action"]) != (node, action) or other_job:
                raise ValueError("request bound to another job")
            return found
        reserved = cls.reservation(db, key)
        if reserved is not None and (reserved["node"], reserved["action"]) != (node, action):
            raise ValueError("request reserved for another destination")
        return None

    @classmethod
    def reserve(
        cls,
        db: sqlite3.Connection,
        key: str,
        node: str,
        action: str,
        intent: str | None = None,
    ) -> dict[str, str] | None:
        """Commits a request's destination before it is sent anywhere, unless it has one.

        Returns:
            Optional[Dict[str, str]]: The live receipt when the request already started a job.

        Raises:
            ValueError: When the request is bound or reserved to another node or action.
        """
        found = cls.check_request(db, key, node, action)
        if found is None and cls.reservation(db, key) is None:
            db.execute(
                "INSERT INTO start_reservations (request, node, action, expires, intent) "
                "VALUES (?, ?, ?, ?, ?)",
                (key, node, action, int((cls.now() + RESERVATION_LIFE).timestamp()), intent),
            )
            db.commit()
        return found

    @classmethod
    def bind_receipt(
        cls,
        db: sqlite3.Connection,
        key: str,
        record: Mapping[str, Any],
        intent: str | None = None,
    ) -> None:
        """Commits a request's receipt for a job (before its unit starts), a day long.

        The receipt replaces the request's reservation in the same commit.

        Raises:
            ValueError: When the request already names another job, or is reserved for another
                node or action.
        """
        bound = (str(record["node"]), str(record["id"]), str(record["action"]))
        if cls.check_request(db, key, bound[0], bound[2], bound[1]) is not None:
            return
        if intent is None:  # a member start: the digest was taken when it was reserved
            row = db.execute(
                "SELECT intent FROM start_reservations WHERE request = ?", (key,)
            ).fetchone()
            intent = None if row is None else row[0]
        db.execute(
            "INSERT INTO start_receipts (request, node, job, action, expires, intent) "
            "VALUES (?, ?, ?, ?, ?, ?)",
            (key, *bound, int((cls.now() + RECEIPT_LIFE).timestamp()), intent),
        )
        db.execute("DELETE FROM start_reservations WHERE request = ?", (key,))
        db.commit()

    @classmethod
    def start(
        cls,
        request: Mapping[str, Any],
        admin_bin: str,
        *,
        before_unit: Callable[[Mapping[str, Any]], None] | None = None,
    ) -> dict[str, Any]:
        """Settles stale records, writes the record, prunes the history and starts the job's unit.

        Args:
            request: `node`, `action`, `inputs`, `admin` (`{"id": ..., "username": ...}`), and
                optionally `secret_fields` (the action's `secret` field names) and `cancellable`
                (True only when the catalogue gives the action a cancel), as `create` takes them.
            before_unit: Persists primary ownership and the receipt before starting the unit.
            admin_bin: This node's `ragon-admin`, by absolute path.

        Returns:
            Dict[str, Any]: The record as started, `failed` when the unit could not start.
        """
        cls.mark_interrupted()
        record = cls.create(
            request["node"],
            request["action"],
            request.get("inputs", {}),
            request["admin"],
            request.get("secret_fields", ()),
            request.get("cancellable", False),
        )
        if before_unit is not None:
            try:
                before_unit(record)
            except Exception:
                cls.forget_secrets(record["id"])
                cls.finish(record["id"], STATE_FAILED)
                raise
        # After the new record, so the 200 the history keeps count the new job too.
        try:
            cls.prune()
            if record.get("state") not in FINAL_STATES:
                cls.install_unit(admin_bin)
            current = cls.read(record["id"]) or record
            if current.get("state") in FINAL_STATES:
                cls.forget_secrets(record["id"])
                return current
            started = cls.systemctl(["start", "--no-block", cls.unit_name(record["id"])])
        except Exception as error:  # noqa: BLE001 - any failure must not leave secrets behind
            cls.forget_secrets(record["id"])
            note = TEXT["start_failed"].format(reason=str(error).strip()[-ERROR_MAX:])
            return cls.finish(record["id"], STATE_FAILED, note=note) or record
        if started.returncode == 0:
            return record
        note = TEXT["start_failed"].format(reason=started.stderr.strip()[-ERROR_MAX:])
        cls.forget_secrets(record["id"])
        return cls.finish(record["id"], STATE_FAILED, note=note) or record

    # -- running it (inside the unit) ------------------------------------------------------------

    @classmethod
    def finish(
        cls,
        job_id: str,
        state: str,
        result: Mapping[str, Any] | None = None,
        note: str = "",
        facts: Mapping[str, Any] | None = None,
    ) -> dict[str, Any] | None:
        """Ends an open job; an ended one keeps its state (a cancel is not overwritten).

        Args:
            job_id: The job's id.
            state: One of the final states.
            result: The result envelope; its `once` field is dropped.
            note: A one-line reason.
            facts: Record fields that hold only for the ended job, so they share its one write.

        Returns:
            Optional[Dict[str, Any]]: The record as it now stands.
        """

        def change(record: dict[str, Any]) -> bool:
            if record.get("state") not in OPEN_STATES:
                return False
            record.update(facts or {})
            record.update(state=state, ended=cls.stamp())
            if result is not None:
                record["result"] = {
                    key: value for key, value in result.items() if key != ONCE_FIELD
                }
            if note:
                record["note"] = note[:ERROR_MAX]
            return True

        return cls.update(job_id, change)

    @classmethod
    def progress_hook(
        cls, job_id: str, hidden: Mapping[str, Any] | None = None
    ) -> Callable[[int | None, str], None]:
        """The hook a function that knows its progress is given.

        Args:
            job_id: The job's id.
            hidden: The job's secret inputs, scrubbed from the stage.

        Returns:
            Callable[[Optional[int], str], None]: `hook(percent, stage)`; percent is clamped to
            0..100, None leaves it absent; the stage is one line.
        """

        def hook(percent: int | None, stage: str = "") -> None:
            def change(record: dict[str, Any]) -> bool:
                if record.get("state") != STATE_RUNNING:
                    return False
                if percent is not None:
                    record["progress"] = max(0, min(100, int(percent)))
                scrubbed = cls.scrub(str(stage), hidden or {})
                line = cls.scrub(" ".join(scrubbed.split()), hidden or {})
                record["stage"] = line[:STAGE_MAX]
                return True

            cls.update(job_id, change)
            cls.cap_log(job_id)

        return hook

    @classmethod
    def _append_log(
        cls,
        job_id: str,
        lines: Sequence[str],
        hidden: Mapping[str, Any] | None = None,
    ) -> None:
        """Appends scrubbed lines to `log.txt` and enforces the cap under one job lock."""
        secrets_map = hidden or {}
        payload = "".join(cls.scrub(str(line), secrets_map).rstrip("\n") + "\n" for line in lines)
        if not payload:
            return
        flags = os.O_WRONLY | os.O_CREAT | os.O_APPEND
        path = cls.job_dir(job_id) / LOG_FILE
        with cls.locked(job_id):
            with os.fdopen(
                cls.private_open(path, flags), "a", encoding="utf-8", newline="\n"
            ) as handle:
                handle.write(payload)
            cls._cap_log_unlocked(path, LOG_CAP_BYTES)

    @staticmethod
    def _prefix_table(needle: str) -> list[int]:
        """Builds the prefix table for linear-time suffix-to-prefix secret matching."""
        table = [0] * len(needle)
        matched = 0
        for index in range(1, len(needle)):
            while matched and needle[index] != needle[matched]:
                matched = table[matched - 1]
            if needle[index] == needle[matched]:
                matched += 1
            table[index] = matched
        return table

    @classmethod
    def _compile_needles(cls, hidden: Mapping[str, Any]) -> list[tuple[str, list[int]]]:
        """Pairs each secret needle (longest first) with its prefix table."""
        return [(needle, cls._prefix_table(needle)) for needle in cls._secret_needles(hidden)]

    @staticmethod
    def _partial_secret_suffix(text: str, compiled: Sequence[tuple[str, Sequence[int]]]) -> int:
        """Length of the longest suffix of `text` that is a proper prefix of any secret."""
        if not text or not compiled:
            return 0
        holdback = 0
        for needle, table in compiled:
            limit = len(needle) - 1
            if limit <= holdback:
                continue
            tail = text[-limit:]
            if needle[0] not in tail:
                continue
            matched = 0
            for char in tail:
                while matched and char != needle[matched]:
                    matched = table[matched - 1]
                if char == needle[matched]:
                    matched += 1
            if matched > holdback:
                holdback = matched
        return holdback

    @staticmethod
    def _match_spans(raw: str, needle: str) -> Iterator[tuple[int, int]]:
        """Yields every complete occurrence in order, including self-overlaps."""
        pos = raw.find(needle)
        while pos >= 0:
            yield pos, pos + len(needle)
            pos = raw.find(needle, pos + 1)

    @classmethod
    def _pending_secret_span(
        cls, raw: str, cut: int, compiled: Sequence[tuple[str, Sequence[int]]]
    ) -> tuple[int, int]:
        """Finds the connected run of complete, overlapping matches crossing the pending suffix."""
        spans = heapq.merge(*(cls._match_spans(raw, needle) for needle, _ in compiled))
        start = end = 0
        for left, right in spans:
            if left >= end:
                if left >= cut:
                    break
                start = left
            end = max(end, right)
        if start < cut < end:
            return start, end
        return cut, cut

    @classmethod
    def _advance_scrubbed(
        cls,
        scrubbed: str,
        raw: str,
        hidden: Mapping[str, Any],
        compiled: Sequence[tuple[str, Sequence[int]]],
        *,
        flush_all: bool = False,
    ) -> tuple[str, str]:
        """Moves finalized text from `raw` into `scrubbed`, holding back partial secret prefixes."""
        if not raw:
            return scrubbed, ""
        if flush_all or not compiled:
            return scrubbed + cls.scrub(raw, hidden), ""
        if len(compiled) == 1:
            needle = compiled[0][0]
            if needle in raw:
                parts = raw.split(needle)
                scrubbed += "".join(part + SECRET_PLACEHOLDER for part in parts[:-1])
                raw = parts[-1]
            hold = cls._partial_secret_suffix(raw, compiled)
            cut = len(raw) - hold
            return scrubbed + raw[:cut], raw[cut:]
        hold = cls._partial_secret_suffix(raw, compiled)
        if hold == 0:
            return scrubbed + cls.scrub(raw, hidden), ""
        cut = len(raw) - hold
        start, end = cls._pending_secret_span(raw, cut, compiled)
        scrubbed += cls.scrub(raw[:start], hidden)
        if cut - start > 2 * (len(compiled[0][0]) - 1):
            # Every character in this connected run belongs to a confirmed match.
            # Consume it as one replacement so a later read cannot change the split.
            return scrubbed + SECRET_PLACEHOLDER, raw[end:]
        return scrubbed, raw[start:]

    @staticmethod
    def _take_scrubbed_lines(
        scrubbed: str, raw_bytes: int = 0, *, flush_all: bool = False
    ) -> tuple[list[str], str]:
        """Extracts complete lines (or over-cap fragments) from already-scrubbed pending text."""
        lines: list[str] = []
        if _LF in scrubbed:
            parts = scrubbed.split(_LF)
            lines.extend(parts[:-1])
            scrubbed = parts[-1]
        if (flush_all and scrubbed) or (
            scrubbed and len(scrubbed.encode()) + raw_bytes >= UNIT_LINE_MAX_BYTES
        ):
            lines.append(scrubbed)
            scrubbed = ""
        return lines, scrubbed

    @staticmethod
    def _read_pipe_chunk(read_fd: int) -> bytes:
        """Reads up to 4 KiB from `read_fd`, returning `b""` on EOF or OS error."""
        try:
            return os.read(read_fd, 4096)
        except OSError:
            return b""

    @classmethod
    def _drain_ready_key(
        cls,
        selector: selectors.BaseSelector,
        key: selectors.SelectorKey,
        job_id: str,
        hidden: Mapping[str, Any],
        compiled: Sequence[tuple[str, Sequence[int]]],
    ) -> None:
        """Reads one ready pipe descriptor and appends scrubbed lines under the job lock."""
        read_fd = int(key.fd)
        state: dict[str, Any] = key.data
        decoder: codecs.IncrementalDecoder = state["decoder"]
        chunk = cls._read_pipe_chunk(read_fd)
        if not chunk:
            selector.unregister(read_fd)
            tail = decoder.decode(b"", final=True)
            scrubbed, _ = cls._advance_scrubbed(
                state["scrubbed"], state["raw"] + tail, hidden, compiled, flush_all=True
            )
            lines, _ = cls._take_scrubbed_lines(scrubbed, flush_all=True)
            with suppress(OSError):
                cls._append_log(job_id, lines, hidden)
            with suppress(OSError):
                os.close(read_fd)
            return
        decoded = decoder.decode(chunk, final=False)
        scrubbed, raw = cls._advance_scrubbed(
            state["scrubbed"], state["raw"] + decoded, hidden, compiled
        )
        lines, scrubbed = cls._take_scrubbed_lines(scrubbed, len(raw.encode()))
        state["scrubbed"] = scrubbed
        state["raw"] = raw
        with suppress(OSError):
            cls._append_log(job_id, lines, hidden)

    @classmethod
    def _drain_unit_output(
        cls, read_fds: Sequence[int], job_id: str, hidden: Mapping[str, Any]
    ) -> None:
        """Drains captured unit stdout and stderr pipes into the serialized job log."""
        if os.name == WINDOWS_OS_NAME and len(read_fds) > 1:
            # Windows selects only on sockets (whatever manager the job is told it has):
            # one thread per pipe, each blocking on its read.
            readers = [
                Thread(target=cls._drain_unit_output, args=((fd,), job_id, hidden), daemon=True)
                for fd in read_fds
            ]
            for reader in readers:
                reader.start()
            for reader in readers:
                reader.join()
            return
        compiled = cls._compile_needles(hidden)
        selector = selectors.DefaultSelector()
        try:
            for read_fd in read_fds:
                selector.register(
                    read_fd,
                    selectors.EVENT_READ,
                    {"decoder": cls._unit_output_decoder(), "scrubbed": "", "raw": ""},
                )
            while selector.get_map():
                for key, _ in cls._ready(selector):
                    cls._drain_ready_key(selector, key, job_id, hidden, compiled)
        finally:
            for key in list(selector.get_map().values()):
                with suppress(OSError):
                    os.close(int(key.fd))
            selector.close()

    @staticmethod
    def _unit_output_decoder() -> codecs.IncrementalDecoder:
        """Returns: a UTF-8 decoder for unit output; on Windows it folds the CRLF a text-mode child writes."""
        decoder = codecs.getincrementaldecoder("utf-8")("replace")
        if os.name == WINDOWS_OS_NAME:
            return cast(
                codecs.IncrementalDecoder, IncrementalNewlineDecoder(decoder, translate=True)
            )
        return decoder

    @staticmethod
    def _ready(selector: selectors.BaseSelector) -> list[tuple[selectors.SelectorKey, int]]:
        """Returns: the pipes to read now; on Windows the thread's one pipe, whose read blocks."""
        if os.name == WINDOWS_OS_NAME:
            return [(key, selectors.EVENT_READ) for key in list(selector.get_map().values())]
        return selector.select()

    @staticmethod
    def _redirect_standard_fds(mapping: Sequence[tuple[int, int]]) -> list[tuple[int, int]]:
        """Redirects open OS descriptors in `mapping` `(target_fd, source_fd)` and saves originals."""
        saved_fds: list[tuple[int, int]] = []
        for target_fd, source_fd in mapping:
            try:
                saved = os.dup(target_fd)
            except OSError:
                continue
            try:
                os.dup2(source_fd, target_fd)
            except OSError:
                os.close(saved)
                raise
            saved_fds.append((target_fd, saved))
        return saved_fds

    @staticmethod
    def _restore_standard_fds(saved_fds: Sequence[tuple[int, int]]) -> None:
        """Restores OS descriptors saved by `_redirect_standard_fds`."""
        for target_fd, saved in saved_fds:
            try:
                os.dup2(saved, target_fd)
            finally:
                os.close(saved)

    @staticmethod
    def _open_pipe_stream(write_fd: int) -> TextIOWrapper:
        """Wraps `write_fd` in a write-through UTF-8 text stream that owns the descriptor."""
        stream = cast(
            TextIOWrapper,
            os.fdopen(write_fd, "w", encoding="utf-8", errors="replace", buffering=1, newline="\n"),
        )
        stream.reconfigure(write_through=True)
        return stream

    @classmethod
    @contextmanager
    def discard_output(cls) -> Iterator[None]:
        """Discards a result handler's raw Python and inherited child output at the source."""
        with Path(os.devnull).open("w", encoding="utf-8") as sink:
            saved = cls._redirect_standard_fds(((1, sink.fileno()), (2, sink.fileno())))
            try:
                with redirect_stdout(sink), redirect_stderr(sink):
                    yield
            finally:
                cls._restore_standard_fds(saved)

    @classmethod
    @contextmanager
    def unit_output(cls, job_id: str, hidden: Mapping[str, Any] | None = None) -> Iterator[None]:
        """Routes unit stdout and stderr through the locked, scrubbed and capped job log.

        Redirects OS descriptors 1 and 2 (inherited by child processes) and Python's
        `sys.stdout` and `sys.stderr` onto pipes drained under `locked(job_id)`.

        Args:
            job_id: The job's id.
            hidden: The job's secret inputs, scrubbed from every line.

        Yields:
            None: While stdout and stderr are routed to the job log.
        """
        cls.job_dir(job_id)
        for existing in (sys.stdout, sys.stderr):
            if existing is not None:
                with suppress(OSError, ValueError):
                    existing.flush()
        out_read, out_write = os.pipe()
        try:
            err_read, err_write = os.pipe()
        except OSError:
            os.close(out_read)
            os.close(out_write)
            raise
        reader = Thread(
            target=cls._drain_unit_output,
            args=((out_read, err_read), job_id, dict(hidden or {})),
            name=f"admin-job-log-{job_id}",
            daemon=True,
        )
        reader.start()
        raw_writes = [out_write, err_write]
        streams: list[TextIOWrapper] = []
        saved_fds: list[tuple[int, int]] = []
        old_stdout, old_stderr = sys.stdout, sys.stderr
        try:
            out_stream = cls._open_pipe_stream(out_write)
            raw_writes.remove(out_write)
            streams.append(out_stream)
            err_stream = cls._open_pipe_stream(err_write)
            raw_writes.remove(err_write)
            streams.append(err_stream)
            saved_fds = cls._redirect_standard_fds(
                ((1, out_stream.fileno()), (2, err_stream.fileno()))
            )
            sys.stdout = out_stream
            sys.stderr = err_stream
            yield
        finally:
            for stream in streams:
                with suppress(OSError, ValueError):
                    stream.flush()
            sys.stdout = old_stdout
            sys.stderr = old_stderr
            cls._restore_standard_fds(saved_fds)
            for stream in streams:
                with suppress(OSError, ValueError):
                    stream.close()
            for fd in raw_writes:
                with suppress(OSError):
                    os.close(fd)
            reader.join(timeout=5.0)

    @classmethod
    def log_hook(
        cls, job_id: str, hidden: Mapping[str, Any] | None = None
    ) -> Callable[[str], None]:
        """Args: job_id: The job's id, hidden: The job's secret inputs, scrubbed from every line.

        Returns:
            Callable[[str], None]: Appends one line to the job's log, keeping it under its cap.
        """

        def hook(line: str) -> None:
            scrubbed = cls.scrub(str(line), hidden or {})
            cls._append_log(job_id, [scrubbed.rstrip("\n")], hidden)

        return hook

    @classmethod
    @contextmanager
    def _process_worker_lock(cls, key: str) -> Iterator[bool]:
        with cls._WORKER_GUARD:
            if key in cls._ACTIVE_WORKERS:
                yield False
                return
            cls._ACTIVE_WORKERS.add(key)
        try:
            yield True
        finally:
            with cls._WORKER_GUARD:
                cls._ACTIVE_WORKERS.discard(key)

    @classmethod
    @contextmanager
    def worker_lock(cls, job_id: str) -> Iterator[bool]:
        """Holds the job's exclusive worker lock for the lifetime of one `execute` run."""
        directory = cls.job_dir(job_id)
        if not directory.is_dir():
            yield False
            return
        lock_path = directory / WORKER_LOCK_FILE
        key = str(lock_path.resolve())
        descriptor = cls.private_open(lock_path, os.O_WRONLY | os.O_CREAT | os.O_APPEND)
        # Windows has no `fchmod` (Python before 3.13): the job folder's ACL keeps it private.
        with suppress(OSError, AttributeError):
            os.fchmod(descriptor, PRIVATE_MODE)
        with os.fdopen(descriptor, "a") as handle:
            try:
                FileLock.lock(handle, wait=False)
            except BlockingIOError:
                yield False
                return
            except RuntimeError:
                with cls._process_worker_lock(key) as held:
                    yield held
                return
            try:
                yield True
            finally:
                FileLock.unlock(handle)

    @classmethod
    def worker_running(cls, job_id: str) -> bool:
        """Whether an `execute` worker currently holds this job's exclusive worker lock."""
        lock_path = cls.job_dir(job_id) / WORKER_LOCK_FILE
        if not lock_path.is_file():
            return False
        key = str(lock_path.resolve())
        try:
            descriptor = os.open(lock_path, os.O_WRONLY | os.O_APPEND)
        except OSError:
            return False
        with os.fdopen(descriptor, "a") as handle:
            try:
                FileLock.lock(handle, wait=False)
            except BlockingIOError:
                return True
            except RuntimeError:
                with cls._WORKER_GUARD:
                    return key in cls._ACTIVE_WORKERS
            FileLock.unlock(handle)
            return False

    @classmethod
    def _claim_queued(
        cls, job_id: str, uncontained: bool = False
    ) -> tuple[dict[str, Any], dict[str, Any]] | None:
        """Claims a `queued` job as `running` once and consumes its secrets only on win.

        Args:
            job_id: The job's id.
            uncontained: True when its processes are not contained; recorded with the claim, so
                a cancel can never see the running job without it.
        """
        if not cls.job_dir(job_id).is_dir():
            return None
        with cls.locked(job_id):
            record = cls.read(job_id)
            if record is None:
                cls._discard_secrets(job_id)
                return None
            if record.get("state") != STATE_QUEUED:
                return None
            expected = record.pop("secret_fields", None)
            if expected is None:
                expected = [k for k, v in record["inputs"].items() if v == SECRET_PLACEHOLDER]
            record["state"] = STATE_RUNNING
            if uncontained:
                record["uncontained"] = True
            cls.write(record)
            path = cls.job_dir(job_id) / SECRETS_FILE
            try:
                hidden = json.loads(path.read_bytes()) if expected else {}
                if not isinstance(hidden, dict) or set(hidden) != set(expected):
                    raise ValueError("incomplete private inputs")
                path.unlink(missing_ok=not expected)
            except (OSError, ValueError):
                record.update(
                    state=STATE_FAILED, ended=cls.stamp(), note="Private inputs unavailable."
                )
                cls.write(record)
                cls._discard_secrets(job_id)
                return None
            return record, hidden

    @classmethod
    def execute(
        cls,
        job_id: str,
        function: Callable[..., Mapping[str, Any]],
        *,
        private_output: bool = False,
        facts: Mapping[str, Any] | None = None,
    ) -> int:
        """Runs a queued job's function in the unit and records how it ended.

        The runner's job mode calls this with the action's function. The function gets the
        inputs (secrets restored), the progress hook and the log hook, and returns the result
        envelope; `ok: false` or an exception make the job `failed`. Every secret input's value
        is scrubbed from the log, the stage, the error and the result before they are written,
        and the unit's stdout and stderr are routed through the same serialized log writer.

        Args:
            job_id: The job's id.
            private_output: Discard raw output and exception details from result handlers.
            function: `function(inputs, progress=..., log=...)`.
            facts: Record fields the function fills in while it runs; they join the record with its end.

        Returns:
            int: 0 when the job is done, 1 otherwise.
        """
        NativeJobUnits.limit_run_time()
        # On macOS launchd ends only the job's process group, so nothing there is contained.
        uncontained = NativeJobUnits.needed() and not NativeJobUnits.contain_children()
        with cls.worker_lock(job_id) as held:
            if not held:
                return 1
            try:
                claimed = cls._claim_queued(job_id, uncontained)
            except OSError:
                return 1
            if claimed is None:
                return 1
            record, hidden = claimed
            inputs = {**record.get("inputs", {}), **hidden}
            log = (lambda line: None) if private_output else cls.log_hook(job_id, hidden)
            progress = (
                (lambda percent, stage: None)
                if private_output
                else cls.progress_hook(job_id, hidden)
            )
            try:
                output = cls.discard_output() if private_output else cls.unit_output(job_id, hidden)
                with output:
                    result = dict(function(inputs, progress=progress, log=log))
            except Exception as error:  # noqa: BLE001 - any failure of the function ends the job as failed
                if private_output:
                    cls.finish(job_id, STATE_FAILED, {"ok": False}, facts=facts)
                    return 1
                message = cls.scrub(str(error), hidden)
                log(f"error: {type(error).__name__}: {message}")
                failure = {"ok": False, "error": message[:ERROR_MAX]}
                cls.finish(job_id, STATE_FAILED, failure, facts=facts)
                return 1
            # `ok` decides the state and is no secret: a hidden input never rewrites it.
            ok = result.pop("ok", True)
            result = {"ok": ok, **cls.scrub(result, hidden)}
            state = STATE_DONE if ok else STATE_FAILED
            ended = cls.finish(job_id, state, result, facts=facts)
            cls.cap_log(job_id)
            return 0 if ended and ended.get("state") == STATE_DONE else 1

    @staticmethod
    def _cap_log_unlocked(path: Path, cap: int) -> bool:
        """Cuts `path` in place to its last `cap` bytes on a line boundary (caller holds lock)."""
        if path.stat().st_size <= cap:
            return False
        with path.open("r+b") as handle:
            if handle.seek(0, os.SEEK_END) <= cap:
                return False
            handle.seek(-cap, os.SEEK_END)
            tail = handle.read()
            newline = tail.find(b"\n")
            if 0 <= newline < len(tail) - 1:
                tail = tail[newline + 1 :]
            handle.seek(0)
            handle.write(tail)
            handle.truncate()
        return True

    @classmethod
    def cap_log(cls, job_id: str, cap: int | None = None) -> bool:
        """Keeps the end of the log when it passes its cap, cut at a line start.

        The log hook and captured unit output share the job lock with this rewrite. Rewriting
        in place keeps open readers attached to the same file.

        Args:
            job_id: The job's id.
            cap: The most bytes the log keeps; 5 MB when absent.

        Returns:
            bool: True when the log was cut.
        """
        cap = LOG_CAP_BYTES if cap is None else cap
        path = cls.job_dir(job_id) / LOG_FILE
        try:
            if path.stat().st_size <= cap:
                return False
            with cls.locked(job_id):
                return cls._cap_log_unlocked(path, cap)
        except OSError:
            return False

    @classmethod
    def read_log_tail(cls, job_id: str, limit: int) -> str:
        """Read at most the last limit bytes from this job's regular log file."""
        name = cls.job_dir(job_id).name
        # Windows has neither of the first two flags, and would translate line ends without the last.
        flags = os.O_RDONLY
        for name_of_flag in ("O_NONBLOCK", "O_NOFOLLOW", "O_BINARY"):
            flags |= getattr(os, name_of_flag, 0)
        with (
            cls._directory_fd(cls.jobs_dir()) as store,
            cls._directory_fd(name, dir_fd=store) as directory,
        ):
            descriptor = (
                cls._open_plain_file(directory / LOG_FILE, flags)
                if isinstance(directory, Path)
                else os.open(LOG_FILE, flags, dir_fd=directory)
            )
            with os.fdopen(descriptor, "rb") as stream:
                return cls._tail_of(stream.fileno(), limit)

    @staticmethod
    def _open_plain_file(path: Path, flags: int) -> int:
        """Open a file by path, refusing a link or anything swapped in between the look and the open."""
        seen = path.lstat()
        if not stat.S_ISREG(seen.st_mode):
            raise ValueError("invalid job log")
        descriptor = os.open(path, flags)
        if not os.path.samestat(seen, os.fstat(descriptor)):
            os.close(descriptor)
            raise ValueError("invalid job log")
        return descriptor

    @staticmethod
    def _tail_of(descriptor: int, limit: int) -> str:
        """The last limit bytes of an open log, refused unless it is a regular file."""
        info = os.fstat(descriptor)
        if not stat.S_ISREG(info.st_mode):
            raise ValueError("invalid job log")
        # `os.pread` is Unix only.
        os.lseek(descriptor, max(0, info.st_size - limit), os.SEEK_SET)
        tail = bytearray()
        while len(tail) < limit and (chunk := os.read(descriptor, limit - len(tail))):
            tail.extend(chunk)
        return tail.decode("utf-8", "replace")

    @classmethod
    def read_log(cls, job_id: str, offset: int = 0) -> tuple[str, int]:
        """What `admin-job log` relays: the log from an offset on.

        Args:
            job_id: The job's id.
            offset: The byte offset already read; past the end (the log was cut) reads from 0.

        Returns:
            Tuple[str, int]: The new text and the offset to ask for next.
        """
        path = cls.job_dir(job_id) / LOG_FILE
        try:
            with path.open("rb") as handle:
                size = handle.seek(0, os.SEEK_END)
                start = offset if 0 <= offset <= size else 0
                handle.seek(start)
                data = handle.read()
        except OSError:
            return "", offset
        return data.decode("utf-8", "replace"), start + len(data)

    # -- status, cancel, interrupted, pruning ----------------------------------------------------

    @classmethod
    def status(cls, job_id: str) -> dict[str, Any] | None:
        """What `admin-job status` answers: the record, an open one first settled against its unit.

        Args:
            job_id: The job's id.

        Returns:
            Optional[Dict[str, Any]]: The record, or None.
        """
        record = cls.read(job_id)
        if record is not None and cls.is_stale(record):
            record = cls.interrupt(job_id) or record
        return record

    @classmethod
    def is_stale(cls, record: Mapping[str, Any]) -> bool:
        """Args: record: A job's record.

        Returns:
            bool: True for a running job whose unit is gone, or a queued one whose unit failed or
                never came up. A unit the manager cannot be asked about is not gone: the job keeps
                its state.
        """
        state = record.get("state")
        if state not in OPEN_STATES or cls.worker_running(record["id"]):
            return False
        unit = cls.unit_state(record["id"])
        if state == STATE_QUEUED and unit != UNIT_FAILED:
            started = cls.parse_time(record.get("started"))
            if started is not None and cls.now() - started < QUEUED_GRACE:
                return False
        return unit in ENDED_UNIT_STATES

    @classmethod
    def interrupt(cls, job_id: str) -> dict[str, Any] | None:
        """Marks an open job whose unit is gone `interrupted`, read again under the lock.

        A rollback goes on without its job, so such a job stays open until its answer is there or late.

        Args:
            job_id: The job's id.

        Returns:
            Optional[Dict[str, Any]]: The record as it now stands.
        """
        known = cls.read(job_id)
        goes_on = known is not None and cls._goes_on_alone(known)
        late = cls._late_end(known) if known is not None and goes_on else None
        if goes_on and late is None:
            return known

        def change(record: dict[str, Any]) -> bool:
            if not cls.is_stale(record):
                return False
            if late is not None:
                state = STATE_DONE if late["ok"] else STATE_FAILED
                record.update(state=state, ended=cls.stamp(), result=late)
                return True
            record.update(
                state=STATE_INTERRUPTED,
                ended=cls.stamp(),
                note=TEXT["interrupted"],
            )
            return True

        record = cls.update(job_id, change)
        if record and record.get("state") == STATE_INTERRUPTED:
            cls.forget_secrets(job_id)
        return record

    @staticmethod
    def _names_kept_version(action: object, inputs: object) -> bool:
        return action == ROLLBACK and isinstance(inputs, Mapping) and bool(inputs.get("previous"))

    @classmethod
    def may_cancel(cls, action: str, inputs: object) -> bool:
        """Whether stopping the job stops the action; `ragon-rescue` goes on without the job."""
        return action not in NO_CANCEL_ACTIONS and not cls._names_kept_version(action, inputs)

    @classmethod
    def _goes_on_alone(cls, record: Mapping[str, Any]) -> bool:
        """Whether the job asked `ragon-rescue` for a kept version; one that never ran asked nobody."""
        named = cls._names_kept_version(record.get("action"), record.get("inputs"))
        return record.get("state") == STATE_RUNNING and named

    @classmethod
    def _late_end(cls, record: Mapping[str, Any]) -> dict[str, Any] | None:
        from dreamference.admin.update_generations import UpdateGenerations

        started = cls.parse_time(record.get("started"))
        # Without a start there is no limit to wait for.
        age = (cls.now() - started).total_seconds() if started is not None else float("inf")
        return UpdateGenerations.late_end(record, age)

    @classmethod
    def mark_interrupted(cls) -> list[str]:
        """Settles every open record whose unit is gone (the runner does this at its next start).

        Returns:
            List[str]: The ids now `interrupted`.
        """
        marked = []
        for record in cls.records():
            if cls.is_stale(record):
                settled = cls.interrupt(record["id"])
                if settled and settled.get("state") == STATE_INTERRUPTED:
                    marked.append(record["id"])
        return marked

    # -- the node's change lock (§5.2) ------------------------------------------------------------

    @classmethod
    @contextmanager
    def change_lock(cls) -> Iterator[bool]:
        """Holds this node's change lock file while one changing request checks and starts.

        The lock of a job that runs is its record (`change_holder`); this file only keeps two
        requests from both finding the node free. It is never waited for.

        Yields:
            bool: True while held; False when another request holds it now.
        """
        directory = cls.private_dir(cls.jobs_dir())
        descriptor = cls.private_open(
            directory / CHANGE_LOCK_FILE, os.O_WRONLY | os.O_CREAT | os.O_APPEND
        )
        with os.fdopen(descriptor, "a") as handle:
            try:
                FileLock.lock(handle, wait=False)
            except BlockingIOError:
                yield False
                return
            try:
                yield True
            finally:
                FileLock.unlock(handle)

    @classmethod
    def change_holder(cls, changing: Callable[[Mapping[str, Any]], bool]) -> dict[str, Any] | None:
        """The job that holds this node's change lock until it ends (§5.2, RQ-24.1).

        A job holds it while its record is `queued` or `running` and its unit is not known to be
        gone (a manager that cannot be asked keeps it held), and while a `cancelled` job's unit
        still stops. `done`, `failed` and `interrupted` let go. Call it under `change_lock`.

        Args:
            changing: Whether a record's action changes the node (read actions never hold it).

        Returns:
            Optional[Dict[str, Any]]: The holding record, or None when the node is free.

        Raises:
            OSError: When the job store, or the record of a job whose unit may run, cannot be
                read (the caller refuses: fail closed).
        """
        try:
            with cls._directory_fd(cls.jobs_dir()) as store_fd:
                history, _ = cls._history_at(store_fd)
                names = cls._list_dir_at(store_fd)
                folders = [name for name in names if JOB_ID.fullmatch(name)]
        except FileNotFoundError:
            return None
        # A job folder whose record cannot be read may still run: it holds the node until its
        # unit is known to be gone (a folder of a create that failed never had a unit).
        readable = {str(record.get("id")) for record, _ in history}
        for name in folders:
            if name not in readable and cls.unit_state(name) not in ENDED_UNIT_STATES:
                raise OSError(f"job {name} has no readable record")
        for record, _ in history:
            if cls.holds_node(record) and changing(record):
                return record
        return None

    @classmethod
    def _present_log_tail(cls, job_id: str) -> list[str]:
        """Reads at most the last 200 lines / 64 KiB of `log.txt`, clipping overlong lines."""
        path = cls.job_dir(job_id) / LOG_FILE
        try:
            with path.open("rb") as handle:
                size = handle.seek(0, os.SEEK_END)
                if size <= 0:
                    return []
                start = max(0, size - PRESENT_LOG_TAIL_BYTES)
                handle.seek(start)
                data = handle.read(PRESENT_LOG_TAIL_BYTES)
        except OSError:
            return []
        if start > 0:
            newline = data.find(b"\n")
            if newline != -1 and newline + 1 < len(data):
                data = data[newline + 1 :]
        raw_lines = data.decode("utf-8", "replace").splitlines()[-PRESENT_LOG_TAIL:]
        kept_rev: list[str] = []
        used_bytes = 0
        for line in reversed(raw_lines):
            clipped = line[:PRESENT_LOG_LINE_CHARS]
            cost = len(clipped.encode("utf-8", "replace")) + 1
            if kept_rev and used_bytes + cost > PRESENT_LOG_TAIL_BYTES:
                break
            kept_rev.append(clipped)
            used_bytes += cost
        kept_rev.reverse()
        return kept_rev

    @staticmethod
    def present(record: Mapping[str, Any]) -> dict[str, Any]:
        """Returns a job record stripped of `once` and raw bundle data."""
        shown = dict(record)
        result = shown.get("result")
        if isinstance(result, Mapping):
            cleaned_result = {
                key: val
                for key, val in result.items()
                if key not in (ONCE_FIELD, REFUSAL_FIELD) and key not in HIDDEN_BUNDLE_FIELDS
            }
            fields = cleaned_result.get("fields")
            if isinstance(fields, Mapping):
                cleaned_result["fields"] = {
                    key: val for key, val in fields.items() if key not in HIDDEN_BUNDLE_FIELDS
                }
            shown["result"] = cleaned_result
        if shown.get("state") == STATE_CANCELLED and AdminJobs.holds_node(record):
            shown["state"] = STATE_RUNNING
        job_id = shown.get("id")
        if LOG_FIELD not in shown and isinstance(job_id, str) and JOB_ID.fullmatch(job_id):
            with suppress(OSError, ValueError):
                tail = AdminJobs._present_log_tail(job_id)
                if tail:
                    shown[LOG_FIELD] = tail
        return shown

    @classmethod
    def verify_bundle_download(
        cls,
        job_id: object,
        *,
        expected_node: str,
        admin_id: str,
    ) -> dict[str, object]:
        """Verify ownership, node, terminal state, and digest for a `diag.bundle` download.

        Never returns archive bytes: callers receive verified metadata only and read the regular
        `bundle.tar.gz` file directly for attachment streaming.

        Args:
            job_id: Candidate job identifier.
            expected_node: Node id of this store (`NodeIdentity.read()`).
            admin_id: Authenticated user id of the requesting admin.

        Returns:
            dict[str, object]: `ok: True` with verified metadata, or `ok: False` with `refused`.
        """
        try:
            archive_path = cls.bundle_path(job_id)
        except ValueError:
            return {"ok": False, "local": False, "refused": "no_job"}
        assert isinstance(job_id, str)
        record = cls.status(job_id)
        if record is None:
            return {"ok": False, "local": False, "refused": "no_job"}
        gate_refusal = cls._check_bundle_record(
            record, expected_node=expected_node, admin_id=admin_id
        )
        if gate_refusal is not None:
            return {"ok": False, "local": True, "refused": gate_refusal}
        return cls._verify_bundle_file(job_id, expected_node, archive_path, record)

    @staticmethod
    def _check_bundle_record(
        record: Mapping[str, Any],
        *,
        expected_node: str,
        admin_id: str,
    ) -> str | None:
        inputs = record.get("inputs")
        target_input = inputs.get("node") if isinstance(inputs, Mapping) else None
        if (
            not expected_node
            or record.get("node") != expected_node
            or target_input != expected_node
        ):
            return "wrong_node"
        if record.get("action") != DIAG_BUNDLE_ACTION:
            return "no_bundle"
        starter = record.get("admin")
        starter_id = starter.get("id") if isinstance(starter, Mapping) else None
        if not admin_id or not isinstance(starter_id, str) or starter_id != admin_id:
            return "unowned_job"
        state = record.get("state")
        if state in OPEN_STATES:
            return "not_ready"
        result = record.get("result")
        if state != STATE_DONE or not isinstance(result, Mapping) or result.get("ok") is not True:
            return "failed"
        return None

    @staticmethod
    def _verify_bundle_file(
        job_id: str,
        expected_node: str,
        archive_path: Path,
        record: Mapping[str, Any],
    ) -> dict[str, object]:
        meta = AdminJobs._extract_bundle_meta(record)
        if meta is None:
            return {"ok": False, "local": True, "refused": "failed"}
        expected_size, expected_sha, raw_name = meta
        digest_ok = AdminJobs._bundle_digest_matches(archive_path, expected_size, expected_sha)
        if not digest_ok:
            return {"ok": False, "local": True, "refused": "failed"}
        safe_name = (
            raw_name
            if isinstance(raw_name, str)
            and re.fullmatch(r"[A-Za-z0-9._-]{1,120}\.tar\.gz", raw_name)
            else f"ragon-support-{expected_node}-{job_id}.tar.gz"
        )
        return {
            "ok": True,
            "local": True,
            "node": expected_node,
            "job": job_id,
            "fileName": safe_name,
            "byteSize": expected_size,
            "sha256": expected_sha,
        }

    @staticmethod
    def _extract_bundle_meta(record: Mapping[str, Any]) -> tuple[int, str, object] | None:
        result = record.get("result")
        fields = result.get("fields") if isinstance(result, Mapping) else None
        if not isinstance(fields, Mapping):
            return None
        expected_size = fields.get("byteSize")
        expected_sha = fields.get("sha256")
        if (
            not isinstance(expected_size, int)
            or isinstance(expected_size, bool)
            or expected_size <= 0
            or expected_size > BUNDLE_CAP_BYTES
            or not isinstance(expected_sha, str)
            or len(expected_sha) != SHA256_HEX_LEN
        ):
            return None
        return expected_size, expected_sha, fields.get("fileName")

    @staticmethod
    def _bundle_digest_matches(archive_path: Path, expected_size: int, expected_sha: str) -> bool:
        flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
        try:
            fd = os.open(archive_path, flags)
        except OSError:
            return False
        try:
            info = os.fstat(fd)
            if not stat.S_ISREG(info.st_mode) or info.st_size != expected_size:
                return False
            hasher = hashlib.sha256()
            read_bytes = 0
            while read_bytes <= BUNDLE_CAP_BYTES:
                chunk = os.read(fd, 65536)
                if not chunk:
                    break
                read_bytes += len(chunk)
                hasher.update(chunk)
        except OSError:
            return False
        finally:
            os.close(fd)
        return read_bytes == expected_size and hasher.hexdigest() == expected_sha

    @classmethod
    def holds_node(cls, record: Mapping[str, Any]) -> bool:
        """Whether a job still holds its node: open and not settled as gone, or cancelled and stopping.

        Args:
            record: A job's record; an open one whose unit is gone is settled `interrupted` here.

        Returns:
            bool: True until the job's end is known.
        """
        if cls.worker_running(record["id"]):
            return True
        state = record.get("state")
        if state == STATE_CANCELLED:
            return cls.unit_state(record["id"]) not in ENDED_UNIT_STATES
        if state not in OPEN_STATES:
            return False
        if not cls.is_stale(record):
            return True
        settled = cls.interrupt(record["id"])
        return settled is None or settled.get("state") in OPEN_STATES

    @classmethod
    def cancel(cls, job_id: str, by: Mapping[str, str]) -> dict[str, Any]:
        """Marks an open job cancelled and stops its unit; the result says what that did not do.

        The unit is the job's boundary: its control group has whatever the job started, and it is
        ended only when the manager says so (`present` shows the job as running until then). A job
        whose stop failed can be cancelled again while its unit is not known to have ended.

        Args:
            job_id: The job's id.
            by: `{"id": ..., "username": ...}` of the admin who cancelled it.

        Returns:
            Dict[str, Any]: The record, now `cancelled`.

        Raises:
            ValueError: When there is no such job, it has no cancel, or it already ended.
        """
        refused: list[str] = []

        def change(record: dict[str, Any]) -> bool:
            if not record.get("cancellable", False) or record.get("action") in NO_CANCEL_ACTIONS:
                refused.append(TEXT["no_cancel"].format(action=record.get("action")))
                return False
            if record.get("state") not in OPEN_STATES and not cls._stop_owed(record):
                refused.append(TEXT["already_ended"].format(state=record.get("state")))
                return False
            record.pop("result", None)
            record.update(
                state=STATE_CANCELLED,
                ended=cls.stamp(),
                cancelled_by={"id": str(by.get("id", "")), "username": str(by.get("username", ""))},
            )
            if record.get("uncontained"):
                # The native runner's shape: clients read `result.summary` of a cancelled job.
                record["result"] = {"summary": TEXT["may_still_run"]}
            return True

        record = cls.update(job_id, change)
        if record is None:
            raise ValueError(TEXT["no_such_job"])
        if refused:
            raise ValueError(refused[0])
        cls.forget_secrets(job_id)
        uncontained = bool(record.get("uncontained"))
        if uncontained:
            cls._append_log(job_id, [TEXT["may_still_run"]])
        said = cls._stop_unit(job_id)
        if said is None:
            return record

        def tell(record: dict[str, Any]) -> bool:
            record["result"] = said
            if uncontained:  # The failed stop comes first; the warning stays beside it.
                said["summary"] = f"{said['summary']} {TEXT['may_still_run']}"
            return True

        return cls.update(job_id, tell) or record

    @classmethod
    def _stop_unit(cls, job_id: str) -> dict[str, Any] | None:
        """Asks for the stop of a cancelled job's unit.

        Returns:
            Optional[Dict[str, Any]]: The job's result: what the cancel did not do, and under
            `REFUSAL_FIELD` what to answer while the program may still run. None when the stop is under way.
        """
        before = cls.unit_state(job_id)
        try:
            code = cls.systemctl(["stop", "--no-block", cls.unit_name(job_id)]).returncode
        except (OSError, subprocess.SubprocessError):
            code = -1
        if code != 0:
            cls._append_log(job_id, [TEXT["stop_failed"].format(code=code)])
        after = cls.unit_state(job_id)
        if after == UNIT_UNKNOWN:
            return {"summary": TEXT["cancel_unknown"], REFUSAL_FIELD: TEXT["still_unknown"]}
        if after in ENDED_UNIT_STATES and (code != 0 or before == after):
            if not cls.worker_running(job_id):
                return {"summary": TEXT["cancel_gone"]}
        elif code == 0:
            return None
        # The unit still runs, or the job runs outside it.
        return {
            "summary": TEXT["cancel_failed"].format(code=code),
            REFUSAL_FIELD: TEXT["still_runs"].format(code=code),
        }

    @classmethod
    def _stop_owed(cls, record: Mapping[str, Any]) -> bool:
        """Whether a cancel did not stop the job's program, which may still run."""
        result = record.get("result")
        failed = isinstance(result, Mapping) and REFUSAL_FIELD in result
        return record.get("state") == STATE_CANCELLED and failed and cls.holds_node(record)

    @classmethod
    def cancel_answer(cls, record: Mapping[str, Any]) -> dict[str, Any]:
        """Args: record: What `cancel` returned.

        Returns:
            Dict[str, Any]: The answer to the admin: the record, or a refusal while its program may
            still run because the stop failed.
        """
        if cls._stop_owed(record):
            return {"ok": False, "refused": "cancel", "summary": record["result"][REFUSAL_FIELD]}
        return {"ok": True, "record": cls.present(record)}

    @staticmethod
    def expired(records: Sequence[Mapping[str, Any]], now: datetime) -> list[Mapping[str, Any]]:
        """Which ended records the history drops: past the newest 200, or older than 90 days.

        Args:
            records: One node's records or index entries, newest first.
            now: The time to measure the age from.

        Returns:
            List[Mapping[str, Any]]: The ended ones to remove; open ones are never removed.
        """
        dropped = []
        for position, record in enumerate(records):
            if record.get("state") not in FINAL_STATES:
                continue
            when = AdminJobs.parse_time(record.get("ended")) or AdminJobs.parse_time(
                record.get("started")
            )
            if position >= KEEP_JOBS or when is None or now - when > KEEP_AGE:
                dropped.append(record)
        return dropped

    @classmethod
    def prune(cls) -> list[str]:
        """Removes the ended jobs the history no longer keeps, with their logs and units.

        On launchd and Windows an ended job's service or task is removed first; a job whose
        unit is not known to be gone keeps its folder until a later prune.

        Returns:
            List[str]: The ids removed.
        """
        try:
            with cls._directory_fd(cls.jobs_dir()) as store_fd:
                history, pending = cls._history_at(store_fd)
                records = [record for record, _ in history]
                to_remove = {record["id"] for record in cls.expired(records, cls.now())} | pending
                return [
                    record["id"]
                    for record, name in history
                    if record["id"] in to_remove
                    and not cls.holds_node(record)
                    # The unit goes before its folder: the definition names what to remove.
                    and NativeJobUnits.release(record["id"], cls.jobs_dir())
                    and cls._prune_job(store_fd, name, record)
                ]
        except OSError:
            return []

    @classmethod
    def _prune_job(cls, store_fd: int | Path, pending: str, record: Mapping[str, Any]) -> bool:
        job_id = record["id"]
        try:
            try:
                cls._stat_child_at(store_fd, job_id)
            except FileNotFoundError:
                # A previous prune may have removed the directory before dropping its record.
                with suppress(FileNotFoundError):
                    cls._unlink_at(store_fd, pending)
                return False
            with cls._directory_fd(job_id, dir_fd=store_fd) as job_fd:
                if cls._prune_name(job_id, cls._stat_dir_at(job_fd)) != pending:
                    return False
                if not cls._stage_prune_at(store_fd, job_fd, pending, record):
                    return False
                current = cls._stat_child_at(store_fd, job_id)
                if cls._prune_name(job_id, current) != pending:
                    return False
                cls._rmdir_at(store_fd, job_id)
            with suppress(FileNotFoundError):
                cls._unlink_at(store_fd, pending)
        except OSError:
            # A stray directory, replacement or concurrent cleanup can prevent removal.
            return False
        return True

    @classmethod
    def _stage_prune_at(
        cls,
        store_fd: int | Path,
        job_fd: int | Path,
        pending: str,
        record: Mapping[str, Any],
    ) -> bool:
        children = cls._list_dir_at(job_fd)
        recorded = RECORD_FILE in children
        directory, name = (job_fd, RECORD_FILE) if recorded else (store_fd, pending)
        if cls._read_record_at(directory, name, record["id"]) != record:
            return False
        for child in children:
            if child != RECORD_FILE:
                with suppress(FileNotFoundError):
                    cls._unlink_at(job_fd, child)
        # Move the existing record before rmdir. A failure leaves it readable through
        # the store without rewriting through the job's name.
        if recorded:
            cls._rename_at(job_fd, RECORD_FILE, store_fd, pending)
        return True

    # -- the primary's index ---------------------------------------------------------------------

    @classmethod
    @contextmanager
    def _index_guard(cls, home: Path | None = None) -> Iterator[None]:
        """Serializes local id allocation with primary index writers."""
        path = cls.index_path(home)
        path.parent.mkdir(mode=PRIVATE_DIR_MODE, parents=True, exist_ok=True)
        path.parent.chmod(PRIVATE_DIR_MODE)
        set_windows_acl(path.parent, private=True)
        lock = cls.private_open(
            path.with_name(f".{INDEX_FILE}.lock"), os.O_WRONLY | os.O_CREAT | os.O_APPEND
        )
        with os.fdopen(lock, "a") as handle:
            FileLock.lock(handle)
            try:
                yield
            finally:
                FileLock.unlock(handle)

    @classmethod
    @contextmanager
    def index_locked(cls, home: Path | None = None) -> Iterator[list[dict[str, Any]]]:
        """Holds the index's lock and yields its entries; the list is written back when the block ends.

        Args:
            home: Optional home root override for callers bound to an explicit home folder.

        Yields:
            List[Dict[str, Any]]: The entries, to be changed in place.
        """
        with cls._index_guard(home):
            entries = cls.index_entries(home, strict=True)
            yield entries
            cls._replace_index(entries, home)

    @classmethod
    def _replace_index(cls, entries: Sequence[Mapping[str, Any]], home: Path | None = None) -> None:
        """Replaces the index whole and atomically; the caller holds the index guard."""
        path = cls.index_path(home)
        staging = path.with_name(f".{INDEX_FILE}.{os.getpid()}.{threading.get_ident()}.tmp")
        flags = os.O_WRONLY | os.O_CREAT | os.O_TRUNC
        with os.fdopen(cls.private_open(staging, flags), "w") as out:
            out.write(json.dumps({"jobs": list(entries)}, indent=1) + "\n")
            out.flush()
            os.fsync(out.fileno())
        staging.chmod(PRIVATE_MODE)
        staging.replace(path)
        cls._fsync_dir(path.parent)

    @classmethod
    def check_index(cls, entries: Sequence[Mapping[str, Any]]) -> None:
        """Checks every row the Jobs page may serve: a valid, unique id, its node and its starter.

        Raises:
            ValueError: When any row has an invalid or repeated id, an invalid node id, or a
                starter without a nonblank string `id` and `username`.
        """
        seen: set[str] = set()
        for entry in entries:
            job_id, node = entry.get("id"), entry.get("node")
            if not isinstance(job_id, str) or not JOB_ID.fullmatch(job_id):
                raise ValueError("invalid job id")
            if not isinstance(node, str) or not NODE_ID.fullmatch(node):
                raise ValueError("invalid job owner")
            if job_id in seen:
                raise ValueError("ambiguous job binding")
            if not cls.valid_admin(entry.get("admin")):
                raise ValueError("unreadable job starter")
            seen.add(job_id)

    @classmethod
    def index_reconcile(
        cls, settle: Callable[[str], Mapping[str, Any] | None]
    ) -> list[dict[str, Any]]:
        """Settles this node's jobs into the index in one checked replacement (the Jobs list).

        Under the index guard the whole index and every local binding are checked first with the
        records as read, before `settle` may write a record; the settled bindings are staged
        together and checked again. A refusal leaves the index file as it was (same bytes, same
        inode); a list with nothing to change does not rewrite it.

        Args:
            settle: Reads a local job's record again, settling a stale unit (`status`).

        Returns:
            List[Dict[str, Any]]: The checked entries, as now stored.

        Raises:
            ValueError: When any row or binding is refused.
        """
        with cls._index_guard():
            entries = cls.index_entries(strict=True)
            cls.check_index(entries)
            local = cls.records()
            for settled in (False, True):
                staged = copy.deepcopy(entries)
                for record in local:
                    current = settle(str(record["id"])) if settled else None
                    cls._stage_record(staged, current or record)
                cls.check_index(staged)
            if staged != entries:
                cls._replace_index(staged)
            return staged

    @classmethod
    def index_entries(
        cls, home: Path | None = None, *, strict: bool = False
    ) -> list[dict[str, Any]]:
        """Reads the index. Routing and updates fail closed on unreadable ownership."""
        try:
            jobs = json.loads(cls.index_path(home).read_text())["jobs"]
            if not isinstance(jobs, list) or not all(isinstance(item, dict) for item in jobs):
                raise ValueError("invalid job index")
            return jobs
        except FileNotFoundError:
            return []
        except (OSError, ValueError, TypeError, KeyError) as error:
            if strict:
                raise ValueError("unreadable job index") from error
            return []

    @classmethod
    def job_owner(cls, job_id: str, entries: Sequence[Mapping[str, Any]]) -> str | None:
        """Resolves an id against both stores before allowing a read, update or cancellation."""
        matches = [item for item in entries if item.get("id") == job_id]
        if len(matches) > 1:
            raise ValueError("ambiguous job binding")
        candidates = [item.get("node") for item in matches]
        local = cls.read(job_id)
        if local is not None:
            candidates.append(local.get("node"))
        else:
            if matches and not cls.valid_admin(matches[0].get("admin")):
                raise ValueError("unreadable job starter")
            try:
                cls.job_dir(job_id).lstat()
            except FileNotFoundError:
                pass
            else:
                raise ValueError("unreadable local job owner")
        if (
            any(not isinstance(node, str) or not NODE_ID.fullmatch(node) for node in candidates)
            or len(set(candidates)) > 1
        ):
            raise ValueError("ambiguous job owner")
        return next(iter(candidates), None)

    @staticmethod
    def valid_admin(admin: object) -> TypeGuard[Mapping[str, Any]]:
        """Whether `admin` names a non-empty `id` and `username`."""
        return (
            isinstance(admin, Mapping)
            and isinstance(admin.get("id"), str)
            and bool(admin["id"].strip())
            and isinstance(admin.get("username"), str)
            and bool(admin["username"].strip())
        )

    @classmethod
    def _retained_starter(cls, retained: object, incoming: object) -> Mapping[str, Any]:
        """Checks a partial update against the identity recorded at start."""
        if not cls.valid_admin(retained):
            raise ValueError("unreadable job starter")
        if incoming is None:
            return retained
        if not isinstance(incoming, Mapping):
            raise ValueError("invalid job starter")
        if incoming.get("id", retained["id"]) != retained["id"]:
            raise ValueError("job bound to another caller")
        if (
            incoming.get("id") is None
            and incoming.get("username", retained["username"]) != retained["username"]
        ):
            raise ValueError("job bound to another caller")
        return retained

    @classmethod
    def index_record(
        cls,
        record: Mapping[str, Any],
        *,
        refresh: bool = False,
        keep: bool = False,
        home: Path | None = None,
    ) -> dict[str, Any]:
        """Adds or refreshes one job in the primary's index, then prunes that node's history.

        Args:
            refresh: Only update an existing binding, so a late reply cannot restore pruned history.
            keep: Leave an existing entry for the same node and job as it is (a start binding that
                a retry recovers never turns a later state back to `queued`).
            record: A record (or `admin-job status` answer) from any node.
            home: Optional home root override for callers bound to an explicit home folder.

        Returns:
            Dict[str, Any]: The index entry.

        Raises:
            ValueError: When the binding is ambiguous, expired or has an invalid starter.
        """
        with cls.index_locked(home) as entries:
            return cls._stage_record(entries, record, refresh=refresh, keep=keep)

    @classmethod
    def _stage_record(
        cls,
        entries: list[dict[str, Any]],
        record: Mapping[str, Any],
        *,
        refresh: bool = False,
        keep: bool = False,
    ) -> dict[str, Any]:
        """Applies one `index_record` to `entries` in place; raises before changing anything."""
        job_id = cls.job_dir(record.get("id")).name
        if not isinstance(record.get("node"), str) or not NODE_ID.fullmatch(record["node"]):
            raise ValueError("not a node id")
        entry = {field: record.get(field) for field in INDEX_FIELDS}
        owner = cls.job_owner(job_id, entries)
        if owner is not None and owner != entry["node"]:
            raise ValueError("ambiguous job owner")
        matches = [old for old in entries if old.get("id") == job_id]
        if refresh and not matches:
            raise ValueError("job expired")
        if (keep or not matches) and not cls.valid_admin(entry["admin"]):
            raise ValueError("invalid job starter")
        if matches:
            bound = matches[0]
            entry["admin"] = cls._retained_starter(bound.get("admin"), entry["admin"])
            if refresh:
                entry["action"] = record.get("action", bound.get("action"))
            if bound.get("action") != entry["action"]:
                raise ValueError("job bound to another action")
            if not isinstance(entry["action"], str) or not entry["action"].strip():
                raise ValueError("unreadable job action")
            if keep:
                return dict(bound)
        entries[:] = [
            old
            for old in entries
            if (old.get("node"), old.get("id")) != (entry["node"], entry["id"])
        ]
        entries.append(entry)
        entries.sort(key=lambda item: str(item.get("started", "")), reverse=True)
        mine = [item for item in entries if item.get("node") == entry["node"]]
        dropped = {id(item) for item in cls.expired(mine, cls.now())}
        entries[:] = [item for item in entries if id(item) not in dropped]
        return entry

    @classmethod
    def index_unknown(
        cls, node: str, job_id: str, *, home: Path | None = None
    ) -> dict[str, Any] | None:
        """Marks one open job "state unknown" after its node's connection was lost (§5.4).

        The job is read again under the index lock: a job settled since the caller's snapshot
        keeps its terminal state and is returned as it now stands.

        Args:
            node: The node's id.
            job_id: The job's id, bound to `node` in the index.
            home: Optional home root override for callers bound to an explicit home folder.

        Returns:
            Optional[Dict[str, Any]]: The job's entry as it now stands (an open one carries
                `unknown`; the next `index_record` of it clears the mark), or None when the
                index no longer holds the job.

        Raises:
            ValueError: When the node or job id is invalid, the job is bound to another node, or
                any of the node's rows has a repeated id or an unreadable starter.
        """
        if not NODE_ID.fullmatch(node) or not JOB_ID.fullmatch(job_id):
            raise ValueError("invalid job binding")
        with cls.index_locked(home) as entries:
            counts = Counter(item["id"] for item in entries if isinstance(item.get("id"), str))
            if counts[job_id] > 1:
                raise ValueError("ambiguous job binding")
            for entry in entries:
                if entry.get("node") != node:
                    continue
                listed = cls.job_dir(entry.get("id")).name
                if counts[listed] != 1:
                    raise ValueError("ambiguous job binding")
                if not cls.valid_admin(entry.get("admin")):
                    raise ValueError("unreadable job starter")
            found = next((item for item in entries if item.get("id") == job_id), None)
            if found is None:
                return None
            if found.get("node") != node:
                raise ValueError("job bound to another node")
            if found.get("state") in OPEN_STATES:
                found["unknown"] = True
            return dict(found)

    @classmethod
    def index_list(
        cls,
        node: str | None = None,
        action: str | None = None,
        admin: str | None = None,
        state: str | None = None,
        *,
        strict: bool = False,
    ) -> list[dict[str, Any]]:
        """What the Jobs page lists: running jobs first, then the history, each newest first.

        Args:
            node: Only this node's jobs.
            action: Only this action.
            admin: Only jobs started by this user id or username.
            state: Only this state.
            strict: Refuse unreadable index data.

        Returns:
            List[Dict[str, Any]]: The matching entries.
        """

        def wanted(entry: Mapping[str, Any]) -> bool:
            who = entry.get("admin")
            who = who if isinstance(who, dict) else {}
            return (
                (node is None or entry.get("node") == node)
                and (action is None or entry.get("action") == action)
                and (admin is None or admin in (who.get("id"), who.get("username")))
                and (state is None or entry.get("state") == state)
            )

        return cls.board_order(entry for entry in cls.index_entries(strict=strict) if wanted(entry))

    @staticmethod
    def board_order(entries: Iterable[dict[str, Any]]) -> list[dict[str, Any]]:
        """Orders entries as the Jobs page lists them: running first, then history, newest first."""
        matching = sorted(entries, key=lambda entry: str(entry.get("started", "")), reverse=True)
        return [entry for entry in matching if entry.get("state") in OPEN_STATES] + [
            entry for entry in matching if entry.get("state") not in OPEN_STATES
        ]
