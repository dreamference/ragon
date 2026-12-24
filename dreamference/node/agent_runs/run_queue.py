"""Which agent runs may run on the primary now, and who is next (DREAMFERENCE_FRONTDOOR.md R49, OP33).

The number is what the memory check allows, lowered by the limit in Admin. A run over it waits; the
first that was added is the first that starts, whatever the clock says, and a run that does not fit
is never overtaken. Every starter starts its own kind only and waits for the first in line of another
kind; a run whose starter has stopped asking is passed over until it asks again. A run that is
counted before its process exists stays in line until that is up: if it never comes, the run is the
next one again. The state is one private file under a lock, so that starters in different processes
share it and a restart keeps the order. Whether a run still runs is asked anew each time and never
counted, so that a killed run gives its place back. A run that runs holds a place also when nobody
told this queue of it: every answer here looks at what the machine shows, not only at the state.
"""

import json
import os
import time
from collections.abc import Callable, Iterable, Iterator, Mapping, Sequence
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

    def __init__(  # noqa: PLR0913 - each is one thing a test replaces
        self,
        folder: Path,
        limit: Callable[[], int | None],
        used: Callable[[AgentRun], int | None],
        available: Callable[[], int | None] = RunMemory.available,
        others: Callable[[], Sequence[tuple[int, int]]] = NightRuns.places,
        clock: Callable[[], float] = time.time,
        launched: Callable[[AgentRun], bool] = lambda _run: True,
        present: Callable[[], Iterable[AgentRun]] = tuple,
    ) -> None:
        """Open the queue; nothing is read or written yet.

        Args:
            folder: The private folder of its state.
            limit: Admin's limit, read before every launch; 0 leaves the number to the memory, and
                None (a setting that cannot be read) lets one run at a time.
            used: The memory a run uses now in bytes, 0 when unknown, None once it has ended.
            available: The free memory in bytes, None when it cannot be read.
            others: The memory limit and the present use of each run that has a queue of its own
                and still counts here: Night Shift's tasks. While it raises OSError none starts.
            clock: The wall clock, only for whether a starter still asks for its runs.
            launched: Whether a run that `used` counts has really begun; one that has not may still
                fail to, and keeps its place in line until then.
            present: The runs that the machine shows, known here or not; `used` is asked of each.
        """
        self._folder = folder
        self._limit = limit
        self._used = used
        self._available = available
        self._others = others
        self._clock = clock
        self._launched = launched
        self._present = present

    def add(self, run: AgentRun) -> bool:
        """Let a run wait. False when the queue is full.

        A starter adds its waiting runs again each time it looks: that keeps their places and says
        that somebody still starts them.
        """
        with self._locked():
            runs = self._read()
            for known in [known for known in runs[RUNNING] if known.run_id == run.run_id]:
                if self._used(known) is not None:
                    return True
                runs[RUNNING].remove(known)  # it began and was cut off: a new run, the last in line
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

    def sort(self, runs: Sequence[AgentRun]) -> None:
        """Put runs in line into this order, which was not known when they were added.

        They share the places they have; no other run moves.
        """
        with self._locked():
            state = self._read()
            line = state[WAITING]
            asked = {known.run_id: known.asked for known in line}
            ordered = [replace(run, asked=asked[run.run_id]) for run in runs if run.run_id in asked]
            moved = {run.run_id for run in ordered}
            places = [place for place, known in enumerate(line) if known.run_id in moved]
            for place, run in zip(places, ordered, strict=True):
                line[place] = run
            self._write(state)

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
        run that already runs is counted and not launched again. A run whose launch came to nothing
        ends the pass: it is tried again at the next one, and none overtakes it.

        Args:
            launch: Starts one run without waiting for its end. When it returns True, `used` sees
                the run, and `launched` once it is up. False takes the run out of the queue: it
                cannot start, and the launcher has said so to its owner. It must not call this queue.
            mine: Whether this starter launches that run. The first in line that is not its own ends
                the pass, so that its own starter finds the place free.
        """
        with self._locked():
            runs = self._read()
            started: list[AgentRun] = []
            while True:
                held = self._settle(runs)
                line = [run for run in runs[WAITING] if run not in held]
                run = next((r for r in line if mine(r) or self.asked_for(r)), None)
                if run is None or run in started or not mine(run) or not self._may_start(run, held):
                    return started
                if self._launch(runs, run, launch):
                    started.append(run)

    def _launch(self, runs: Runs, run: AgentRun, launch: Callable[[AgentRun], bool]) -> bool:
        """Start one run and write down what became of it; it leaves the line unless it is still to come."""
        accepted = launch(run)
        if accepted and not self._launched(run):
            return True
        runs[WAITING].remove(run)
        if accepted:
            runs[RUNNING].append(run)
        self._write(runs)
        return accepted

    @contextmanager
    def still(self) -> Iterator[None]:
        """Nothing starts from this queue meanwhile: Night Shift's check and its start are one step."""
        with self._locked():
            yield

    def places(self) -> list[tuple[int, int]]:
        """The memory limit and the present use of each run that runs, read without the lock.

        A state that cannot be read now hides none of them: the machine shows them too.

        Raises:
            OSError: When the machine's own records cannot be read now: more may run than are known.
        """
        try:
            runs = self._read()
        except OSError:
            runs = {WAITING: [], RUNNING: []}
        return [(run.memory_bytes, used) for run, used in self._held(runs).items()]

    def _held(self, runs: Runs) -> dict[AgentRun, int]:
        """The runs that run now, whatever the state says of them, and the memory each one uses."""
        known = [*runs[RUNNING], *runs[WAITING]]
        names = {run.run_id for run in known}
        known += [run for run in self._present() if run.run_id not in names]
        return {run: used for run in known if (used := self._used(run)) is not None}

    def _settle(self, runs: Runs) -> dict[AgentRun, int]:
        """Bring the state up to what runs now, and return the runs that hold a place.

        A run that has begun leaves the line; one that is only counted keeps its place there.
        """
        held = self._held(runs)
        begun = [run for run in held if run in runs[RUNNING] or self._launched(run)]
        line = [run for run in runs[WAITING] if run not in begun]
        if (line, begun) != (runs[WAITING], runs[RUNNING]):
            runs.update({WAITING: line, RUNNING: begun})
            self._write(runs)
        return held

    def asked_for(self, run: AgentRun) -> bool:
        """Whether the run's starter still asks for it."""
        return abs(self._clock() - run.asked) <= STARTER_GONE_S

    def _may_start(self, run: AgentRun, held: Mapping[AgentRun, int]) -> bool:
        """Whether a run may start beside `held`, by Admin's limit, Night Shift and the memory now."""
        limit = self._limit()
        most = LIMIT_UNREADABLE if limit is None else limit
        try:
            others = self._others()
        except OSError:
            return False  # one that cannot be read now may run
        places = [*others, *((other.memory_bytes, used) for other, used in held.items())]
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
        """Return the runs in line, the next one first; also one that is counted but not up yet."""
        with self._locked():
            return self._read()[WAITING]

    def running(self) -> list[AgentRun]:
        """Return the runs that have begun and run now; none of them comes back into the line."""
        with self._locked():
            runs = self._read()
            self._settle(runs)
            return runs[RUNNING]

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
        """The state; a file that is missing or damaged is an empty queue, its runs are added again.

        Raises:
            OSError: When it cannot be read now: the line in it must not be written over.
        """
        try:
            state = json.loads((self._folder / STATE_FILE).read_text(encoding="utf-8"))
        except (FileNotFoundError, ValueError, RecursionError):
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
