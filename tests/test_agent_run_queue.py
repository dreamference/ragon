"""The cap and the queue of agent runs on the primary (tracker #1120; DREAMFERENCE_FRONTDOOR.md R49)."""

import json
import stat
import subprocess
import sys
from pathlib import Path

import pytest

from dreamference.config import AdminSettings
from dreamference.night_shift.night_shift_host import NightShiftHost
from dreamference.node.agent_runs import run_queue
from dreamference.node.agent_runs.agent_run import AgentRun
from dreamference.node.agent_runs.run_memory import RunMemory
from dreamference.node.agent_runs.run_queue import AgentRunQueue

GIB = 1024**3
PLENTY = 1000 * GIB


class Box:
    """A primary with settable memory, live runs and a clock; every call opens the queue anew."""

    def __init__(self, folder: Path) -> None:
        self.folder = folder / "runs"
        self.config = folder / "config.toml"
        self.free: int | None = PLENTY
        self.live: dict[str, int] = {}
        self.now = 1000.0

    def queue(self) -> AgentRunQueue:
        return AgentRunQueue(
            self.folder,
            limit=lambda: AdminSettings.value("server", "maxAgentRuns", self.config),
            used=lambda run: self.live.get(run.run_id),
            available=lambda: self.free,
            clock=lambda: self.now,
        )

    def ask(self, *names: str, memory: int = 8 * GIB) -> None:
        for name in names:
            self.now += 1
            assert self.queue().add(AgentRun(name, "cloud", memory, self.now))

    def start(self) -> list[str]:
        names = [run.run_id for run in self.queue().admit()]
        self.live.update(dict.fromkeys(names, 0))
        return names

    def end(self, name: str) -> None:
        """The run's process is gone; nobody tells the queue."""
        del self.live[name]
        self.now += run_queue.START_GRACE_S

    def limit(self, most: int) -> None:
        saved = AdminSettings.set("server", {"maxAgentRuns": most}, self.config)
        assert saved["restart"] is False, saved


@pytest.fixture
def box(tmp_path: Path) -> Box:
    return Box(tmp_path)


def test_runs_over_the_cap_wait_in_order_of_arrival_and_start_when_one_ends(box: Box):
    box.limit(2)
    box.ask("z", "y", "x", "b", "a")
    assert box.start() == ["z", "y"]
    assert box.start() == []
    assert [run.run_id for run in box.queue().waiting()] == ["x", "b", "a"]
    box.end("y")
    assert box.start() == ["x"]
    box.end("z")
    box.end("x")
    assert box.start() == ["b", "a"]
    assert box.queue().waiting() == []


def test_lowering_the_limit_in_admin_takes_effect_at_the_next_start(box: Box):
    box.ask("a", "b", "c", "d", "e")
    box.limit(3)
    assert box.start() == ["a", "b", "c"]
    box.limit(1)
    box.end("a")
    assert box.start() == []  # two still run, over the new limit; neither is stopped
    box.end("b")
    assert box.start() == []
    box.end("c")
    assert box.start() == ["d"]
    box.limit(2)
    assert box.start() == ["e"]


def test_the_memory_check_still_refuses_whatever_admin_allows(box: Box):
    box.limit(64)
    box.ask("a", "b", "c")
    box.free = 16 * GIB - 1
    assert box.start() == []
    box.free = 24 * GIB  # the reserve and two limits of 8 GiB
    assert box.start() == ["a", "b"]
    box.free = 23 * GIB  # `a` uses 1 GiB now and may still take 7, `b` all of its 8
    box.live.update(a=1 * GIB)
    assert box.start() == []
    box.live.update(a=8 * GIB, b=8 * GIB)  # both hold all they may take
    assert box.start() == ["c"]


def test_without_a_limit_the_memory_alone_sets_the_number(box: Box):
    box.free = 40 * GIB
    box.ask("a", "b", "c", "d", "e")
    assert box.start() == ["a", "b", "c", "d"]


def test_a_small_run_does_not_overtake_a_large_one(box: Box):
    box.free = 20 * GIB
    box.ask("large", memory=64 * GIB)
    box.ask("small", memory=1 * GIB)
    assert box.start() == []
    box.queue().remove("large")
    assert box.start() == ["small"]


def test_where_the_free_memory_is_unknown_one_run_at_a_time(box: Box):
    box.free = None
    box.ask("a", "b")
    assert box.start() == ["a"]
    assert box.start() == []
    box.end("a")
    assert box.start() == ["b"]


@pytest.mark.parametrize("value", ["", "'two'", "-1", "65", "true"])
def test_a_limit_that_cannot_be_read_never_lifts_the_limit(box: Box, value: str):
    box.config.write_text(f"[agent_runs]\nmax_running = {value}\n")
    box.ask("a", "b")
    assert box.start() == ["a"]


def test_a_run_holds_its_place_while_it_is_coming_up(box: Box):
    box.limit(1)
    box.ask("a", "b")
    assert [run.run_id for run in box.queue().admit()] == ["a"]  # not visible as live yet
    box.now += run_queue.START_GRACE_S - 1
    assert box.queue().admit() == []
    box.now += 1
    assert [run.run_id for run in box.queue().admit()] == ["b"]


def test_a_run_that_could_not_start_gives_its_place_back_at_once(box: Box):
    box.limit(1)
    box.ask("a", "b")
    assert [run.run_id for run in box.queue().admit()] == ["a"]
    box.queue().remove("a")
    assert box.start() == ["b"]


def test_adding_a_run_again_keeps_its_place_and_does_not_double_it(box: Box):
    box.limit(1)
    box.ask("a", "b", "c")
    assert box.start() == ["a"]
    box.ask("a", "b")
    assert [run.run_id for run in box.queue().waiting()] == ["b", "c"]


def test_a_damaged_file_is_an_empty_queue_that_the_starters_fill_again(box: Box):
    box.ask("a", "b")
    state = box.folder / run_queue.STATE_FILE
    for text in ("{", "[]", '{"waiting": 3}', '{"waiting": [1, {}, {"run_id": "a"}]}', "[" * 99999):
        state.write_text(text)
        assert box.queue().waiting() == []
    assert box.queue().add(AgentRun("b", "cloud", GIB, 2.0))
    assert box.queue().add(AgentRun("a", "cloud", GIB, 1.0))
    assert box.start() == ["a", "b"]


def test_a_full_queue_refuses_and_says_so(box: Box, monkeypatch: pytest.MonkeyPatch):
    monkeypatch.setattr(run_queue, "MOST_WAITING", 2)
    box.ask("a", "b")
    assert box.queue().add(AgentRun("c", "cloud", GIB, box.now)) is False
    assert [run.run_id for run in box.queue().waiting()] == ["a", "b"]


def test_the_state_is_private_and_holds_only_what_the_queue_needs(box: Box):
    box.ask("a")
    state = box.folder / run_queue.STATE_FILE
    assert stat.S_IMODE(state.stat().st_mode) == 0o600
    assert stat.S_IMODE(box.folder.stat().st_mode) == 0o700
    row = json.loads(state.read_text())["waiting"][0]
    assert set(row) == {"run_id", "kind", "memory_bytes", "since", "started"}


RACER = """
import sys
from pathlib import Path
from dreamference.node.agent_runs.agent_run import AgentRun
from dreamference.node.agent_runs.run_queue import AgentRunQueue
name, most = sys.argv[2], 5
queue = AgentRunQueue(Path(sys.argv[1]), lambda: most, lambda run: 0, lambda: 2**60)
for n in range(20):
    assert queue.add(AgentRun(f"{name}-{n}", "cloud", 1, float(n)))
    for run in queue.admit():
        print(run.run_id)
"""


def test_starters_in_several_processes_share_one_cap(tmp_path: Path):
    racers = [
        subprocess.Popen(
            [sys.executable, "-c", RACER, str(tmp_path / "runs"), name],
            stdout=subprocess.PIPE,
            text=True,
        )
        for name in ("p", "q", "r")
    ]
    started = [line for racer in racers for line in racer.communicate(timeout=60)[0].split()]
    assert [racer.returncode for racer in racers] == [0, 0, 0]
    assert len(started) == len(set(started)) == 5
    queue = AgentRunQueue(tmp_path / "runs", lambda: 5, lambda run: 0, lambda: 2**60)
    assert len(queue.waiting()) == 55


def test_the_free_memory_comes_from_the_same_reading_as_night_shifts(
    monkeypatch: pytest.MonkeyPatch,
):
    monkeypatch.setattr(NightShiftHost, "mem_available_bytes", classmethod(lambda cls: 7))
    assert RunMemory.available() == 7

    def no_proc(cls: type) -> int:
        raise FileNotFoundError("/proc/meminfo")

    monkeypatch.setattr(NightShiftHost, "mem_available_bytes", classmethod(no_proc))
    assert RunMemory.available() is None
