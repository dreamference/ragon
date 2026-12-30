"""The admin audit: one JSON line for every Admin mode request (ADMIN_UI spec §10.4, RQ-14.1, RQ-14.3).

Lines go to `~/.local/state/dreamference/admin-audit.jsonl` and to the system log with the tag
`ragon-admin-audit`. The file is rotated at 10 MB; lines and rotated files older than 90 days are
pruned. The Audit area searches the lines and exports a period to a file; `ragon-admin node user
log --admin` prints them. The audit never holds a password, a token, a key, a `once` value or a
log line: every secret input is written as `<secret>`.

The line format is the contract with the other writers (the web crate's admin routes):

    {"time": "2026-11-29T10:00:00Z", "user": "ana", "userId": "u1", "client": "web",
     "from": "lan", "via": "page", "key": null, "node": "n1", "action": "server.start",
     "inputs": {...}, "risk": "change", "stepUp": false, "result": "ok", "job": null}
"""

import contextlib
import csv
import json
import os
import re
import subprocess
import threading
import time
from collections.abc import Callable, Iterator, Mapping
from dataclasses import dataclass, field
from datetime import UTC, date, datetime, timedelta
from pathlib import Path
from typing import Any, Final

AUDIT_TAG: Final[str] = "ragon-admin-audit"
FILE_NAME: Final[str] = "admin-audit.jsonl"
PRUNE_SUFFIX: Final[str] = ".prune"
LOCK_SUFFIX: Final[str] = ".lock"
WINDOWS_OS: Final[str] = "nt"
LOCK_RETRY_S: Final[float] = 0.005
_WINDOWS_LOCK: Final[threading.Lock] = threading.Lock()
ROTATE_BYTES: Final[int] = 10 * 1024 * 1024
KEEP_DAYS: Final[int] = 90
SECRET: Final[str] = "<secret>"
STAMP: Final[str] = "%Y-%m-%dT%H:%M:%SZ"
ROTATED_STAMP: Final[str] = "%Y%m%dT%H%M%S"
PRUNE_EVERY: Final[timedelta] = timedelta(hours=1)
MAX_TEXT: Final[int] = 512

CLIENTS: Final[frozenset[str]] = frozenset({"desktop", "web", "phone", "api", "cli"})
ORIGINS: Final[frozenset[str]] = frozenset({"node", "lan", "overlay"})
VIAS: Final[frozenset[str]] = frozenset({"page", "apiKey", "phone"})
RISKS: Final[frozenset[str]] = frozenset({"read", "change", "risky", "danger"})
RESULTS: Final[frozenset[str]] = frozenset({"ok", "failed", "cancelled", "refused"})
RESULT_REFUSED: Final[str] = "refused"
RESULT_ANY: Final[str] = "any"
RESULT_FILTERS: Final[frozenset[str]] = RESULTS | {RESULT_ANY}
VIA_KEY: Final[str] = "apiKey"
VIA_PHONE: Final[str] = "phone"
FORMAT_JSONL: Final[str] = "jsonl"
DATE_LENGTH: Final[int] = len("2026-01-01")
# The catalogue's `secret` fields (§10.5); callers add the fields their action marks secret.
SECRET_FIELDS: Final[frozenset[str]] = frozenset({"password", "hfToken", "apiKey", "botToken"})
SECRET_NAME: Final[re.Pattern[str]] = re.compile(
    r"(password|passphrase|token|secret|apikey|privatekey)$", re.IGNORECASE
)
EXPORT_FORMATS: Final[frozenset[str]] = frozenset({"jsonl", "csv"})
CSV_COLUMNS: Final[tuple[str, ...]] = (
    "time",
    "user",
    "userId",
    "client",
    "from",
    "via",
    "key",
    "node",
    "action",
    "inputs",
    "risk",
    "stepUp",
    "result",
    "job",
)

# User-facing text of this module, in one place so it moves to the translation table in one step.
TEXT: Final[dict[str, str]] = {
    "empty": "No admin actions recorded in this period.",
    "bad_date": "Not a date: {value} (use YYYY-MM-DD or YYYY-MM-DDTHH:MM:SSZ)",
    "bad_period": "The period ends before it starts: {start} to {end}",
    "bad_value": "Not allowed for {field}: {value}",
    "bad_format": "Export format must be jsonl or csv, not {value}",
    "line": "{time}  {user:<12} {action:<24} node={node} {result}{extra}",
}


class AdminAudit:
    """Writer, retention, search and export of the admin audit lines of one node."""

    class Error(ValueError):
        """A refused audit input: an unknown client, risk or result, or a bad date."""

    @dataclass(frozen=True)
    class Event:
        """One admin request and its outcome, as the routes and the runner report it.

        Attributes:
            user: The admin's username.
            user_id: The admin's user id.
            client: The client kind: desktop, web, phone, api or cli.
            origin: Where the request came from: node (at the node itself), lan or overlay.
            node: The target node id.
            action: The catalogue action, for example `server.start`.
            risk: The action's risk class: read, change, risky or danger.
            result: ok, failed, cancelled or refused.
            inputs: The action's inputs; secrets are replaced by `<secret>` when written.
            secret_fields: The input fields the catalogue marks `secret`.
            reason: Why a request was refused; written as `refused: <reason>`.
            via: The path: page, apiKey (an admin API key) or phone (a phone approval).
            key: The admin API key's name when `via` is apiKey.
            step_up: Whether a step-up token was used.
            job: The job id of a long action.
        """

        user: str
        user_id: str
        client: str
        origin: str
        node: str
        action: str
        risk: str
        result: str
        inputs: Mapping[str, Any] | None = None
        secret_fields: frozenset[str] = field(default_factory=frozenset)
        reason: str | None = None
        via: str = "page"
        key: str | None = None
        step_up: bool = False
        job: str | None = None

    def __init__(
        self,
        path: Path | None = None,
        clock: Callable[[], datetime] | None = None,
        journal: Callable[[str], None] | None = None,
        rotate_bytes: int = ROTATE_BYTES,
        keep_days: int = KEEP_DAYS,
    ) -> None:
        """Opens the audit at `path`.

        Args:
            path: The jsonl file; `default_path()` when None.
            clock: Returns the current time (UTC); `datetime.now(UTC)` when None.
            journal: Receives each line for the system log; `logger -t ragon-admin-audit` when None.
            rotate_bytes: The size at which the file is rotated.
            keep_days: How long lines are kept.
        """
        self.path = path or self.default_path()
        self.clock = clock or (lambda: datetime.now(UTC))
        self.journal = journal or self._journal
        self.rotate_bytes = rotate_bytes
        self.keep_days = keep_days
        self._pruned_at: datetime | None = None

    @classmethod
    def default_path(cls) -> Path:
        """Returns the audit file under the node's state directory.

        Returns:
            Path: `~/.local/state/dreamference/admin-audit.jsonl`.
        """
        return Path.home() / ".local" / "state" / "dreamference" / FILE_NAME

    @staticmethod
    def _journal(line: str) -> None:
        """Writes one line to the system log through `logger`; a missing tool is not an error."""
        with contextlib.suppress(OSError, subprocess.SubprocessError):
            subprocess.run(["logger", "-t", AUDIT_TAG, line], check=False, timeout=5)

    # ---- writing -------------------------------------------------------------------------

    @classmethod
    def redact(cls, inputs: Mapping[str, Any], secret_fields: frozenset[str] = frozenset()) -> dict:
        """Returns the inputs with every secret value replaced by `<secret>`.

        A field is secret when the catalogue marks it (`secret_fields`), when it is one of the
        spec's secret inputs, or when its name ends in password, token, secret or the like.
        Nested mappings are redacted the same way.

        Args:
            inputs: The action's inputs.
            secret_fields: The field names the catalogue marks `secret` for this action.

        Returns:
            dict: A copy safe to write.
        """
        out: dict[str, Any] = {}
        for name, value in inputs.items():
            if name in secret_fields or name in SECRET_FIELDS or SECRET_NAME.search(name):
                out[name] = SECRET
            elif isinstance(value, Mapping):
                out[name] = cls.redact(value, secret_fields)
            elif isinstance(value, str) and len(value) > MAX_TEXT:
                out[name] = value[:MAX_TEXT] + "…"
            else:
                out[name] = value
        return out

    @staticmethod
    def _check(field: str, value: str, allowed: frozenset[str]) -> None:
        if value not in allowed:
            raise AdminAuditError(TEXT["bad_value"].format(field=field, value=value))

    def record(self, event: "AdminAudit.Event") -> dict[str, Any]:
        """Writes one audit line and returns it.

        Args:
            event: The admin request and its outcome.

        Returns:
            dict: The line as written.

        Raises:
            AdminAuditError: When client, origin, via, risk or result is not one of the allowed values.
        """
        self._check("client", event.client, CLIENTS)
        self._check("from", event.origin, ORIGINS)
        self._check("via", event.via, VIAS)
        self._check("risk", event.risk, RISKS)
        self._check("result", event.result, RESULTS)
        refused = event.result == RESULT_REFUSED and event.reason
        now = self.clock().astimezone(UTC)
        line = {
            "time": now.strftime(STAMP),
            "user": event.user,
            "userId": event.user_id,
            "client": event.client,
            "from": event.origin,
            "via": event.via,
            "key": event.key if event.via == VIA_KEY else None,
            "node": event.node,
            "action": event.action,
            "inputs": self.redact(event.inputs or {}, event.secret_fields),
            "risk": event.risk,
            "stepUp": bool(event.step_up),
            "result": f"{RESULT_REFUSED}: {event.reason}" if refused else event.result,
            "job": event.job,
        }
        text = json.dumps(line, ensure_ascii=False, separators=(",", ":"))
        self._append(text + "\n", now)
        self.journal(text)
        if self._pruned_at is None or now - self._pruned_at >= PRUNE_EVERY:
            self.prune()
        return line

    @staticmethod
    def _acquire_windows_lock(fd: int) -> None:
        import msvcrt

        while True:
            os.lseek(fd, 0, os.SEEK_SET)
            try:
                msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)  # type: ignore[attr-defined]
            except OSError:
                time.sleep(LOCK_RETRY_S)
            else:
                return

    @staticmethod
    def _release_windows_lock(fd: int) -> None:
        import msvcrt

        os.lseek(fd, 0, os.SEEK_SET)
        with contextlib.suppress(OSError):
            msvcrt.locking(fd, msvcrt.LK_UNLCK, 1)  # type: ignore[attr-defined]

    @contextlib.contextmanager
    def _open_for_append(self, *, open_file: bool) -> Iterator[object]:
        if not open_file:
            yield None
            return
        fd = os.open(self.path, os.O_RDWR | os.O_CREAT | os.O_APPEND, 0o600)
        with os.fdopen(fd, "a+", encoding="utf-8") as handle:
            yield handle

    @contextlib.contextmanager
    def _hold_windows_lock(self, lock_fd: int) -> Iterator[None]:
        with _WINDOWS_LOCK:
            self._acquire_windows_lock(lock_fd)
            try:
                yield
            finally:
                self._release_windows_lock(lock_fd)

    @contextlib.contextmanager
    def _windows_locked(self, *, open_file: bool) -> Iterator[object]:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        lock_fd = os.open(
            self.path.with_name(f"{self.path.name}{LOCK_SUFFIX}"), os.O_RDWR | os.O_CREAT, 0o600
        )
        try:
            with (
                self._hold_windows_lock(lock_fd),
                self._open_for_append(open_file=open_file) as out,
            ):
                yield out
        finally:
            os.close(lock_fd)

    def _locked(self, *, open_file: bool = True) -> "contextlib.AbstractContextManager[Any]":
        """Opens the current file for appending under an exclusive lock, on the live inode.

        A rotation or a prune replaces the file; a writer that waited on the old inode's lock
        opens the new file again, so no line goes to a file that is no longer the current one.
        """
        if os.name == WINDOWS_OS:
            return self._windows_locked(open_file=open_file)

        @contextlib.contextmanager
        def opened() -> Iterator[Any]:
            self.path.parent.mkdir(parents=True, exist_ok=True)
            while True:
                fd = os.open(self.path, os.O_RDWR | os.O_CREAT | os.O_APPEND, 0o600)
                handle = os.fdopen(fd, "a+", encoding="utf-8")
                import fcntl  # POSIX only; imported here so the module also loads on Windows

                fcntl.flock(handle, fcntl.LOCK_EX)
                try:
                    live = self.path.stat().st_ino == os.fstat(fd).st_ino
                except FileNotFoundError:
                    live = False
                if live:
                    break
                handle.close()
            try:
                yield handle
            finally:
                handle.close()

        return opened()

    def _append(self, text: str, now: datetime) -> None:
        if os.name == WINDOWS_OS:
            with self._locked(open_file=False):
                size = self.path.stat().st_size if self.path.exists() else 0
                if size and size + len(text.encode()) > self.rotate_bytes:
                    self._rotate(now)
            with self._locked() as handle:
                handle.write(text)
                handle.flush()
            return
        with self._locked() as handle:
            size = os.fstat(handle.fileno()).st_size
            if size and size + len(text.encode()) > self.rotate_bytes:
                self._rotate(now)
        with self._locked() as handle:
            handle.write(text)
            handle.flush()

    def _rotate(self, now: datetime) -> Path:
        stamp = now.strftime(ROTATED_STAMP)
        target = self.path.with_name(f"{FILE_NAME}.{stamp}")
        serial = 1
        while target.exists():
            target = self.path.with_name(f"{FILE_NAME}.{stamp}-{serial}")
            serial += 1
        self.path.rename(target)
        return target

    # ---- retention -----------------------------------------------------------------------

    def files(self) -> list[Path]:
        """Returns the rotated files, oldest first, then the current file if it exists.

        Returns:
            list[Path]: The files that hold audit lines.
        """
        folder = self.path.parent
        rotated = sorted(
            path
            for path in (folder.glob(f"{FILE_NAME}.*") if folder.is_dir() else [])
            if not path.name.endswith((PRUNE_SUFFIX, LOCK_SUFFIX))
        )
        return rotated + ([self.path] if self.path.exists() else [])

    @staticmethod
    def _time(line: Mapping[str, Any]) -> datetime | None:
        try:
            return datetime.strptime(str(line.get("time")), STAMP).replace(tzinfo=UTC)
        except ValueError:
            return None

    @staticmethod
    def _parse(raw: str) -> dict[str, Any] | None:
        try:
            line = json.loads(raw)
        except json.JSONDecodeError:
            return None
        return line if isinstance(line, dict) else None

    @classmethod
    def _read(cls, path: Path) -> Iterator[dict[str, Any]]:
        with contextlib.suppress(FileNotFoundError), path.open("rb") as handle:
            for raw in handle:
                try:
                    text = raw.decode("utf-8")
                except UnicodeDecodeError:
                    continue
                line = cls._parse(text)
                if line is not None:
                    yield line

    def prune(self) -> int:
        """Drops lines older than the keep period: whole rotated files, and old lines of the rest.

        Returns:
            int: The number of lines dropped.
        """
        now = self.clock().astimezone(UTC)
        self._pruned_at = now
        cutoff = now - timedelta(days=self.keep_days)
        dropped = 0
        for path in self.files():
            if path == self.path:
                with self._locked(open_file=os.name != WINDOWS_OS):
                    dropped += self._prune_file(path, cutoff, now, remove=False)
            else:
                dropped += self._prune_file(path, cutoff, now, remove=True)
        return dropped

    def _prune_file(self, path: Path, cutoff: datetime, now: datetime, remove: bool) -> int:
        lines = list(self._read(path))
        keep = [line for line in lines if (self._time(line) or now) >= cutoff]
        if len(keep) == len(lines):
            return 0
        if not keep and remove:
            path.unlink(missing_ok=True)
        else:
            temp = path.with_name(path.name + ".prune")
            fd = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            with os.fdopen(fd, "w", encoding="utf-8") as handle:
                for line in keep:
                    handle.write(json.dumps(line, ensure_ascii=False, separators=(",", ":")) + "\n")
            Path(temp).replace(path)
        return len(lines) - len(keep)

    # ---- search and export ---------------------------------------------------------------

    @staticmethod
    def parse_when(value: str | date | datetime, end: bool = False) -> datetime:
        """Reads a period bound: a date (the whole day) or a UTC time.

        Args:
            value: `YYYY-MM-DD`, `YYYY-MM-DDTHH:MM:SSZ`, a date or a datetime.
            end: Whether this is the end of a period: a bare date then means the end of that day.

        Returns:
            datetime: The bound in UTC.

        Raises:
            AdminAuditError: When the value is not a date.
        """
        if isinstance(value, datetime):
            return value.astimezone(UTC) if value.tzinfo else value.replace(tzinfo=UTC)
        if isinstance(value, date):
            day = datetime(value.year, value.month, value.day, tzinfo=UTC)
            return day + timedelta(days=1) - timedelta(seconds=1) if end else day
        text = str(value).strip()
        try:
            if len(text) == DATE_LENGTH:
                return AdminAudit.parse_when(date.fromisoformat(text), end)
            moment = datetime.fromisoformat(text.replace("Z", "+00:00"))
        except ValueError as error:
            raise AdminAuditError(TEXT["bad_date"].format(value=text)) from error
        return AdminAudit.parse_when(moment, end)

    def search(
        self,
        who: str | None = None,
        action: str | None = None,
        node: str | None = None,
        start: str | date | datetime | None = None,
        end: str | date | datetime | None = None,
        result: str = "any",
    ) -> list[dict[str, Any]]:
        """Returns the lines that match, oldest first (the Audit area's search, `audit.search`).

        Args:
            who: The admin's username or user id, exact.
            action: Text the action name contains, case-insensitive.
            node: The target node id, exact.
            start: The first moment of the period; the keep period's start when None.
            end: The last moment of the period; now when None.
            result: ok, failed, refused, cancelled or any.

        Returns:
            list[dict]: The matching lines.

        Raises:
            AdminAuditError: For an unknown result filter or a bad period.
        """
        self._check("result", result, RESULT_FILTERS)
        now = self.clock().astimezone(UTC)
        low = self.parse_when(start) if start else now - timedelta(days=self.keep_days)
        high = self.parse_when(end, end=True) if end else now
        if high < low:
            raise AdminAuditError(TEXT["bad_period"].format(start=start, end=end))
        needle = action.lower() if action else None
        found: list[dict[str, Any]] = []
        for path in self.files():
            for line in self._read(path):
                when = self._time(line)
                if when is None or not low <= when <= high:
                    continue
                if who and who not in (line.get("user"), line.get("userId"), line.get("key")):
                    continue
                if needle and needle not in str(line.get("action", "")).lower():
                    continue
                if node and line.get("node") != node:
                    continue
                if result != RESULT_ANY and str(line.get("result", "")).split(":")[0] != result:
                    continue
                found.append(line)
        found.sort(key=lambda line: str(line.get("time")))
        return found

    def export(
        self,
        start: str | date | datetime,
        end: str | date | datetime,
        target: Path,
        fmt: str = "jsonl",
    ) -> int:
        """Writes the lines of a period to one file (`audit.export`).

        Args:
            start: The first moment of the period.
            end: The last moment of the period; a bare date includes that whole day.
            target: The file to write.
            fmt: jsonl (one line per action, as stored) or csv (inputs as JSON in one column).

        Returns:
            int: The number of lines written.

        Raises:
            AdminAuditError: For an unknown format or a bad period.
        """
        if fmt not in EXPORT_FORMATS:
            raise AdminAuditError(TEXT["bad_format"].format(value=fmt))
        lines = self.search(start=start, end=end)
        target.parent.mkdir(parents=True, exist_ok=True)
        fd = os.open(target, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8", newline="") as handle:
            if fmt == FORMAT_JSONL:
                for line in lines:
                    handle.write(json.dumps(line, ensure_ascii=False, separators=(",", ":")) + "\n")
            else:
                writer = csv.DictWriter(handle, fieldnames=CSV_COLUMNS, extrasaction="ignore")
                writer.writeheader()
                for line in lines:
                    row = dict(line)
                    row["inputs"] = json.dumps(line.get("inputs", {}), ensure_ascii=False)
                    writer.writerow(row)
        return len(lines)

    # ---- the terminal view ---------------------------------------------------------------

    @staticmethod
    def format_line(line: Mapping[str, Any]) -> str:
        """Returns one audit line as text for the terminal.

        Args:
            line: An audit line.

        Returns:
            str: The time, admin, action, node and result, plus via, step-up and job.
        """
        extra = ""
        if line.get("via") == VIA_KEY:
            extra += f" key={line.get('key')}"
        elif line.get("via") == VIA_PHONE:
            extra += " via=phone"
        if line.get("stepUp"):
            extra += " step-up"
        if line.get("job"):
            extra += f" job={line.get('job')}"
        return TEXT["line"].format(
            time=line.get("time", "?"),
            user=str(line.get("user", "?")),
            action=str(line.get("action", "?")),
            node=line.get("node", "?"),
            result=line.get("result", "?"),
            extra=extra,
        )

    def report(self, days: int = KEEP_DAYS) -> list[str]:
        """Returns the last `days` days as text lines, for `ragon-admin node user log --admin`.

        Args:
            days: How many days back, 1 to the keep period.

        Returns:
            list[str]: One text line per audit line, or a single line saying there are none.
        """
        days = max(1, min(int(days), self.keep_days))
        lines = self.search(start=self.clock().astimezone(UTC) - timedelta(days=days))
        return [self.format_line(line) for line in lines] or [TEXT["empty"]]


AdminAuditError = AdminAudit.Error
AuditEvent = AdminAudit.Event
