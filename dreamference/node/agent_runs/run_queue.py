"""Which agent runs may run on the primary now, and who is next (DREAMFERENCE_FRONTDOOR.md R49, OP33).

The number is what the memory check allows, lowered by the limit in Admin. A run over it waits; the
first that came is the first that starts, and a run that does not fit is never overtaken. The state is
one private file under a lock, so that starters in different processes share it and a restart keeps
the order. Whether a run still runs is asked anew each time and never counted, so that a killed run
gives its place back.
"""

import json
import os
import time
from collections.abc import Callable, Iterator
from contextlib import contextmanager, suppress
from dataclasses import asdict, replace
from pathlib import Path
from typing import Any, Final

from dreamference.config.file_lock import FileLock
from dreamference.node.agent_runs.agent_run import AgentRun
from dreamference.node.agent_runs.run_memory import RunMemory

STATE_FILE: Final[str] = "agent-runs.json"
LOCK_FILE: Final[str] = "agent-runs.lock"
WAITING: Final[str] = "waiting"
RUNNING: Final[str] = "running"
MOST_WAITING: Final[int] = 1000
LIMIT_UNREADABLE: Final[int] = 1
START_GRACE_S: Final[float] = 60.0  # an admitted run may not be visible yet for this long

Runs = dict[str, list[AgentRun]]


class AgentRunQueue:
    """The runs that wait and the runs that hold a place."""

    def __init__(
        self,
        folder: Path,
        limit: Callable[[], int | None],
        used: Callable[[AgentRun], int | None],
        available: Callable[[], int | None] = RunMemory.available,
        clock: Callable[[], float] = time.time,
    ) -> None:
        """Open the queue; nothing is read or written yet.

        Args:
            folder: The private folder of its state.
            limit: Admin's limit, read at every admission; 0 leaves the number to the memory, and
                None (a setting that cannot be read) lets one run at a time.
            used: The memory a run uses now in bytes, 0 when unknown, None once it has ended.
            available: The free memory in bytes, None when it cannot be read.
            clock: Wall-clock seconds.
        """
        self._folder = folder
        self._limit = limit
        self._used = used
        self._available = available
        self._clock = clock

    def add(self, run: AgentRun) -> bool:
        """Let a run wait; adding a run again changes nothing. False when the queue is full."""
        with self._locked():
            runs = self._read()
            if any(run.run_id == known.run_id for known in runs[WAITING] + runs[RUNNING]):
                return True
            if len(runs[WAITING]) >= MOST_WAITING:
                return False
            runs[WAITING].append(replace(run, started=None))
            self._write(runs)
            return True

    def admit(self) -> list[AgentRun]:
        """Give places to the runs that may start now, in order; the caller starts them.

        A caller that cannot start one says so with `remove`.
        """
        with self._locked():
            runs = self._read()
            held = [(run, used) for run in runs[RUNNING] if (used := self._use(run)) is not None]
            waiting = sorted(runs[WAITING], key=lambda run: run.since)
            limit, available = self._limit(), self._available()
            limit = LIMIT_UNREADABLE if limit is None else limit
            admitted: list[AgentRun] = []
            while waiting and (limit <= 0 or len(held) < limit):
                places = [(run.memory_bytes, used) for run, used in held]
                if not RunMemory.fits(waiting[0].memory_bytes, available, places):
                    break
                run = replace(waiting.pop(0), started=self._clock())
                held.append((run, 0))
                admitted.append(run)
            now = {WAITING: waiting, RUNNING: [run for run, _ in held]}
            if now != runs:
                self._write(now)
            return admitted

    def remove(self, run_id: str) -> None:
        """Take out a run that ended, was cancelled or could not start."""
        with self._locked():
            runs = self._read()
            left = {part: [r for r in rows if r.run_id != run_id] for part, rows in runs.items()}
            if left != runs:
                self._write(left)

    def waiting(self) -> list[AgentRun]:
        """Return the waiting runs, the next one first."""
        with self._locked():
            return sorted(self._read()[WAITING], key=lambda run: run.since)

    def _use(self, run: AgentRun) -> int | None:
        used = self._used(run)
        if used is None and 0 <= self._clock() - (run.started or 0.0) < START_GRACE_S:
            return 0
        return used

    @contextmanager
    def _locked(self) -> Iterator[None]:
        self._folder.mkdir(mode=0o700, parents=True, exist_ok=True)
        descriptor = os.open(self._folder / LOCK_FILE, os.O_RDWR | os.O_CREAT, 0o600)
        with os.fdopen(descriptor, "r+") as handle:
            FileLock.lock(handle)
            try:
                yield
            finally:
                FileLock.unlock(handle)

    def _read(self) -> Runs:
        """The state; a file that is missing or damaged is an empty queue, its runs are added again."""
        try:
            state = json.loads((self._folder / STATE_FILE).read_text(encoding="utf-8"))
        except (OSError, ValueError, RecursionError):
            state = None
        found = state if isinstance(state, dict) else {}
        return {part: self._runs(found.get(part)) for part in (WAITING, RUNNING)}

    @staticmethod
    def _runs(rows: Any) -> list[AgentRun]:  # noqa: ANN401
        runs = []
        for row in rows if isinstance(rows, list) else []:
            with suppress(KeyError, TypeError, ValueError, OverflowError):
                started = row["started"]
                runs.append(
                    AgentRun(
                        str(row["run_id"]),
                        str(row["kind"]),
                        int(row["memory_bytes"]),
                        float(row["since"]),
                        None if started is None else float(started),
                    )
                )
        return runs

    def _write(self, runs: Runs) -> None:
        temporary = self._folder / (STATE_FILE + ".new")
        descriptor = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(descriptor, "w", encoding="utf-8") as handle:
            json.dump({part: [asdict(run) for run in rows] for part, rows in runs.items()}, handle)
        temporary.replace(self._folder / STATE_FILE)
