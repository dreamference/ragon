"""The routing log: one line per finished request (specs/DREAMFERENCE_FRONTDOOR.md, R52).

The file is `runtime/routing.jsonl` in the gate's state on the primary, one JSON object a line,
readable by its owner (the admin who started the server) only. At `LIMIT_BYTES` it becomes
`routing.jsonl.1`, which replaces the one before.

A line holds routing facts and nothing a client or a node wrote: no prompt, answer, header, key,
model or tool name, error text or address. A request without an account has no user: what the
FrontDoor knows it by is made from its address.

`runtime/direct.jsonl` beside it holds what the gate counts itself: an account's tokens of a
request that the FrontDoor did not place, as of a primary without nodes.

A thread of its own writes, so a slow or full disk or a missing folder loses lines and never
delays or stops a request.
"""

import contextlib
import json
import os
import queue
import threading
import time
from collections import Counter
from collections.abc import Iterator, Mapping
from pathlib import Path
from typing import Any, Final

from dreamference.node.group_endpoint.door_request import ANONYMOUS, DoorRequest
from dreamference.node.group_endpoint.forward_result import CLIENT_GONE, ForwardResult

# The folder of the gate's state that its container may write (`model_gate.RUNTIME_DIR`).
RUNTIME_DIR: Final[str] = "runtime"
FILE_NAME: Final[str] = "routing.jsonl"
# The gate's own lines: an account's tokens of a request that the FrontDoor did not place.
DIRECT_NAME: Final[str] = "direct.jsonl"
LIMIT_BYTES: Final[int] = 16 << 20
# Lines that wait for the disk; more are dropped.
WAITING: Final[int] = 1000
FILE_MODE: Final[int] = 0o600
CLOSE_S: Final[float] = 2.0
TIME_FORMAT: Final[str] = "%Y-%m-%dT%H:%M:%SZ"


class RoutingLog:
    """Writes the lines of a primary's finished requests."""

    def __init__(self, state_dir: Path, limit: int = LIMIT_BYTES, name: str = FILE_NAME) -> None:
        """Set up; nothing is opened or started before the first line.

        Args:
            state_dir: The gate's state.
            limit: The size at which the file is rotated.
            name: The file's name.
        """
        self.path = state_dir / RUNTIME_DIR / name
        self._limit = limit
        self._lines: queue.Queue[bytes | None] = queue.Queue(WAITING)
        self._writer: threading.Thread | None = None

    def add(
        self,
        asked: DoorRequest,
        result: ForwardResult,
        duration_s: float,
        tap: dict[str, Any] | None = None,
    ) -> None:
        """Hand one finished request to the writer; it never waits.

        Args:
            asked: The request.
            result: How it ended.
            duration_s: From its arrival to its end.
            tap: The gate's usage tap, whose `usage` is the answer's, or None. Its `meter`, for a
                request that is counted, says what it used, and gets the answer as `used`.
        """
        tap = {} if tap is None else tap
        used = tap.get("usage")
        if (meter := tap.get("meter")) is not None:
            left = result.outcome == CLIENT_GONE
            try:
                used = meter.used(result.status or None, left=left) if result.counts else None
            except Exception:  # noqa: BLE001 - no fault in the counting may stop an answer
                used = None
            tap |= {"used": used, "node": result.node_id, "who": asked.user}
        usage = used or {}
        record = {
            "time": time.strftime(TIME_FORMAT, time.gmtime()),
            "user": None if asked.user.startswith(ANONYMOUS) else asked.user,
            "session": asked.session,
            "node": result.node_id or None,
            "tokens_in": self._count(usage, "input_tokens", "prompt_tokens"),
            "tokens_out": self._count(usage, "output_tokens", "completion_tokens"),
            "duration_s": round(duration_s, 3),
            "outcome": result.outcome,
            "status": result.status,
            "error": result.code or None,
            "retries": result.retries,
        }
        self._put(record)

    def count(self, user: str, usage: Mapping[str, Any]) -> None:
        """Hand the tokens of an account's request to the writer; it never waits.

        Args:
            user: The account's subject.
            usage: The answer's `usage`.
        """
        self._put(
            {
                "time": time.strftime(TIME_FORMAT, time.gmtime()),
                "user": user,
                "tokens_in": self._count(usage, "input_tokens", "prompt_tokens"),
                "tokens_out": self._count(usage, "output_tokens", "completion_tokens"),
            }
        )

    def _put(self, record: Mapping[str, Any]) -> None:
        try:
            if self._writer is None or not self._writer.is_alive():
                self._writer = threading.Thread(target=self._write, daemon=True)
                self._writer.start()
            self._lines.put_nowait(json.dumps(record, separators=(",", ":")).encode() + b"\n")
        except (queue.Full, RuntimeError):  # RuntimeError: no thread can be started
            pass

    def close(self) -> None:
        """Write what waits, as far as the disk takes it in time, and end the writer."""
        writer, self._writer = self._writer, None
        if writer is None:
            return
        with contextlib.suppress(queue.Full):  # a stuck disk: what waits is lost with the process
            self._lines.put_nowait(None)
            writer.join(CLOSE_S)

    @staticmethod
    def tokens(state_dir: Path, start: str, end: str) -> Counter[tuple[str, str]]:
        """Tokens in and out per day and account, of the days `start` to `end` (UTC, included).

        Both logs are read, the FrontDoor's and the gate's own. Only what their files still hold is
        counted. Requests without an account, and lines that
        do not read, are left out.

        Args:
            state_dir: The gate's state.
            start: The first day, `YYYY-MM-DD`.
            end: The last day, `YYYY-MM-DD`.

        Returns:
            Counter: The sum for each (day, account's subject); a request without a count is in it
            with 0.

        Raises:
            OSError: When a file is there and cannot be read.
        """
        found: Counter[tuple[str, str]] = Counter()
        for name in (FILE_NAME, DIRECT_NAME):
            for line in RoutingLog._lines_of(state_dir / RUNTIME_DIR / name):
                row = RoutingLog._used(line)
                if row is not None and start <= row[0] <= end:
                    found[row[:2]] += row[2]
        return found

    @staticmethod
    def since(state_dir: Path) -> str | None:
        """The time of the oldest line that is left, once lines may have been dropped.

        Args:
            state_dir: The gate's state.

        Returns:
            str | None: `YYYY-MM-DDTHH:MM:SSZ`; None while the log was never rotated and is whole.

        Raises:
            OSError: When a file is there and cannot be read.
        """
        cut: list[str] = []
        for name in (FILE_NAME, DIRECT_NAME):
            path = state_dir / RUNTIME_DIR / name
            if not Path(f"{path}.1").exists():
                continue
            for line in RoutingLog._lines_of(path):
                with contextlib.suppress(ValueError, RecursionError, TypeError, KeyError):
                    oldest = time.strptime(json.loads(line)["time"], TIME_FORMAT)
                    cut.append(time.strftime(TIME_FORMAT, oldest))
                    break
        return max(cut, default=None)  # counted whole only from where both logs are

    @staticmethod
    def _lines_of(path: Path) -> Iterator[bytes]:
        """The lines of the file before `path` and of `path`, as far as they exist."""
        for part in (Path(f"{path}.1"), path):
            with contextlib.suppress(FileNotFoundError), part.open("rb") as lines:
                yield from lines

    @staticmethod
    def _used(line: bytes) -> tuple[str, str, int] | None:
        """The day, account and tokens of a line; None without an account or when it is damaged."""
        try:
            row = json.loads(line)
        except (ValueError, RecursionError):
            return None
        if not isinstance(row, dict) or not isinstance(row.get("user"), str):
            return None
        counts = (row.get("tokens_in"), row.get("tokens_out"))
        return str(row.get("time"))[:10], row["user"], sum(n for n in counts if type(n) is int)

    @staticmethod
    def _count(usage: Mapping[str, Any], *names: str) -> int | None:
        """A number of tokens; only a number is taken from what a node sent."""
        for name in names:
            found = usage.get(name)
            if type(found) is int:
                return found
        return None

    def _write(self) -> None:
        while (line := self._lines.get()) is not None:
            with contextlib.suppress(OSError):  # the line is lost, not the answer
                self._append(line)

    def _append(self, line: bytes) -> None:
        try:
            if self.path.stat().st_size + len(line) > self._limit:
                self.path.replace(f"{self.path}.1")
        except FileNotFoundError:
            pass
        flags = os.O_WRONLY | os.O_APPEND | os.O_CREAT | getattr(os, "O_NOFOLLOW", 0)
        descriptor = os.open(self.path, flags, FILE_MODE)
        try:
            written = os.write(descriptor, line)
            if written < len(line):  # a nearly full disk: no half line for the next one to join
                os.ftruncate(descriptor, os.fstat(descriptor).st_size - written)
        finally:
            os.close(descriptor)
