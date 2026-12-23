"""The cap and the queue of agent runs on the primary (tracker #1120; DREAMFERENCE_FRONTDOOR.md R49)."""

import json
import stat
import subprocess
import sys
from fnmatch import fnmatch
from pathlib import Path
from threading import Thread

import pytest

from dreamference.config import AdminSettings
from dreamference.night_shift.night_shift_host import NightShiftHost
from dreamference.night_shift.night_shift_queue import NightShiftQueue
from dreamference.night_shift.night_shift_task_run import NightShiftTaskRun
from dreamference.node.agent_runs import night_runs, run_queue
from dreamference.node.agent_runs.agent_run import AgentRun
from dreamference.node.agent_runs.run_memory import RunMemory
from dreamference.node.agent_runs.run_queue import AgentRunQueue

GIB = 1024**3
PLENTY = 1000 * GIB


class Box:
    """A primary with settable memory, live runs and Night Shift tasks; every call opens the queue anew."""

    def __init__(self, folder: Path) -> None:
        self.folder = folder / "runs"
        self.config = folder / "config.toml"
        self.free: int | None = PLENTY
        self.live: dict[str, int] = {}
        self.coming: set[str] = set()  # recorded and counted, and no unit yet
        self.night: list[tuple[int, int]] = []
        self.now = 1000.0
        self.wall = 1000.0

    def queue(self) -> AgentRunQueue:
        return AgentRunQueue(
            self.folder,
            limit=lambda: AdminSettings.value("server", "maxAgentRuns", self.config),
            used=lambda run: self.live.get(run.run_id),
            available=lambda: self.free,
            others=lambda: self.night,
            launched=lambda run: run.run_id not in self.coming,
            clock=lambda: self.wall,
        )

    def ask(self, *names: str, memory: int = 8 * GIB) -> None:
        for name in names:
            self.now += 1
            assert self.queue().add(AgentRun(name, "cloud", memory, self.now))

    def start(self) -> list[str]:
        return [run.run_id for run in self.queue().start(self.launch)]

    def launch(self, run: AgentRun) -> bool:
        assert run.run_id not in self.live, "launched twice"
        self.live[run.run_id] = 0
        return True

    def end(self, name: str) -> None:
        """The run's process is gone; nobody tells the queue."""
        del self.live[name]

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


def test_a_run_whose_starter_dies_before_the_launch_still_waits(box: Box):
    box.limit(1)
    box.ask("a", "b")

    def dies(run: AgentRun) -> bool:
        raise KeyboardInterrupt

    with pytest.raises(KeyboardInterrupt):
        box.queue().start(dies)
    assert box.start() == ["a"]
    assert [run.run_id for run in box.queue().waiting()] == ["b"]


def test_a_run_whose_starter_dies_right_after_the_launch_is_not_launched_again(box: Box):
    box.limit(1)
    box.ask("a", "b")
    box.live["a"] = 0  # launched, but its starter was killed before it wrote that down
    assert box.start() == []
    assert [run.run_id for run in box.queue().waiting()] == ["b"]
    box.end("a")
    assert box.start() == ["b"]


def cut_off(box: Box, *names: str) -> None:
    """The starter records these runs and dies: they are counted, and no unit comes up."""
    box.live.update(dict.fromkeys(names, 0))
    box.coming.update(names)


def given_up(box: Box, *names: str) -> None:
    """Their records have gone stale."""
    for name in names:
        box.end(name)
        box.coming.remove(name)


def test_a_run_that_never_launched_keeps_its_place_when_it_is_asked_for_again(box: Box):
    box.limit(1)
    box.ask("a", "b")
    cut_off(box, "a")
    assert box.start() == [], "its unit may still come up"
    box.ask("a", "b")
    given_up(box, "a")
    assert box.start() == ["a"]
    assert [run.run_id for run in box.queue().waiting()] == ["b"]


def test_runs_that_never_launched_go_back_between_the_runs_they_came_between(box: Box):
    box.limit(2)
    box.ask("silent")
    box.wall += run_queue.STARTER_GONE_S + 1
    box.ask("a", "b", "c")
    cut_off(box, "a", "b")
    assert [
        run.run_id for run in box.queue().start(box.launch, lambda r: r.run_id != "silent")
    ] == []
    given_up(box, "a", "b")
    box.ask("b", "a")
    assert [run.run_id for run in box.queue().waiting()] == ["silent", "a", "b", "c"]


def test_another_starter_does_not_overtake_a_run_that_never_launched(box: Box):
    """It looks after the record went stale and before the run's own starter asks again."""
    box.limit(1)
    box.ask("a")
    cut_off(box, "a")
    assert box.start() == []
    given_up(box, "a")
    box.ask("other")
    mine = lambda run: run.run_id == "other"  # noqa: E731
    assert box.queue().start(box.launch, mine) == []
    assert box.start() == ["a"]
    box.end("a")
    assert [run.run_id for run in box.queue().start(box.launch, mine)] == ["other"]


def test_a_run_that_never_launched_and_is_not_asked_for_again_holds_nobody_up(box: Box):
    box.limit(1)
    box.ask("a")
    cut_off(box, "a")
    assert box.start() == []
    given_up(box, "a")
    box.wall += run_queue.STARTER_GONE_S + 1
    box.ask("other")
    started = box.queue().start(box.launch, lambda run: run.run_id == "other")
    assert [run.run_id for run in started] == ["other"]


def test_a_run_without_a_unit_yet_is_counted_once_and_the_next_one_starts_beside_it(box: Box):
    box.limit(2)
    box.ask("a", "b", "c")
    cut_off(box, "a")
    assert box.start() == ["b"]
    assert len(box.queue().places()) == 2
    assert [run.run_id for run in box.queue().running()] == ["b"]


def test_a_run_whose_unit_came_up_late_does_not_come_back_after_its_end(box: Box):
    box.limit(1)
    box.ask("a", "b")
    cut_off(box, "a")
    assert box.start() == []
    box.ask("a")
    box.coming.clear()
    assert box.start() == []
    assert [run.run_id for run in box.queue().waiting()] == ["b"]
    box.end("a")
    assert box.start() == ["b"]
    assert box.queue().waiting() == []


@pytest.mark.parametrize("seen", [True, False])
def test_a_unit_that_does_not_come_up_is_not_started_twice_in_one_pass_nor_overtaken(
    box: Box, seen: bool
):
    """The start was accepted; the unit is still coming, or has failed already."""
    box.limit(1)
    box.ask("a", "b")
    tried: list[str] = []

    def launch(run: AgentRun) -> bool:
        tried.append(run.run_id)
        box.coming.add(run.run_id)
        if seen:
            box.live[run.run_id] = 0
        return True

    assert [run.run_id for run in box.queue().start(launch)] == ["a"]
    assert tried == ["a"]
    box.live.clear()
    box.coming.clear()
    assert box.start() == ["a"]


def test_a_run_that_was_cut_off_and_is_asked_for_again_is_the_last_in_line_at_once(box: Box):
    box.limit(1)
    box.ask("a", "b")
    assert box.start() == ["a"]
    box.end("a")
    box.ask("a")
    assert [run.run_id for run in box.queue().waiting()] == ["b", "a"]
    assert box.queue().running() == []
    assert box.start() == ["b"]
    box.end("b")
    assert box.start() == ["a"]


def test_a_run_that_ended_at_once_is_not_launched_again(box: Box):
    box.limit(1)
    box.ask("a", "b")
    tried: list[str] = []
    box.queue().start(lambda run: not tried.append(run.run_id))
    assert tried == ["a", "b"]
    assert box.queue().waiting() == []


def test_a_second_starter_waits_while_the_first_one_launches(box: Box):
    box.limit(1)
    box.ask("a", "b")
    second: list[list[str]] = []
    other = Thread(target=lambda: second.append(box.start()))

    def slow(run: AgentRun) -> bool:
        other.start()
        other.join(0.5)
        assert other.is_alive(), "the second starter did not wait for the first one's launch"
        return box.launch(run)

    assert [run.run_id for run in box.queue().start(slow)] == ["a"]
    other.join(30)
    assert second == [[]]
    assert [run.run_id for run in box.queue().waiting()] == ["b"]


def test_a_run_that_cannot_start_leaves_the_queue_and_the_next_one_starts(box: Box):
    box.limit(1)
    box.ask("a", "b")
    started = box.queue().start(lambda run: run.run_id != "a" and box.launch(run))
    assert [run.run_id for run in started] == ["b"]
    assert box.queue().waiting() == []


def test_night_shifts_tasks_count_toward_the_number_and_the_memory(box: Box):
    box.limit(2)
    box.ask("a", "b")
    box.night = [(8 * GIB, 0)]
    assert box.start() == ["a"]
    box.night = []
    box.end("a")
    box.limit(0)
    box.free = 23 * GIB
    box.night = [(8 * GIB, 0)]
    assert box.start() == []
    box.night = [(8 * GIB, 1 * GIB)]
    assert box.start() == ["b"]


def test_what_changes_while_one_run_launches_counts_for_the_next_one(box: Box):
    box.limit(2)
    box.ask("a", "b", "c")

    def beside_night_shift(run: AgentRun) -> bool:
        box.night = [(8 * GIB, 0)]
        return box.launch(run)

    assert [run.run_id for run in box.queue().start(beside_night_shift)] == ["a"]
    box.night = []

    def while_admin_lowers_the_limit(run: AgentRun) -> bool:
        box.limit(1)
        return box.launch(run)

    box.limit(3)
    assert [run.run_id for run in box.queue().start(while_admin_lowers_the_limit)] == ["b"]

    def while_the_memory_fills(run: AgentRun) -> bool:
        box.free = 0
        return box.launch(run)

    box.limit(0)
    box.ask("d")
    assert [run.run_id for run in box.queue().start(while_the_memory_fills)] == ["c"]
    assert [run.run_id for run in box.queue().waiting()] == ["d"]


def test_the_running_night_tasks_are_read_from_the_night_queue(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
):
    monkeypatch.setenv("CODEX_HOME", str(tmp_path))
    folder = NightShiftQueue.night_dir()
    (folder / "tasks").mkdir(parents=True)
    for name, status in (("t1", "running"), ("t2", "queued"), ("t3", "running")):
        (folder / "tasks" / f"{name}.json").write_text(json.dumps({"id": name, "status": status}))
    asked: list[list[str]] = []

    def show(command: list[str], **_: object) -> subprocess.CompletedProcess[str]:
        asked.append(command)
        out = "5368709120\n\n[not set]\n" if "t1" in command[3] else ""
        return subprocess.CompletedProcess(command, 0, out, "")

    monkeypatch.setattr(night_runs.subprocess, "run", show)
    assert night_runs.NightRuns.places() == []  # a record left as running, no night run now
    with NightShiftQueue.runner_lock(folder) as held:
        assert held
        assert night_runs.NightRuns.places() == [(8 * GIB, 5 * GIB), (8 * GIB, 0)]
    scopes = asked[0][3:5]
    for attempt in (None, 2):
        task = NightShiftTaskRun.__new__(NightShiftTaskRun)
        task.task_id, task.attempt = "t1", attempt
        assert any(fnmatch(f"{task.unit_prefix}-7.scope", scope) for scope in scopes)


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
    assert box.start() == ["b", "a"]


def test_a_clock_that_is_set_back_does_not_change_the_order(box: Box):
    box.limit(1)
    box.ask("first")
    assert box.start() == ["first"]
    box.ask("a")
    box.now -= 3600
    box.ask("b")
    assert [run.run_id for run in box.queue().waiting()] == ["a", "b"]
    box.end("first")
    assert box.start() == ["a"]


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
    assert set(row) == {"run_id", "kind", "memory_bytes", "since", "asked"}


RACER = """
import sys
from pathlib import Path
from dreamference.node.agent_runs.agent_run import AgentRun
from dreamference.node.agent_runs.run_queue import AgentRunQueue
name, most = sys.argv[2], 5
marks = Path(sys.argv[1]) / "live"
def used(run):
    return 0 if (marks / run.run_id).exists() else None
def launch(run):
    (marks / run.run_id).touch(exist_ok=False)
    print(run.run_id)
    return True
queue = AgentRunQueue(Path(sys.argv[1]), lambda: most, used, lambda: 2**60, lambda: [])
for n in range(20):
    assert queue.add(AgentRun(f"{name}-{n}", "cloud", 1, float(n)))
    queue.start(launch)
"""


def test_starters_in_several_processes_share_one_cap(tmp_path: Path):
    (tmp_path / "runs" / "live").mkdir(parents=True)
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
    queue = AgentRunQueue(tmp_path / "runs", lambda: 5, lambda run: 0, lambda: 2**60, list)
    assert len(queue.waiting()) == 55


def test_the_free_memory_comes_from_the_same_reading_as_night_shifts(
    monkeypatch: pytest.MonkeyPatch,
):
    monkeypatch.setattr(NightShiftHost, "mem_available_bytes", classmethod(lambda cls: 7))
    assert RunMemory.available() == 7
    monkeypatch.setattr(NightShiftHost, "mem_available_bytes", classmethod(lambda cls: 0))
    assert RunMemory.available() == 0  # measured, not unknown: nothing starts
    assert not RunMemory.fits(GIB, RunMemory.available(), [])

    def no_proc(cls: type) -> int:
        raise FileNotFoundError("/proc/meminfo")

    monkeypatch.setattr(NightShiftHost, "mem_available_bytes", classmethod(no_proc))
    assert RunMemory.available() is None
