"""Which agent runs may run on the primary now, and who is next (DREAMFERENCE_FRONTDOOR.md R49, OP33).

The number is what the memory check allows, lowered by the limit in Admin. A run over it waits; the
first that was added is the first that starts, whatever the clock says, and a run that does not fit
is never overtaken. Every starter starts its own kind only and waits for the first in line of another
kind; a run whose starter has stopped asking is passed over until it asks again. The state is one
private file under a lock, so that starters in different
processes share it and a restart keeps the order. Whether a run still runs is asked anew each time
and never counted, so that a killed run gives its place back.
"""

import json
import os
import time
from collections.abc import Callable, Iterator, Mapping, Sequence
from contextlib import contextmanager, suppress
from dataclasses import asdict, replace
from pathlib import Path
from typing import Any, Final

from dreamference.config.file_lock import FileLock
from dreamference.node.agent_runs.agent_run import AgentRun
from dreamference.node.agent_runs.night_runs import NightRuns
from dreamference.node.agent_runs.run_memory import RunMemory

STATE_FILE: Final[str] = "agent-runs.json"
LOCK_FILE: Final[str] = "agent-runs.lock"
WAITING: Final[str] = "waiting"
RUNNING: Final[str] = "running"
MOST_WAITING: Final[int] = 1000
LIMIT_UNREADABLE: Final[int] = 1
STARTER_GONE_S: Final[float] = 120.0  # starters ask every 15 seconds; silent for longer, none waits
FORGOTTEN_S: Final[float] = 7 * 86400.0

Runs = dict[str, list[AgentRun]]


class AgentRunQueue:
    """The runs that wait and the runs that hold a place."""

    def __init__(
        self,
        folder: Path,
        limit: Callable[[], int | None],
        used: Callable[[AgentRun], int | None],
        available: Callable[[], int | None] = RunMemory.available,
        others: Callable[[], Sequence[tuple[int, int]]] = NightRuns.places,
        clock: Callable[[], float] = time.time,
    ) -> None:
        """Open the queue; nothing is read or written yet.

        Args:
            folder: The private folder of its state.
            limit: Admin's limit, read before every launch; 0 leaves the number to the memory, and
                None (a setting that cannot be read) lets one run at a time.
            used: The memory a run uses now in bytes, 0 when unknown, None once it has ended.
            available: The free memory in bytes, None when it cannot be read.
            others: The memory limit and the present use of each run that has a queue of its own
                and still counts here: Night Shift's tasks.
            clock: The wall clock, only for whether a starter still asks for its runs.
        """
        self._folder = folder
        self._limit = limit
        self._used = used
        self._available = available
        self._others = others
        self._clock = clock

    def add(self, run: AgentRun) -> bool:
        """Let a run wait. False when the queue is full.

        A starter adds its waiting runs again each time it looks: that keeps their places and says
        that somebody still starts them.
        """
        with self._locked():
            runs = self._read()
            if any(run.run_id == known.run_id for known in runs[RUNNING]):
                return True
            now = self._clock()
            for place, known in enumerate(runs[WAITING]):
                if run.run_id == known.run_id:
                    runs[WAITING][place] = replace(known, asked=now)
                    break
            else:
                if len(runs[WAITING]) >= MOST_WAITING:
                    return False
                runs[WAITING].append(replace(run, asked=now))
            self._write(runs)
            return True

    def start(
        self,
        launch: Callable[[AgentRun], bool],
        mine: Callable[[AgentRun], bool] = lambda _run: True,
    ) -> list[AgentRun]:
        """Start the runs of this starter that may start now, in order, and return them.

        The limit, Night Shift's tasks and the memory are read again before each launch: a night task
        that starts while one run launches takes its place from the next one.

        The launch happens under the lock and before the place is written down: a starter that dies
        first leaves the run waiting, and none can launch a run for which another holds the lock. A
        run that already runs is counted and not launched again.

        Args:
            launch: Starts one run without waiting for its end. When it returns True, `used` sees
                the run. False takes the run out of the queue: it cannot start, and the launcher
                has said so to its owner. It must not call this queue.
            mine: Whether this starter launches that run. The first in line that is not its own ends
                the pass, so that its own starter finds the place free.
        """
        with self._locked():
            runs = self._read()
            started: list[AgentRun] = []
            while True:
                held = self._held(runs)
                now = {
                    WAITING: [run for run in runs[WAITING] if run not in held],
                    RUNNING: list(held),
                }
                if now != runs:
                    self._write(now)
                runs = now
                run = next((r for r in runs[WAITING] if mine(r) or self._asked_for(r)), None)
                if run is None or not mine(run) or not self._may_start(run, held):
                    return started
                launched = launch(run)
                runs[WAITING].remove(run)
                if launched:
                    runs[RUNNING].append(run)
                    started.append(run)
                self._write(runs)

    @contextmanager
    def still(self) -> Iterator[None]:
        """Nothing starts from this queue meanwhile: Night Shift's check and its start are one step."""
        with self._locked():
            yield

    def places(self) -> list[tuple[int, int]]:
        """The memory limit and the present use of each run that runs, read without the lock."""
        return [(run.memory_bytes, used) for run, used in self._held(self._read()).items()]

    def _held(self, runs: Runs) -> dict[AgentRun, int]:
        """The runs that run now, whatever the state says of them, and the memory each one uses."""
        known = [*runs[RUNNING], *runs[WAITING]]
        return {run: used for run in known if (used := self._used(run)) is not None}

    def _asked_for(self, run: AgentRun) -> bool:
        """Whether the run's starter still asks for it."""
        return abs(self._clock() - run.asked) <= STARTER_GONE_S

    def _may_start(self, run: AgentRun, held: Mapping[AgentRun, int]) -> bool:
        """Whether a run may start beside `held`, by Admin's limit, Night Shift and the memory now."""
        limit = self._limit()
        most = LIMIT_UNREADABLE if limit is None else limit
        places = [*self._others(), *((other.memory_bytes, used) for other, used in held.items())]
        under = most <= 0 or len(places) < most
        return under and RunMemory.fits(run.memory_bytes, self._available(), places)

    def remove(self, run_id: str) -> None:
        """Take out a run that was cancelled or has ended."""
        with self._locked():
            runs = self._read()
            left = {part: [r for r in rows if r.run_id != run_id] for part, rows in runs.items()}
            if left != runs:
                self._write(left)

    def waiting(self) -> list[AgentRun]:
        """Return the waiting runs, the next one first."""
        with self._locked():
            return self._read()[WAITING]

    def running(self) -> list[AgentRun]:
        """Return the runs that hold a place."""
        with self._locked():
            return list(self._held(self._read()))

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
        runs = {part: self._runs(found.get(part)) for part in (WAITING, RUNNING)}
        now = self._clock()
        runs[WAITING] = [run for run in runs[WAITING] if abs(now - run.asked) <= FORGOTTEN_S]
        return runs

    @staticmethod
    def _runs(rows: Any) -> list[AgentRun]:  # noqa: ANN401
        runs = []
        for row in rows if isinstance(rows, list) else []:
            with suppress(KeyError, TypeError, ValueError, OverflowError):
                runs.append(
                    AgentRun(
                        str(row["run_id"]),
                        str(row["kind"]),
                        int(row["memory_bytes"]),
                        float(row["since"]),
                        float(row.get("asked", 0.0)),
                    )
                )
        return runs

    def _write(self, runs: Runs) -> None:
        temporary = self._folder / (STATE_FILE + ".new")
        descriptor = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(descriptor, "w", encoding="utf-8") as handle:
            json.dump({part: [asdict(run) for run in rows] for part, rows in runs.items()}, handle)
        temporary.replace(self._folder / STATE_FILE)
