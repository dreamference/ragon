"""Night Shift counts the primary's other agent runs before it starts a task (tracker #1120, part 2)."""

import errno
import json
import os
import threading
import time
from collections.abc import Callable
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import ClassVar

import pytest

from dreamference.night_shift import night_shift_runner
from dreamference.night_shift.night_shift_best_of_n import NightShiftBestOfN
from dreamference.night_shift.night_shift_host import NightShiftHost
from dreamference.night_shift.night_shift_queue import NightShiftQueue
from dreamference.night_shift.night_shift_runner import NightShiftRunner
from dreamference.night_shift.night_shift_settings import NightShiftSettings
from dreamference.node.agent_runs.agent_run import AgentRun
from dreamference.node.agent_runs.live_runs import LiveRuns
from dreamference.node.agent_runs.primary_runs import PrimaryRuns
from dreamference.node.agent_runs.run_queue import LOCK_FILE

GIB = 1024**3


class Host(NightShiftHost):
    """An idle machine with a settable amount of free memory."""

    free: ClassVar[int] = 0

    @classmethod
    def interactive_ragon_pids(cls, ragon_bin: str) -> list[int]:
        return []

    @classmethod
    def metrics(cls, host: str, timeout: float = 5.0) -> dict[str, float]:
        return {"running": 0.0, "served": 0.0, "kv_pool": 1.0}

    @classmethod
    def mem_available_bytes(cls) -> int:
        return cls.free


@pytest.fixture
def live(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> dict[str, int]:
    """The memory each run of the shared queue uses now, by its id."""
    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    monkeypatch.setattr(NightShiftRunner, "host", Host)
    runs: dict[str, int] = {}
    monkeypatch.setattr(LiveRuns, "used", lambda _self, run: runs.get(run.run_id))
    monkeypatch.setattr(PrimaryRuns, "available", staticmethod(lambda: 1000 * GIB))
    monkeypatch.setattr(PrimaryRuns, "limit", staticmethod(lambda: 0))
    return runs


def blocker() -> str | None:
    settings = NightShiftSettings({"task_memory": "8G"})
    return NightShiftRunner.start_blocker("http://x", "ragon", [], settings)


def test_a_night_task_waits_for_the_memory_the_other_runs_may_still_take(
    live: dict[str, int], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(Host, "free", 16 * GIB)
    assert blocker() is None
    PrimaryRuns.queue().add(AgentRun("task", "cloud", 8 * GIB, 1.0))
    assert blocker() is None, "a waiting run holds nothing"
    live["task"] = 0
    assert "GiB is free" in (blocker() or ""), "it may still take its 8 GiB"
    live["task"] = 8 * GIB
    assert blocker() is None, "what it uses is already gone from the free memory"
    live["task"] = 0
    monkeypatch.setattr(Host, "free", 24 * GIB)
    assert blocker() is None
    del live["task"]
    monkeypatch.setattr(Host, "free", 16 * GIB)
    assert blocker() is None, "an ended run holds nothing"


@pytest.mark.parametrize("night_first", [True, False])
def test_a_night_task_and_a_cloud_task_never_take_the_same_memory(
    tmp_path: Path,
    live: dict[str, int],
    monkeypatch: pytest.MonkeyPatch,
    night_first: bool,
) -> None:
    """Both ask at the same moment with room for one: the check and the start are one step."""
    night = tmp_path / "night"
    monkeypatch.setattr(Host, "free", 16 * GIB)
    monkeypatch.setattr(PrimaryRuns, "available", staticmethod(lambda: 16 * GIB))
    status = {"task": "queued"}
    monkeypatch.setattr(
        NightShiftQueue, "read", classmethod(lambda _cls, _dir, _id: {"status": status["task"]})
    )
    monkeypatch.setattr(
        PrimaryRuns,
        "others",
        staticmethod(lambda: [(8 * GIB, 0)] if status["task"] == "running" else []),
    )
    PrimaryRuns.queue().add(AgentRun("cloud", "cloud", 8 * GIB, 1.0))
    launched: list[str] = []

    def launch(run: AgentRun) -> bool:
        launched.append(run.run_id)
        live[run.run_id] = 0
        return True

    starter = threading.Thread(target=lambda: PrimaryRuns.queue().start(launch))

    def beside_the_check(cls: type, *_args: object, **_kwargs: object) -> str | None:
        reason = original(*_args, **_kwargs)
        if night_first and not starter.ident:
            starter.start()
            starter.join(0.3)
            assert starter.is_alive(), "the other starter waits for the night's start"
        return reason

    original: Callable[..., str | None] = NightShiftRunner.start_blocker
    monkeypatch.setattr(NightShiftRunner, "start_blocker", classmethod(beside_the_check))
    nights: list[str] = []

    class Run:
        in_model = False
        current_unit = None

        def __init__(self) -> None:
            self.stop_event = threading.Event()

        def run(self) -> None:
            threading.Event().wait(0.1)  # a slow first write
            status["task"] = "running"
            nights.append("task")
            self.stop_event.wait(10)

    monkeypatch.setattr(NightShiftBestOfN, "task_run", classmethod(lambda *_a, **_k: Run()))
    monkeypatch.setattr(
        NightShiftRunner, "sleep", staticmethod(lambda _s: threading.Event().wait(0.02))
    )
    if not night_first:
        PrimaryRuns.queue().start(launch)
    NightShiftRunner.schedule(
        night,
        [{"id": "task", "repo": "r"}],
        NightShiftSettings({"task_memory": "8G"}),
        "ragon",
        "http://x",
        datetime.now(tz=UTC) + timedelta(seconds=1),
        1,
        [],
    )
    if night_first:
        starter.join(10)
    assert (nights, launched) == ((["task"], []) if night_first else ([], ["cloud"]))


def disk_error(*_args: object, **_named: object) -> None:
    raise OSError(errno.EIO, os.strerror(errno.EIO))


def fails_for(real: Callable[..., object], *paths: Path) -> Callable[..., object]:
    """A call that the disk refuses for these paths."""

    def call(path: object, *given: object, **named: object) -> object:
        if not isinstance(path, int) and Path(os.fsdecode(path)) in paths:
            disk_error()
        return real(path, *given, **named)

    return call


@pytest.fixture
def night(tmp_path: Path, live: dict[str, int], monkeypatch: pytest.MonkeyPatch) -> Path:
    """The real queue folder with the task `t1`; Admin lets one agent run at a time."""
    monkeypatch.setenv("CODEX_HOME", str(tmp_path / "codex"))
    monkeypatch.setattr(PrimaryRuns, "limit", staticmethod(lambda: 1))
    monkeypatch.setattr(Host, "free", 1000 * GIB)
    folder = NightShiftQueue.night_dir()
    (folder / "tasks").mkdir(parents=True)
    write(folder, "queued")
    return folder


def write(night: Path, status: str) -> None:
    (night / "tasks" / "t1.json").write_text(json.dumps({"id": "t1", "status": status}))


def starts_a_cloud_task(live: dict[str, int]) -> bool:
    """Whether a cloud task that asks now may start; it then runs."""
    PrimaryRuns.queue().add(AgentRun("cloud", "cloud", 8 * GIB, 1.0))
    return bool(PrimaryRuns.queue().start(lambda run: live.setdefault(run.run_id, 0) == 0))


@pytest.mark.parametrize("what", ["task", "folder", "lock"])
def test_a_night_task_that_cannot_be_read_once_lets_nothing_start_beside_it(
    night: Path, live: dict[str, int], monkeypatch: pytest.MonkeyPatch, what: str
) -> None:
    """#1599: the run waits until the night tasks can be read, whatever cannot be read."""
    write(night, "running")
    (night / "tasks" / "t2.json").write_text("{")  # damaged for good: it holds up nothing
    paths = {"task": "tasks/t1.json", "folder": "tasks", "lock": "runner.lock"}
    refused = night / paths[what]
    exists = Path.exists

    def quiet(path: Path) -> bool:  # as from Python 3.14 on
        try:
            return exists(path)
        except OSError:
            return False

    with NightShiftQueue.runner_lock(night) as held:
        assert held
        with monkeypatch.context() as patch:
            patch.setattr(Path, "exists", quiet)
            names = [(Path, "read_text"), (os, "listdir"), (os, "scandir"), (os, "stat")]
            for owner, name in names if what != "lock" else names[-1:]:
                patch.setattr(owner, name, fails_for(getattr(owner, name), refused))
            assert not starts_a_cloud_task(live)
        assert not starts_a_cloud_task(live), "the night task runs"
        write(night, "done")
        assert starts_a_cloud_task(live)


class Worker:
    """A night task that says it runs only when it is let."""

    in_model = False
    current_unit = None

    def __init__(self, night: Path) -> None:
        self.night, self.stop_event = night, threading.Event()
        self.began, self.may_mark = threading.Event(), threading.Event()

    def run(self) -> None:
        self.began.set()
        self.may_mark.wait(10)
        write(self.night, "running")
        self.stop_event.wait(10)
        write(self.night, "done")


def one_night(night: Path, seconds: float) -> threading.Thread:
    """A night run with the one task of the queue, in a thread of its own."""
    settings = NightShiftSettings({"task_memory": "8G"})
    end = datetime.now(tz=UTC) + timedelta(seconds=seconds)
    task = {"id": "t1", "repo": "r"}

    def run() -> None:
        with NightShiftQueue.runner_lock(night):
            NightShiftRunner.schedule(night, [task], settings, "ragon", "http://x", end, 1, [])

    thread = threading.Thread(target=run)
    thread.start()
    return thread


@pytest.mark.parametrize("why", ["unreadable once", "slow"])
def test_a_starting_night_task_keeps_its_place_until_it_says_that_it_runs(
    night: Path, live: dict[str, int], monkeypatch: pytest.MonkeyPatch, why: str
) -> None:
    """#1599: neither a failed read nor a slow first write lets a cloud task start beside it."""
    worker = Worker(night)
    monkeypatch.setattr(NightShiftBestOfN, "task_run", classmethod(lambda *_a, **_k: worker))
    monkeypatch.setattr(NightShiftRunner, "sleep", staticmethod(lambda _s: time.sleep(0.02)))
    if why == "slow":  # slower than the seconds an earlier version waited
        monkeypatch.setattr(night_shift_runner, "MARK_POLLS", 5, raising=False)
    read, reads = Path.read_text, []

    def once(path: Path, *given: object, **named: object) -> str:
        if path == night / "tasks" / "t1.json" and worker.began.is_set():
            reads.append(path)
            if why == "unreadable once" and len(reads) == 1:
                disk_error()
        return read(path, *given, **named)

    monkeypatch.setattr(Path, "read_text", once)
    run = one_night(night, 2)
    started: list[bool] = []
    asks = threading.Thread(target=lambda: started.append(starts_a_cloud_task(live)))
    try:
        assert worker.began.wait(10)
        asks.start()
        asks.join(0.5)
        assert asks.is_alive() and started == [], "it waits for the night task's mark"
    finally:
        worker.may_mark.set()
        asks.join(10)
        run.join(20)
    assert started == [False] and len(reads) > 1


def take_away(path: Path) -> None:
    """Removes a file the run reads meanwhile: Windows refuses while it is open."""
    until = time.monotonic() + 10
    while True:
        try:
            path.unlink()
            return
        except PermissionError:
            if time.monotonic() > until:
                raise
            time.sleep(0.01)


@pytest.mark.parametrize("end", ["taken away", "worker gone"])
def test_a_night_task_that_never_says_that_it_runs_does_not_hold_the_queue(
    night: Path, live: dict[str, int], monkeypatch: pytest.MonkeyPatch, end: str
) -> None:
    worker = Worker(night)
    monkeypatch.setattr(NightShiftBestOfN, "task_run", classmethod(lambda *_a, **_k: worker))
    monkeypatch.setattr(NightShiftRunner, "sleep", staticmethod(lambda _s: time.sleep(0.02)))
    if end == "worker gone":
        monkeypatch.setattr(worker, "run", worker.began.set)
    run = one_night(night, 1)
    assert worker.began.wait(10)
    if end == "taken away":
        take_away(night / "tasks" / "t1.json")
    try:
        assert starts_a_cloud_task(live)
    finally:
        worker.may_mark.set()
        run.join(20)


def test_a_night_task_waits_while_the_queue_of_agent_runs_cannot_be_locked(
    night: Path, live: dict[str, int], monkeypatch: pytest.MonkeyPatch
) -> None:
    """#1599: another run could start at the same moment; the next look tries again."""
    began: list[str] = []
    monkeypatch.setattr(
        NightShiftRunner,
        "_start_task",
        classmethod(lambda *_a: (began.append("t1") or threading.Thread(), None)),
    )
    queue, settings = [{"id": "t1", "repo": "r"}], NightShiftSettings({"task_memory": "8G"})
    lane = {"name": "this machine", "node": None, "host": "http://x", "parallel": 1, "budget": None}

    def start() -> tuple[bool, str | None, str | None]:
        return NightShiftRunner._start_next(
            night, queue, [lane], [], settings, "ragon", end_ts=float("inf")
        )

    PrimaryRuns.folder().mkdir(parents=True)
    with monkeypatch.context() as patch:
        patch.setattr(os, "open", fails_for(os.open, PrimaryRuns.folder() / LOCK_FILE))
        started, reason, _ = start()
        assert not started and "cannot be read now" in (reason or "")
        assert began == [] and len(queue) == 1
    assert start()[0] and began == ["t1"]
