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

import json
import os
import re
import secrets
import subprocess
from collections.abc import Callable, Iterator, Mapping, Sequence
from contextlib import contextmanager
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Any, Final

from dreamference.config.file_lock import FileLock

JOB_ID: Final[re.Pattern] = re.compile(r"[0-9a-f]{16}")
NODE_ID: Final[re.Pattern] = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}")
UNIT_PREFIX: Final[str] = "ragon-admin-job@"
UNIT_TEMPLATE: Final[str] = "ragon-admin-job@.service"
SECRET_PLACEHOLDER: Final[str] = "<secret>"
# The result envelope's field that is shown once and never stored (§4.3).
ONCE_FIELD: Final[str] = "once"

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

LOG_CAP_BYTES: Final[int] = 5 * 1024 * 1024
KEEP_JOBS: Final[int] = 200
KEEP_AGE: Final[timedelta] = timedelta(days=90)
# A queued job whose unit has not come up within this time never will (a failed start).
QUEUED_GRACE: Final[timedelta] = timedelta(minutes=5)
STAGE_MAX: Final[int] = 200
ERROR_MAX: Final[int] = 500

RECORD_FILE: Final[str] = "record.json"
LOG_FILE: Final[str] = "log.txt"
SECRETS_FILE: Final[str] = ".secrets.json"
LOCK_FILE: Final[str] = ".lock"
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


class AdminJobs:
    """The record, the unit, progress, cancel, pruning and the primary's index of Admin mode jobs."""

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
    def index_path(cls) -> Path:
        """Returns: Path: The primary's index of every job on every node."""
        return cls.state_dir() / INDEX_FILE

    @classmethod
    def unit_dir(cls) -> Path:
        """Returns: Path: The user's systemd unit folder."""
        return Path.home() / ".config" / "systemd" / "user"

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
        runtime = f"/run/user/{os.getuid()}"
        if not environment.get("XDG_RUNTIME_DIR") and Path(runtime).is_dir():
            environment["XDG_RUNTIME_DIR"] = runtime
        return environment

    @classmethod
    def systemctl(cls, arguments: Sequence[str]) -> subprocess.CompletedProcess:
        """Runs `systemctl --user` with the arguments.

        Args:
            arguments: What follows `systemctl --user`.

        Returns:
            CompletedProcess: Its outcome, text mode.
        """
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
            if not Path(path).is_absolute() or any(char in path for char in "\n\r%\\ \t"):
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
        directory = cls.job_dir(job_id)
        directory.mkdir(parents=True, exist_ok=True)
        with (directory / LOCK_FILE).open("a") as handle:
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
        try:
            record = json.loads((cls.job_dir(job_id) / RECORD_FILE).read_text())
        except (OSError, ValueError):
            return None
        return record if isinstance(record, dict) else None

    @classmethod
    def write(cls, record: Mapping[str, Any]) -> None:
        """Replaces the job's record whole, atomically.

        Args:
            record: The job's record.
        """
        directory = cls.job_dir(record["id"])
        directory.mkdir(parents=True, exist_ok=True)
        staging = directory / f".{RECORD_FILE}.{os.getpid()}.tmp"
        staging.write_text(json.dumps(record, indent=2) + "\n")
        staging.replace(directory / RECORD_FILE)

    @classmethod
    def update(cls, job_id: str, change: Callable[[dict[str, Any]], bool]) -> dict[str, Any] | None:
        """Reads, changes and writes a record under its lock.

        Args:
            job_id: The job's id.
            change: Changes the record in place; returns False to leave the file as it was.

        Returns:
            Optional[Dict[str, Any]]: The record as it now stands, or None when there is none.
        """
        if not cls.job_dir(job_id).is_dir():
            return None
        with cls.locked(job_id):
            record = cls.read(job_id)
            if record is None:
                return None
            if change(record):
                cls.write(record)
            return record

    @classmethod
    def records(cls) -> list[dict[str, Any]]:
        """Returns: List[Dict[str, Any]]: Every readable record on this node, newest first."""
        directory = cls.jobs_dir()
        found = []
        for child in directory.iterdir() if directory.is_dir() else []:
            if JOB_ID.fullmatch(child.name):
                record = cls.read(child.name)
                if record:
                    found.append(record)
        return sorted(found, key=lambda record: str(record.get("started", "")), reverse=True)

    @staticmethod
    def redact(
        inputs: Mapping[str, Any], secret_fields: Sequence[str]
    ) -> tuple[dict[str, Any], dict[str, Any]]:
        """Splits the inputs into what the record shows and the secrets it must not.

        Args:
            inputs: The action's checked inputs.
            secret_fields: The names of its `secret` fields (from the catalogue).

        Returns:
            Tuple[Dict[str, Any], Dict[str, Any]]: The inputs with each secret as `"<secret>"`,
            and the secrets alone.
        """
        shown = dict(inputs)
        hidden = {}
        for name in secret_fields:
            if name in shown:
                hidden[name] = shown[name]
                shown[name] = SECRET_PLACEHOLDER
        return shown, hidden

    @classmethod
    def new_id(cls) -> str:
        """Returns: str: A random job id, 16 hex characters, not used on this node."""
        while True:
            job_id = secrets.token_hex(8)
            if not cls.job_dir(job_id).exists():
                return job_id

    @classmethod
    def create(
        cls,
        node: str,
        action: str,
        inputs: Mapping[str, Any],
        admin: Mapping[str, str],
        secret_fields: Sequence[str] = (),
        cancellable: bool = True,
    ) -> dict[str, Any]:
        """Writes a queued job's record, its empty log and, when it has any, its private secrets.

        Args:
            node: The target node's id (this node).
            action: The catalogue action, for example `models.download`.
            inputs: The action's checked inputs.
            admin: `{"id": ..., "username": ...}` of the admin who started it.
            secret_fields: The names of the action's `secret` fields.
            cancellable: False for actions that must not stop half-way (§5.3).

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
        job_id = cls.new_id()
        record: dict[str, Any] = {
            "id": job_id,
            "node": node,
            "action": action,
            "inputs": shown,
            "admin": {"id": admin["id"], "username": admin["username"]},
            "started": cls.stamp(),
            "ended": None,
            "state": STATE_QUEUED,
            "stage": "",
            "cancellable": bool(cancellable),
        }
        directory = cls.job_dir(job_id)
        directory.mkdir(parents=True)
        if hidden:
            descriptor = os.open(
                directory / SECRETS_FILE, os.O_WRONLY | os.O_CREAT | os.O_EXCL, PRIVATE_MODE
            )
            with os.fdopen(descriptor, "w") as handle:
                json.dump(hidden, handle)
        (directory / LOG_FILE).touch()
        cls.write(record)
        return record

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
    def start(cls, request: Mapping[str, Any], admin_bin: str) -> dict[str, Any]:
        """Settles stale records, writes the record, prunes the history and starts the job's unit.

        Args:
            request: `node`, `action`, `inputs`, `admin` (`{"id": ..., "username": ...}`), and
                optionally `secret_fields` (the action's `secret` field names) and `cancellable`
                (False for actions that must not stop half-way), as `create` takes them.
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
            request.get("cancellable", True),
        )
        # After the new record, so the 200 the history keeps count the new job too.
        cls.prune()
        cls.install_unit(admin_bin)
        started = cls.systemctl(["start", "--no-block", cls.unit_name(record["id"])])
        if started.returncode == 0:
            return record
        note = f"could not start the job's unit: {started.stderr.strip()[-ERROR_MAX:]}"
        cls.forget_secrets(record["id"])
        return cls.finish(record["id"], STATE_FAILED, note=note) or record

    # -- running it (inside the unit) ------------------------------------------------------------

    @classmethod
    def finish(
        cls, job_id: str, state: str, result: Mapping[str, Any] | None = None, note: str = ""
    ) -> dict[str, Any] | None:
        """Ends an open job; an ended one keeps its state (a cancel is not overwritten).

        Args:
            job_id: The job's id.
            state: One of the final states.
            result: The result envelope; its `once` field is dropped.
            note: A one-line reason.

        Returns:
            Optional[Dict[str, Any]]: The record as it now stands.
        """

        def change(record: dict[str, Any]) -> bool:
            if record.get("state") not in OPEN_STATES:
                return False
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
    def progress_hook(cls, job_id: str) -> Callable[[int | None, str], None]:
        """The hook a function that knows its progress is given.

        Args:
            job_id: The job's id.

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
                record["stage"] = " ".join(str(stage).split())[:STAGE_MAX]
                return True

            cls.update(job_id, change)
            cls.cap_log(job_id)

        return hook

    @classmethod
    def log_hook(cls, job_id: str) -> Callable[[str], None]:
        """Args: job_id: The job's id.

        Returns:
            Callable[[str], None]: Appends one line to the job's log, keeping it under its cap.
        """

        def hook(line: str) -> None:
            with (cls.job_dir(job_id) / LOG_FILE).open("a") as handle:
                handle.write(line.rstrip("\n") + "\n")
            cls.cap_log(job_id)

        return hook

    @classmethod
    def execute(cls, job_id: str, function: Callable[..., Mapping[str, Any]]) -> int:
        """Runs a queued job's function in the unit and records how it ended.

        The runner's job mode calls this with the action's function. The function gets the
        inputs (secrets restored), the progress hook and the log hook, and returns the result
        envelope; `ok: false` or an exception make the job `failed`.

        Args:
            job_id: The job's id.
            function: `function(inputs, progress=..., log=...)`.

        Returns:
            int: 0 when the job is done, 1 otherwise.
        """
        hidden = cls.forget_secrets(job_id)

        def begin(record: dict[str, Any]) -> bool:
            if record.get("state") != STATE_QUEUED:
                return False
            record["state"] = STATE_RUNNING
            return True

        record = cls.update(job_id, begin)
        if record is None or record.get("state") != STATE_RUNNING:
            return 1
        inputs = {**record.get("inputs", {}), **hidden}
        try:
            result = dict(
                function(inputs, progress=cls.progress_hook(job_id), log=cls.log_hook(job_id))
            )
        except Exception as error:  # noqa: BLE001 - any failure of the function ends the job as failed
            cls.log_hook(job_id)(f"error: {type(error).__name__}: {error}")
            cls.finish(job_id, STATE_FAILED, {"ok": False, "error": str(error)[:ERROR_MAX]})
            return 1
        state = STATE_DONE if result.get("ok", True) else STATE_FAILED
        ended = cls.finish(job_id, state, result)
        cls.cap_log(job_id)
        return 0 if ended and ended.get("state") == STATE_DONE else 1

    @classmethod
    def cap_log(cls, job_id: str, cap: int | None = None) -> bool:
        """Keeps the end of the log when it passes its cap, cut at a line start.

        Rewritten in place, so the unit's appending descriptor keeps writing to the same file.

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
            with path.open("r+b") as handle:
                handle.seek(-cap, os.SEEK_END)
                tail = handle.read()
                newline = tail.find(b"\n")
                if 0 <= newline < len(tail) - 1:
                    tail = tail[newline + 1 :]
                handle.seek(0)
                handle.write(tail)
                handle.truncate()
        except OSError:
            return False
        return True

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
            bool: True for a running job whose unit is gone, or a queued one whose unit never came up.
        """
        state = record.get("state")
        if state not in OPEN_STATES:
            return False
        if state == STATE_QUEUED:
            started = cls.parse_time(record.get("started"))
            if started is not None and cls.now() - started < QUEUED_GRACE:
                return False
        return not cls.unit_active(record["id"])

    @classmethod
    def interrupt(cls, job_id: str) -> dict[str, Any] | None:
        """Marks an open job whose unit is gone `interrupted`, read again under the lock.

        Args:
            job_id: The job's id.

        Returns:
            Optional[Dict[str, Any]]: The record as it now stands.
        """

        def change(record: dict[str, Any]) -> bool:
            if not cls.is_stale(record):
                return False
            record.update(
                state=STATE_INTERRUPTED,
                ended=cls.stamp(),
                note="the job's unit ended without a result: the node restarted, or the job passed "
                "its time limit or its memory cap",
            )
            return True

        record = cls.update(job_id, change)
        if record and record.get("state") == STATE_INTERRUPTED:
            cls.forget_secrets(job_id)
        return record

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

    @classmethod
    def cancel(cls, job_id: str, by: Mapping[str, str]) -> dict[str, Any]:
        """Marks an open job cancelled, then stops its unit.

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
            if not record.get("cancellable", True):
                refused.append(f"{record.get('action')} must not stop half-way and has no cancel")
                return False
            if record.get("state") not in OPEN_STATES:
                refused.append(f"the job already ended ({record.get('state')})")
                return False
            record.update(
                state=STATE_CANCELLED,
                ended=cls.stamp(),
                cancelled_by={"id": str(by.get("id", "")), "username": str(by.get("username", ""))},
            )
            return True

        record = cls.update(job_id, change)
        if record is None:
            raise ValueError("no such job on this node")
        if refused:
            raise ValueError(refused[0])
        cls.systemctl(["stop", "--no-block", cls.unit_name(job_id)])
        cls.forget_secrets(job_id)
        return record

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
        """Removes the ended jobs the history no longer keeps, with their logs.

        Returns:
            List[str]: The ids removed.
        """
        removed = []
        for record in cls.expired(cls.records(), cls.now()):
            directory = cls.job_dir(record["id"])
            for child in directory.iterdir():
                child.unlink(missing_ok=True)
            directory.rmdir()
            removed.append(record["id"])
        return removed

    # -- the primary's index ---------------------------------------------------------------------

    @classmethod
    @contextmanager
    def index_locked(cls) -> Iterator[list[dict[str, Any]]]:
        """Holds the index's lock and yields its entries; the list is written back when the block ends.

        Yields:
            List[Dict[str, Any]]: The entries, to be changed in place.
        """
        path = cls.index_path()
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.with_name(f".{INDEX_FILE}.lock").open("a") as handle:
            FileLock.lock(handle)
            try:
                entries = cls.index_entries()
                yield entries
                staging = path.with_name(f".{INDEX_FILE}.{os.getpid()}.tmp")
                staging.write_text(json.dumps({"jobs": entries}, indent=1) + "\n")
                staging.replace(path)
            finally:
                FileLock.unlock(handle)

    @classmethod
    def index_entries(cls) -> list[dict[str, Any]]:
        """Returns: List[Dict[str, Any]]: The index as stored; an unreadable index reads as empty."""
        try:
            jobs = json.loads(cls.index_path().read_text()).get("jobs", [])
        except (OSError, ValueError, AttributeError):
            return []
        return (
            [entry for entry in jobs if isinstance(entry, dict)] if isinstance(jobs, list) else []
        )

    @classmethod
    def index_record(cls, record: Mapping[str, Any]) -> dict[str, Any]:
        """Adds or refreshes one job in the primary's index, then prunes that node's history.

        Args:
            record: A record (or `admin-job status` answer) from any node.

        Returns:
            Dict[str, Any]: The index entry.

        Raises:
            ValueError: When the id or the node is not well formed.
        """
        cls.job_dir(record.get("id"))
        if not isinstance(record.get("node"), str) or not NODE_ID.fullmatch(record["node"]):
            raise ValueError("not a node id")
        entry = {field: record.get(field) for field in INDEX_FIELDS}
        with cls.index_locked() as entries:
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
    def index_unknown(cls, node: str) -> int:
        """Marks a node's open jobs "state unknown" after its connection was lost (§5.4).

        Args:
            node: The node's id.

        Returns:
            int: How many entries were marked; the next `index_record` of each clears the mark.
        """
        marked = 0
        with cls.index_locked() as entries:
            for entry in entries:
                if entry.get("node") == node and entry.get("state") in OPEN_STATES:
                    entry["unknown"] = True
                    marked += 1
        return marked

    @classmethod
    def index_list(
        cls,
        node: str | None = None,
        action: str | None = None,
        admin: str | None = None,
        state: str | None = None,
    ) -> list[dict[str, Any]]:
        """What the Jobs page lists: running jobs first, then the history, each newest first.

        Args:
            node: Only this node's jobs.
            action: Only this action.
            admin: Only jobs started by this user id or username.
            state: Only this state.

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

        matching = [entry for entry in cls.index_entries() if wanted(entry)]
        matching.sort(key=lambda entry: str(entry.get("started", "")), reverse=True)
        return [entry for entry in matching if entry.get("state") in OPEN_STATES] + [
            entry for entry in matching if entry.get("state") not in OPEN_STATES
        ]
