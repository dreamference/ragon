"""Night Shift counts the primary's other agent runs before it starts a task (tracker #1120, part 2)."""

import threading
from collections.abc import Callable
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import ClassVar

import pytest

from dreamference.night_shift.night_shift_best_of_n import NightShiftBestOfN
from dreamference.night_shift.night_shift_host import NightShiftHost
from dreamference.night_shift.night_shift_queue import NightShiftQueue
from dreamference.night_shift.night_shift_runner import NightShiftRunner
from dreamference.night_shift.night_shift_settings import NightShiftSettings
from dreamference.node.agent_runs.agent_run import AgentRun
from dreamference.node.agent_runs.live_runs import LiveRuns
from dreamference.node.agent_runs.primary_runs import PrimaryRuns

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
