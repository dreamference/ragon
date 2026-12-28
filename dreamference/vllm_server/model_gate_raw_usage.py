"""What each model request used, one row a request, in the primary's private runtime directory.

The rows are the meter's (`model_gate_key_meter.py`, USAGE_LIMITS §4). Copied beside it into the
gate's container (standard library only).
"""

import asyncio
import contextlib
import sqlite3
import uuid
from collections import deque
from collections.abc import Callable
from datetime import UTC, datetime
from pathlib import Path
from typing import Final

DB_NAME: Final[str] = "raw-usage.sqlite3"
SCHEMA: Final[str] = """
CREATE TABLE IF NOT EXISTS completions (
    request_id TEXT PRIMARY KEY NOT NULL,
    subject TEXT,
    day TEXT NOT NULL,
    new_input INTEGER NOT NULL,
    cached_input INTEGER NOT NULL,
    output INTEGER NOT NULL,
    estimated INTEGER NOT NULL DEFAULT 0
)
"""
ESTIMATED: Final[str] = "estimated"
COLUMNS: Final[str] = "PRAGMA table_info(completions)"
# A file of before the estimates were marked.
ADD_ESTIMATED: Final[str] = (
    "ALTER TABLE completions ADD COLUMN estimated INTEGER NOT NULL DEFAULT 0"
)
# A second write of the same rows, after one whose end was not seen, adds nothing.
INSERT: Final[str] = (
    "INSERT OR IGNORE INTO completions"
    " (request_id, subject, day, new_input, cached_input, output, estimated)"
    " VALUES (?, ?, ?, ?, ?, ?, ?)"
)
# Rows that wait for the disk behind the batch that is being written; more push the oldest out.
WAITING: Final[int] = 10_000
AGAIN_S: Final[float] = 1.0
AT_MOST_S: Final[float] = 30.0
FLUSH_S: Final[float] = 2.0

Row = tuple[str, str | None, str, int, int, int, int]


class ModelGateRawUsage:
    """Writes the rows, one batch at a time and off the loop, so that no request waits for them."""

    def __init__(self, state_dir: str, log: Callable[[str], None]) -> None:
        """Set up; the file is made with its first row.

        Args:
            state_dir: The gate's state.
            log: Says a fault and a series of lost rows, once each.
        """
        self.db = Path(state_dir) / "runtime" / DB_NAME
        self.log = log
        self.rows: deque[Row] = deque()
        self.batch: list[Row] = []  # what is being written, until it is
        self.lost = 0  # since the last batch that was written
        self.task: asyncio.Task[None] | None = None
        self.said = ""

    def add(self, subject: str | None, counts: tuple[int, int, int, bool]) -> None:
        """Takes a request's row; it never waits.

        Args:
            subject: The account; None without a credential.
            counts: The new input, the cached input and the output, and whether they are estimated.
        """
        new, cached, output, estimated = counts
        day = datetime.now(UTC).date().isoformat()
        if len(self.rows) >= WAITING:
            self.rows.popleft()
            self.lost += 1
            if self.lost == 1:
                self.log("the disk is too slow for primary raw usage: the oldest rows are dropped")
        self.rows.append((uuid.uuid4().hex, subject, day, new, cached, output, int(estimated)))
        if self.task is None or self.task.done():
            self.task = asyncio.get_running_loop().create_task(self.write())

    async def flush(self) -> None:
        """Waits until what was taken is written, for a moment at most."""
        if self.task is not None and not self.task.done():
            await asyncio.wait((self.task,), timeout=FLUSH_S)

    async def close(self) -> None:
        """Waits like `flush` when the gate stops, and says how many rows do not outlive it."""
        await self.flush()
        self.say_lost()
        if waiting := len(self.batch) + len(self.rows):
            self.log(f"{waiting} rows of primary raw usage were not yet written at the stop")

    def say_lost(self) -> None:
        """Says how many rows a series of losses had, once it is over."""
        if self.lost:
            self.log(f"{self.lost} rows of primary raw usage were dropped")
            self.lost = 0

    async def write(self) -> None:
        """Writes the rows until none is left; a file that takes none is tried again.

        A batch stays until it is written, so only the rows behind it can be pushed out.
        """
        pause = AGAIN_S
        while self.batch or self.rows:
            if not self.batch:
                self.batch = list(self.rows)
                self.rows.clear()
            try:
                await asyncio.to_thread(self.insert, self.batch)
            except (OSError, sqlite3.Error) as error:
                if str(error) != self.said:
                    self.said = str(error)
                    self.log(f"could not write primary raw usage: {type(error).__name__}")
                await asyncio.sleep(pause)
                pause = min(2 * pause, AT_MOST_S)
                continue
            self.said, pause = "", AGAIN_S
            self.batch = []
            self.say_lost()

    def insert(self, rows: list[Row]) -> None:
        """Adds rows to the file, in one transaction."""
        with contextlib.closing(sqlite3.connect(self.db)) as db, db:
            db.execute(SCHEMA)
            if ESTIMATED not in {column[1] for column in db.execute(COLUMNS)}:
                db.execute(ADD_ESTIMATED)
            db.executemany(INSERT, rows)
