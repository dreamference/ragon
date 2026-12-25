"""The seams between the queue of agent runs (#1120) and the claims of cloud tasks (#1337).

The gate keeps the tasks and the consumer's own sender is used, so that a report nobody should have
made shows in the task. The units are faked; the worker is the job unit's own entry point.
"""

import asyncio
import contextlib
import errno
import inspect
import json
import os
import stat
import subprocess
import sys
import threading
import time
from collections.abc import Callable, Iterator
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from types import SimpleNamespace

import pytest
from test_agent_runs_cloud import DONE, SECRET, Pair, Primary, placed, records_go_stale, shown
from test_cloud_task_endings import unreadable

from dreamference.admin.jobs import AdminJobs
from dreamference.admin.runner import AdminRunner
from dreamference.night_shift.night_shift_host import NightShiftHost
from dreamference.night_shift.night_shift_runner import NightShiftRunner
from dreamference.night_shift.night_shift_settings import NightShiftSettings
from dreamference.node.agent_runs import live_runs, run_queue
from dreamference.node.agent_runs.agent_run import AgentRun
from dreamference.node.agent_runs.live_runs import AUTOMATION
from dreamference.node.agent_runs.primary_runs import RUN_MEMORY, PrimaryRuns
from dreamference.node.agent_runs.run_queue import STARTER_GONE_S, STATE_FILE
from dreamference.node.node_job import MEMORY_RESERVE
from dreamference.remote import cloud_job_consumer as cjc
from dreamference.remote.cloud_job_consumer import CloudJobConsumer
from dreamference.remote.cloud_task_claims import TaskClaims
from dreamference.remote.cloud_task_storage import DISK_FULL
from dreamference.vllm_server import model_gate_cloud as mgc
from dreamference.vllm_server.model_gate_cloud import CloudTasks

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the spool needs POSIX folders")
asks_for_the_image = pytest.mark.skipif(
    not sys.platform.startswith("linux"),
    reason="only Linux asks for a task's image before its turn",
)


class Killed(BaseException):
    """The process ends here."""


class Worker:
    """Stands in for `NodeJob`: makes the task's folder, then ends as the test says."""

    def __init__(self, folder: Path, ran: list[str], *, dies: bool) -> None:
        self.folder, self.ran, self.dies = folder, ran, dies

    def run(self, job: dict, send) -> None:
        folder = self.folder / job["task_id"]
        self.folder.mkdir(mode=0o700, exist_ok=True)
        folder.mkdir()
        self.ran.append(job["task_id"])
        if self.dies:
            raise Killed
        if send(DONE):
            folder.rmdir()


class Line:
    """A primary with room for one run, and tasks that its gate keeps."""

    def __init__(self, box: Primary) -> None:
        self.box, self.now, self.ran = box, mgc.time.time(), []
        self.gate = CloudTasks(str(box.state), clock=lambda: self.now)
        self.claims = TaskClaims(box.state)
        box.limit(1)

    def ask(self, *names: str) -> None:
        for name in names:
            placed(self.gate, name, mgc.LOCAL_NODE, self.now)
            self.box.ask(name)

    def tick(self) -> int:
        consumer = CloudJobConsumer(self.box.state, admin_bin="/bin/true", clock=lambda: self.now)
        return consumer.tick()["started"]

    def killed(self, monkeypatch: pytest.MonkeyPatch, owner: object, name: str) -> None:
        """One pass in which the consumer is killed when it calls `name`."""

        def dies(*_args: object, **_kwargs: object) -> None:
            raise Killed

        with monkeypatch.context() as patch:
            patch.setattr(owner, name, dies)
            with pytest.raises(Killed):
                self.tick()

    def work(self, name: str, *, dies: bool = False) -> None:
        """The task's unit runs its worker, which finishes or is killed."""
        job = next(r["id"] for r in AdminJobs.records() if self.is_open(r, name))
        cjc.set_unit_seams(lambda _state, jobs: Worker(jobs, self.ran, dies=dies))
        try:
            AdminRunner.execute_job(job)
        except Killed:
            assert dies
        finally:
            cjc.set_unit_seams()
            if job in self.box.active:
                self.box.active.remove(job)

    @staticmethod
    def is_open(record: dict, name: str) -> bool:
        return record["inputs"]["task_id"] == name and record["state"] == "queued"

    def claimed(self) -> list[str]:
        return sorted(claim.task_id for claim in self.claims.all())

    def status(self, name: str) -> str:
        self.gate.take_local_reports({mgc.LOCAL_NODE})
        return shown(self.gate, name)

    def error(self, name: str) -> str:
        return self.gate.load()["tasks"][name]["error"]


@pytest.fixture
def line(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Line:
    return Line(Primary(tmp_path, monkeypatch))


def run_out(line: Line, *names: str) -> None:
    """Each task in turn starts, runs and is shown as completed."""
    for name in names:
        line.tick()
        assert line.box.running() == [name]
        assert line.status(name) == mgc.RUNNING, "it was reported as ended before it began"
        line.work(name)
        assert line.status(name) == mgc.COMPLETED


@pytest.mark.parametrize("at", ["before the claim", "in the claim", "after the claim"])
def test_a_crash_between_the_place_and_the_unit_costs_neither_the_task_nor_its_place(
    line: Line, monkeypatch: pytest.MonkeyPatch, at: str
):
    """The record holds the place; the claim follows, then the unit."""
    line.ask("a", "b")
    where = {
        "before the claim": (TaskClaims, "write"),
        "in the claim": (TaskClaims, "_reserve"),
        "after the claim": (AdminJobs, "install_unit"),
    }
    line.killed(monkeypatch, *where[at])
    assert line.claimed() == ([] if at == "before the claim" else ["a"])
    assert line.box.file("a").exists()
    assert line.tick() == 0 and line.box.launched == [], "the unit may still come up"
    records_go_stale(monkeypatch)
    for name in ("a", "b"):
        assert line.status(name) == mgc.RUNNING, "nobody ended it"
    run_out(line, "a", "b")
    assert line.ran == ["a", "b"] and line.claimed() == []


def test_a_crash_after_the_start_is_noted_and_before_the_place_costs_nothing(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    line.ask("a", "b")
    line.killed(monkeypatch, AdminJobs, "create")
    assert line.gate.start_noted("a") and line.claimed() == []
    run_out(line, "a", "b")


def test_a_unit_that_never_comes_up_is_tried_again_and_leaves_one_claim(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    line.ask("a", "b")
    line.box.lost = True
    line.tick()
    assert line.claimed() == ["a"]
    line.box.lost = False
    records_go_stale(monkeypatch)
    run_out(line, "a", "b")
    assert line.box.launched == ["a", "a", "b"]


def test_a_worker_that_died_before_any_consumer_saw_it_ends_its_task_once(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    """The consumer dies right after the start; the worker begins, and dies too."""
    line.ask("a", "b")
    line.box.dies = True
    with pytest.raises(KeyboardInterrupt):
        line.tick()
    line.box.dies = False
    assert line.box.file("a").exists()
    line.work("a", dies=True)
    assert not line.box.file("a").exists(), "the worker takes its job first"
    records_go_stale(monkeypatch)
    line.tick()
    assert line.status("a") == mgc.FAILED and line.error("a") == cjc.WORKER_DIED
    assert not (line.box.state / cjc.SPACES_DIR / "a").exists() and "a" not in line.claimed()
    run_out(line, "b")
    assert line.box.launched == ["a", "b"] and line.ran == ["a", "b"], "a was not started again"


def test_the_hour_of_a_task_whose_consumer_died_begins_with_its_worker(line: Line):
    line.ask("a")
    line.box.dies = True
    with pytest.raises(KeyboardInterrupt):
        line.tick()
    cjc._take_job(line.box.state, "a")
    assert not line.box.file("a").exists() and line.gate.start_noted("a")
    line.now += mgc.JOB_LIMIT_S - 60
    assert shown(line.gate, "a") == mgc.RUNNING
    line.now += 120
    assert shown(line.gate, "a") == mgc.FAILED and "in time" in line.error("a")


def test_a_worker_that_cannot_take_its_job_out_of_the_spool_does_not_run(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    line.ask("a")
    line.box.dies = True
    with pytest.raises(KeyboardInterrupt):
        line.tick()
    line.box.dies = False
    real = os.unlink

    def refuse(path: object, *given: object, **named: object) -> None:
        if path == "a.json":
            raise OSError(errno.EROFS, "x")
        real(path, *given, **named)

    with monkeypatch.context() as patch:
        patch.setattr(os, "unlink", refuse)
        line.work("a")
    assert line.ran == []
    line.tick()
    assert line.status("a") == mgc.FAILED and line.error("a") == cjc.NO_UNIT
    assert not line.box.file("a").exists() and line.claimed() == []


def test_recover_leaves_the_waiting_line_alone_when_it_ends_a_dead_task(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    line.ask("a", "b", "c")
    line.tick()
    assert line.claimed() == ["a"], "a task in line has no claim and keeps no room"
    line.work("a", dies=True)
    records_go_stale(monkeypatch)
    line.tick()
    assert line.status("a") == mgc.FAILED and line.claimed() == ["b"]
    assert [line.status(name) for name in ("b", "c")] == [mgc.RUNNING, mgc.RUNNING]
    run_out(line, "b", "c")
    assert line.ran == ["a", "b", "c"]


def test_a_result_that_cannot_be_stored_yet_holds_up_neither_the_next_task_nor_itself(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    line.ask("a", "b")
    line.tick()
    with monkeypatch.context() as patch:
        patch.setattr(cjc, "HANDOVER_LIMIT_S", 0.0)
        patch.setattr(cjc, "persist_report", lambda *_a, **_k: False)
        line.work("a")
        assert line.claims.has_result("a")
        line.tick()
        assert line.box.running() == ["b"], "a's place is free"
        line.now += 2 * mgc.WAIT_LIMIT_S
        assert line.status("a") == mgc.RUNNING, "its result is there: no clock ends it"
    line.tick()
    assert line.status("a") == mgc.COMPLETED and line.box.launched == ["a", "b"]


@pytest.mark.parametrize("begun", [False, True])
def test_a_task_that_waited_longer_than_its_day_ends_once(
    line: Line, monkeypatch: pytest.MonkeyPatch, begun: bool
):
    """In line all day, or counted at the end of it with a unit that never came up."""
    line.ask("a", "b")
    if begun:
        line.now += mgc.WAIT_LIMIT_S - 60
        line.killed(monkeypatch, AdminJobs, "install_unit")
        assert line.claimed() == ["a"]
        line.now += mgc.JOB_LIMIT_S  # no longer than the claim of a start keeps the end off
    else:
        line.box.free = 0
        line.tick()
        line.now += mgc.WAIT_LIMIT_S
    assert line.status("a") == mgc.FAILED and line.error("a") == mgc.NO_PLACE
    records_go_stale(monkeypatch)
    for _ in range(2):
        line.tick()
        assert line.status("a") == mgc.FAILED and line.error("a") == mgc.NO_PLACE
    assert not line.box.file("a").exists() and line.claimed() == []
    assert line.box.launched == [] and PrimaryRuns.queue().waiting() == []


def test_a_task_that_ended_unseen_does_not_hold_up_an_automation(line: Line):
    line.ask("a")
    line.box.dies = True
    with pytest.raises(KeyboardInterrupt):
        line.tick()
    line.box.dies = False
    line.work("a")
    assert [run.run_id for run in PrimaryRuns.queue().waiting()] == ["a"]
    line.tick()
    queue = PrimaryRuns.queue()
    assert queue.add(AgentRun("auto", AUTOMATION, RUN_MEMORY, 1.0))
    started = queue.start(lambda _run: True, mine=lambda run: run.run_id == "auto")
    assert [run.run_id for run in started] == ["auto"]
    assert line.status("a") == mgc.COMPLETED


def test_a_refused_unit_is_reported_once_also_when_the_consumer_dies_before_it_says_so(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    line.ask("a", "b")

    def refused(*_args: object) -> bool:
        raise OSError("no unit")

    with monkeypatch.context() as patch:
        patch.setattr(AdminJobs, "install_unit", refused)
        line.killed(monkeypatch, CloudJobConsumer, "_refuse")
    assert line.claimed() == ["a"] and line.box.file("a").exists()
    line.tick()
    assert line.status("a") == mgc.FAILED and line.error("a") == cjc.NO_UNIT
    assert line.claimed() == ["b"] and line.box.launched == ["b"]


def test_a_task_whose_claim_failed_waits_again_also_when_the_consumer_dies_before_it_drops_it(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    """Its record has failed, as a refused unit's has, but no unit was ever asked for (#1510)."""
    line.ask("a", "b")

    def fails(*_args: object) -> None:
        raise OSError(errno.EIO, "x")

    with monkeypatch.context() as patch:
        patch.setattr(TaskClaims, "_reserve", fails)
        line.killed(monkeypatch, TaskClaims, "drop")
    assert line.claimed() == ["a"] and line.box.file("a").exists() and line.box.launched == []
    assert [record["state"] for record in AdminJobs.records()] == ["failed"]
    run_out(line, "a", "b")
    assert line.ran == line.box.launched == ["a", "b"] and line.claimed() == []


@pytest.mark.parametrize("full", [False, True])
def test_a_claim_that_cannot_be_written(line: Line, monkeypatch: pytest.MonkeyPatch, full: bool):
    """A full disk is said at once, as before the queue; after any other error the task waits."""
    line.ask("a", "b")

    def fails(*_args: object) -> None:
        raise OSError(errno.ENOSPC if full else errno.EIO, "x")

    with monkeypatch.context() as patch:
        patch.setattr(TaskClaims, "_reserve", fails)
        for _ in range(2):
            assert line.tick() == 0
            assert line.claimed() == [] and line.box.launched == []
    if full:
        assert line.status("a") == mgc.FAILED and line.error("a") == DISK_FULL
    else:
        run_out(line, "a", "b")


@asks_for_the_image
def test_a_missing_image_ends_a_task_only_when_its_turn_comes(line: Line):
    line.ask("a", "b")
    line.tick()
    line.box.problem = "The task image is not built."
    line.tick()
    assert line.box.file("b").exists() and line.status("b") == mgc.RUNNING
    line.work("a")
    line.tick()
    assert line.status("b") == mgc.FAILED and "image is not built" in line.error("b")
    assert not line.box.file("b").exists() and PrimaryRuns.queue().waiting() == []


def test_a_result_that_waits_is_not_ended_by_the_hour_under_the_one_rule(line: Line):
    line.ask("a")
    line.tick()
    cjc._take_job(line.box.state, "a")
    line.now += mgc.JOB_LIMIT_S + 1
    folder = line.box.state / mgc.LOCAL_CLAIMS_DIR
    held = folder / ("a" + mgc.HELD_RESULT)
    held.write_text(json.dumps({"task_id": "a", "secret": SECRET}))
    assert shown(line.gate, "a") == mgc.RUNNING
    held.unlink()
    assert shown(line.gate, "a") == mgc.FAILED


@pytest.mark.parametrize("claimed", [True, False])
def test_a_worker_that_an_older_version_started_counts_until_it_ends(line: Line, claimed: bool):
    """It left the spool before its unit started, and the queue has never heard of it (#1511)."""
    line.ask("a")
    line.tick()
    cjc._take_job(line.box.state, "a")
    (PrimaryRuns.folder() / STATE_FILE).unlink()
    if not claimed:  # a version from before the claims
        line.claims.drop("a")
    assert line.box.running() == ["a"] and not line.box.file("a").exists()
    line.ask("b")
    for _ in range(2):
        assert line.tick() == 0
        assert line.box.running() == ["a"], "b waits for a's place"
    line.work("a")
    run_out(line, "b")
    assert line.box.launched == ["a", "b"]


@pytest.mark.parametrize("enabled", [True, False])
def test_an_older_versions_worker_counts_for_an_automation_while_no_task_waits(
    line: Line, enabled: bool
):
    """Also when cloud tasks were turned off meanwhile; its end leaves nobody in the line."""
    line.ask("a")
    line.tick()
    cjc._take_job(line.box.state, "a")
    (PrimaryRuns.folder() / STATE_FILE).unlink()
    (line.box.state / mgc.CLOUD_FILE).write_text(json.dumps({"enabled": enabled}))
    assert line.tick() == 0

    def automation() -> list[str]:
        queue = PrimaryRuns.queue()
        assert queue.add(AgentRun("auto", AUTOMATION, RUN_MEMORY, 1.0))
        started = queue.start(lambda _run: True, mine=lambda run: run.run_id == "auto")
        return [run.run_id for run in started]

    assert automation() == []
    line.work("a")
    assert automation() == ["auto"]


def asks_for_an_automation() -> list[str]:
    """The run ids that start when an automation asks for its place."""
    queue = PrimaryRuns.queue()
    queue.add(AgentRun("auto", AUTOMATION, RUN_MEMORY, 1.0))
    started = queue.start(lambda _run: True, mine=lambda run: run.run_id == "auto")
    return [run.run_id for run in started]


def waiting() -> list[str]:
    return [run.run_id for run in PrimaryRuns.queue().waiting()]


def breaks(line: Line, *names: str) -> None:
    """The unit of the first task is taken by systemd and fails before its worker runs."""
    line.ask(*names)
    line.box.broken = True
    line.tick()
    line.box.broken = False
    assert line.box.launched == [names[0]] and line.status(names[0]) == mgc.RUNNING


@pytest.mark.parametrize("seen", ["by the consumer", "by another process", "without its claim"])
def test_a_unit_that_was_taken_and_failed_before_its_worker_ends_the_task_once(
    line: Line, seen: str
):
    """#1542: whoever settles its record first, and whether or not its claim is left."""
    breaks(line, "a", "b")
    if seen != "by the consumer":
        AdminJobs.mark_interrupted()
    if seen == "without its claim":
        line.claims.drop("a")
    line.tick()
    assert line.status("a") == mgc.FAILED and line.error("a") == cjc.NO_UNIT
    assert not line.box.file("a").exists() and line.claimed() == ["b"]
    run_out(line, "b")
    assert line.box.launched == ["a", "b"]


def test_a_failed_unit_is_not_started_again_while_that_cannot_be_reported(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    breaks(line, "a")
    with monkeypatch.context() as patch:
        patch.setattr(cjc, "_keep_and_send", lambda *_a: (False, 0))
        for _ in range(2):
            line.tick()
            assert line.box.launched == ["a"] and line.box.file("a").exists()
    line.tick()
    assert line.status("a") == mgc.FAILED and line.box.launched == ["a"]


def test_a_unit_nobody_can_ask_about_is_neither_ended_nor_started_again(line: Line):
    breaks(line, "a")
    AdminJobs.mark_interrupted()
    real = line.box.systemctl
    line.box.systemctl = lambda asked: subprocess.CompletedProcess(asked, 1, "", "no answer")
    line.tick()
    line.box.systemctl = real
    assert line.status("a") == mgc.RUNNING and line.box.launched == ["a"]
    line.tick()
    assert line.status("a") == mgc.FAILED and line.box.launched == ["a"]


@asks_for_the_image
def test_a_refused_task_that_stays_in_the_spool_is_not_started_after_its_report(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    line.ask("a", "b")
    line.box.problem = "The task image is not built."
    with monkeypatch.context() as patch:
        patch.setattr(cjc, "unlink_at", lambda *_a: None)
        line.tick()
    line.box.problem = None
    assert line.box.file("a").exists()
    line.tick()
    assert "a" not in line.box.launched
    assert line.status("a") == mgc.FAILED and not line.box.file("a").exists()


@pytest.mark.parametrize("how", ["open", "read"])
def test_a_job_that_cannot_be_read_once_keeps_its_file_and_its_place(
    line: Line, monkeypatch: pytest.MonkeyPatch, how: str
):
    """#1539, #1517."""
    line.ask("c")
    line.tick()
    line.ask("a", "b")
    line.tick()
    line.work("c")
    with monkeypatch.context() as patch:
        unreadable(patch, "a.json", how)
        line.tick()
    assert line.box.file("a").exists() and waiting() == ["a", "b"]
    assert line.box.launched == ["c"], "b does not overtake it"
    run_out(line, "a", "b")


def test_a_job_that_cannot_be_read_when_it_comes_does_not_lose_its_turn(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    line.ask("a", "b")
    with monkeypatch.context() as patch:
        unreadable(patch, "a.json", "open")
        line.tick()
    run_out(line, "a", "b")


def test_a_job_that_can_never_be_read_does_not_hold_up_the_others(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    line.ask("a", "b")
    unreadable(monkeypatch, "a.json", "open")
    line.tick()
    later = mgc.time.time() + STARTER_GONE_S + 1
    monkeypatch.setattr(PrimaryRuns, "clock", staticmethod(lambda: later))
    line.tick()
    assert line.box.running() == ["b"]
    assert line.box.file("a").exists() and line.status("a") == mgc.RUNNING


@pytest.mark.parametrize("claimed", [False, True])
def test_a_spool_entry_that_cannot_be_looked_at_once_costs_the_task_nothing(
    line: Line, monkeypatch: pytest.MonkeyPatch, claimed: bool
):
    line.ask("a", "b")
    if claimed:  # counted, and its unit never came up
        line.box.lost = True
        line.tick()
        line.box.lost = False
        records_go_stale(monkeypatch)
        line.box.launched.clear()
    else:
        line.box.free = 0
        line.tick()
        line.box.free = 1 << 50
    real = os.stat

    def fails(path: object, *given: object, **named: object) -> os.stat_result:
        if str(path).endswith("a.json"):
            raise OSError(errno.EIO, "x")
        return real(path, *given, **named)

    with monkeypatch.context() as patch:
        patch.setattr(os, "stat", fails)
        line.tick()
    assert line.box.launched == [] and waiting() == ["a", "b"]
    run_out(line, "a", "b")


@pytest.mark.parametrize("claimed", [True, False])
def test_an_older_versions_worker_counts_before_the_consumers_first_pass(line: Line, claimed: bool):
    """#1511, #1547: an automation asks, or Night Shift looks, right after the update."""
    line.ask("a")
    line.tick()
    cjc._take_job(line.box.state, "a")
    (PrimaryRuns.folder() / STATE_FILE).unlink()
    if not claimed:
        line.claims.drop("a")
    assert PrimaryRuns.queue().places() == [(RUN_MEMORY, 0)]
    assert asks_for_an_automation() == []
    assert len(PrimaryRuns.queue().places()) == 1, "counted once"
    line.work("a")
    assert PrimaryRuns.queue().places() == []
    assert asks_for_an_automation() == ["auto"]


def test_a_full_line_hides_no_run_that_runs(line: Line, monkeypatch: pytest.MonkeyPatch):
    """#1549."""
    line.ask("a")
    line.tick()
    cjc._take_job(line.box.state, "a")
    (PrimaryRuns.folder() / STATE_FILE).unlink()
    monkeypatch.setattr(run_queue, "MOST_WAITING", 1)
    PrimaryRuns.queue().add(AgentRun("auto", AUTOMATION, RUN_MEMORY, 1.0))
    line.tick()
    assert asks_for_an_automation() == []
    line.work("a")
    assert asks_for_an_automation() == ["auto"]


@pytest.mark.parametrize(
    "command",
    [["/opt/x/ragon-automation-run-one"], ["/opt/x/ragon", "automations", "run-one"]],
)
def test_an_automation_that_no_queue_knows_counts_while_its_runner_lives(
    line: Line, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, command: list[str]
):
    """An older version's scheduler started it and told nobody."""
    process = tmp_path / "proc" / "123" / "cmdline"
    process.parent.mkdir(parents=True)
    process.write_bytes("\0".join([*command, "run-1", ""]).encode())
    monkeypatch.setattr(live_runs, "PROC", tmp_path / "proc")
    line.box.runners.append("run-1")
    line.ask("a")
    assert line.tick() == 0 and line.box.launched == []
    assert len(PrimaryRuns.queue().places()) == 1
    process.unlink()
    assert line.tick() == 1


@pytest.mark.parametrize("up", [True, False])
@pytest.mark.parametrize("how", ["open", "read"])
def test_a_job_record_that_cannot_be_read_once_does_not_end_or_double_its_task(
    line: Line, monkeypatch: pytest.MonkeyPatch, how: str, up: bool
):
    """Its worker runs, or its unit was asked for and may still come up."""
    line.box.lost = not up
    line.ask("a", "b")
    line.tick()
    real = Path.read_text

    def fails(path: Path, *given: object, **named: object) -> str:
        if path.name == "record.json":
            raise OSError(errno.EIO, "x")
        return real(path, *given, **named)

    with monkeypatch.context() as patch:
        unreadable(patch, "record.json", how)
        patch.setattr(Path, "read_text", fails)  # what `AdminJobs` uses where `os.open` is patched
        if up:
            assert len(PrimaryRuns.queue().places()) == 1
            assert asks_for_an_automation() == []
            PrimaryRuns.queue().remove("auto")
        line.tick()
    assert line.box.launched == ["a"] and line.claimed() == ["a"]
    assert line.status("a") == mgc.RUNNING and line.box.file("b").exists()
    if not up:
        line.box.lost = False
        line.box.active.append(AdminJobs.records()[0]["id"])
    line.work("a")
    run_out(line, "b")


def test_a_line_that_cannot_be_read_once_is_not_written_over(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    line.ask("a")
    line.tick()
    assert asks_for_an_automation() == []
    line.ask("b")
    line.tick()
    assert waiting() == ["a", "auto", "b"]
    real = Path.read_text

    def fails(path: Path, *given: object, **named: object) -> str:
        if path.name == STATE_FILE:
            raise OSError(errno.EIO, "x")
        return real(path, *given, **named)

    with monkeypatch.context() as patch:
        patch.setattr(Path, "read_text", fails)
        assert len(PrimaryRuns.queue().places()) == 1, "a runs, whatever the state says"
        with contextlib.suppress(OSError):
            line.tick()
    assert waiting() == ["a", "auto", "b"] and line.box.launched == ["a"]


def test_a_job_store_that_cannot_be_listed_lets_nothing_start(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    line.ask("a", "b")
    line.tick()
    real_iterdir, real_listdir = Path.iterdir, os.listdir

    def fails(real, path, *given):
        if not isinstance(path, int) and Path(path) != AdminJobs.jobs_dir():
            return real(path, *given)
        raise OSError(errno.EIO, "x")

    with monkeypatch.context() as patch:
        patch.setattr(Path, "iterdir", lambda path: fails(real_iterdir, path))
        patch.setattr(os, "listdir", lambda path=".": fails(real_listdir, path))
        with pytest.raises(OSError):
            PrimaryRuns.queue().places()
        with contextlib.suppress(OSError):
            assert asks_for_an_automation() == []
        with contextlib.suppress(OSError):
            line.tick()
    assert line.box.launched == ["a"] and line.status("a") == mgc.RUNNING


def no_stat_of(patch: pytest.MonkeyPatch, *names: str) -> None:
    real = os.stat

    def fails(path: object, *given: object, **named: object) -> os.stat_result:
        if path in names:
            raise OSError(errno.EIO, "x")
        return real(path, *given, **named)

    patch.setattr(os, "stat", fails)


def later(monkeypatch: pytest.MonkeyPatch, seconds: float) -> None:
    at = mgc.time.time() + seconds
    monkeypatch.setattr(PrimaryRuns, "clock", staticmethod(lambda: at))


@pytest.mark.parametrize("unread", ["a", "b", "c"])
def test_a_job_whose_time_cannot_be_read_at_first_neither_passes_nor_is_passed(
    line: Line, monkeypatch: pytest.MonkeyPatch, unread: str
):
    """#1573: whichever of the new ones it is; an automation that asks meanwhile comes after them."""
    line.ask("c", "a", "b")
    with monkeypatch.context() as patch:
        no_stat_of(patch, f"{unread}.json")
        line.tick()
        assert line.box.launched == [], "nobody can say who came first"
        assert asks_for_an_automation() == []
    line.ask("a0")
    line.tick()
    assert waiting() == ["c", "a", "b", "auto", "a0"]
    PrimaryRuns.queue().remove("auto")
    run_out(line, "c", "a", "b", "a0")


def test_a_job_that_waited_before_is_not_held_up_by_a_new_one_without_a_time(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    line.ask("c")
    line.tick()
    line.ask("a")
    line.tick()
    line.work("c")
    line.ask("b")
    no_stat_of(monkeypatch, "b.json")
    line.tick()
    assert line.box.running() == ["a"]


def test_a_job_whose_time_can_never_be_read_does_not_hold_up_the_others(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    line.ask("c", "a", "b")
    with monkeypatch.context() as patch:
        no_stat_of(patch, "c.json")
        line.tick()
        later(monkeypatch, STARTER_GONE_S + 1)
        run_out(line, "a", "b")
        assert line.box.file("c").exists()
    run_out(line, "c")


@pytest.mark.parametrize("worker", ["not begun", "has the record"])
def test_a_restart_before_the_worker_has_its_job_starts_it_again_in_its_turn(
    line: Line, monkeypatch: pytest.MonkeyPatch, worker: str
):
    """#1575: the consumer saw the unit come up, and then the machine restarted."""
    line.ask("a", "b")
    line.tick()
    line.tick()
    assert line.box.running() == ["a"]
    if worker == "has the record":
        with monkeypatch.context() as patch:

            def dies(*_args: object) -> None:
                raise Killed

            patch.setattr(cjc, "_take_job", dies)
            with pytest.raises(Killed):
                AdminRunner.execute_job(AdminJobs.records()[0]["id"])
    line.tick()
    assert line.box.launched == ["a"] and line.box.file("a").exists()
    line.box.active.clear()  # the machine restarts
    line.tick()
    records_go_stale(monkeypatch)
    run_out(line, "a", "b")
    assert line.ran == ["a", "b"] and line.box.launched == ["a", "a", "b"]


def test_a_worker_that_has_its_job_is_not_started_again_after_a_restart(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    line.ask("a", "b")
    line.tick()
    line.work("a", dies=True)
    line.tick()
    assert line.status("a") == mgc.FAILED and line.error("a") == cjc.WORKER_DIED
    run_out(line, "b")
    assert line.box.launched == ["a", "b"]


def test_a_job_store_that_cannot_be_listed_lets_no_night_task_start(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    """#1579: a worker from before the update runs, and no queue knows it."""
    line.ask("a")
    line.tick()
    (PrimaryRuns.folder() / STATE_FILE).unlink()
    room = MEMORY_RESERVE + RUN_MEMORY
    monkeypatch.setattr(NightShiftHost, "metrics", lambda *_a, **_k: {"running": 0.0})
    monkeypatch.setattr(NightShiftHost, "mem_available_bytes", lambda: room)
    monkeypatch.setattr(NightShiftHost, "interactive_ragon_pids", lambda _bin: [])

    def blocked() -> str | None:
        settings = NightShiftSettings({"task_memory": str(RUN_MEMORY)})
        return NightShiftRunner.start_blocker("http://x", "ragon", [], settings)

    assert "GiB is free" in (blocked() or "")
    real = Path.iterdir

    def fails(path: Path):
        if path == AdminJobs.jobs_dir():
            raise OSError(errno.EIO, "x")
        return real(path)

    with monkeypatch.context() as patch:
        patch.setattr(Path, "iterdir", fails)
        assert blocked() is not None
    line.work("a")
    assert blocked() is None


def no_record(patch: pytest.MonkeyPatch) -> None:
    """No job record can be read, by either reader."""
    unreadable(patch, "record.json", "open")
    real = Path.read_text

    def fails(path: Path, *given: object, **named: object) -> str:
        if path.name == "record.json":
            raise OSError(errno.EIO, "x")
        return real(path, *given, **named)

    patch.setattr(Path, "read_text", fails)


def test_an_accepted_start_keeps_its_place_while_its_record_cannot_be_read(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    """#1580: longer than a starter may be silent."""
    line.box.lost = True
    line.ask("a", "b")
    line.tick()
    line.box.lost = False
    with monkeypatch.context() as patch:
        no_record(patch)
        line.tick()
        later(monkeypatch, STARTER_GONE_S + 1)
        line.tick()
        assert line.box.launched == ["a"] and len(PrimaryRuns.queue().places()) == 1
        assert asks_for_an_automation() == []
        PrimaryRuns.queue().remove("auto")
    line.box.active.append(AdminJobs.records()[0]["id"])
    run_out(line, "a", "b")
    assert line.box.launched == ["a", "b"]


@pytest.mark.parametrize("queued", [True, False])
def test_an_unreadable_start_gives_its_place_back_once_its_unit_is_gone(
    line: Line, monkeypatch: pytest.MonkeyPatch, queued: bool
):
    """However long the service manager still has the start to do, and no longer."""
    line.box.lost = True
    line.ask("a", "b")
    line.tick()
    line.box.lost = False
    real, pending = line.box.systemctl, [queued]

    def systemctl(asked: list[str]) -> subprocess.CompletedProcess[str]:
        if asked[:3] == ["show", "-p", "Job"]:
            return subprocess.CompletedProcess(asked, 0, "17\n" if pending[0] else "\n", "")
        return real(asked)

    line.box.systemctl = systemctl
    no_record(monkeypatch)
    records_go_stale(monkeypatch)
    later(monkeypatch, STARTER_GONE_S + 1)
    if queued:
        line.tick()
        assert line.box.launched == ["a"]
        pending[0] = False
    monkeypatch.setattr(line.box, "task", lambda _job: "")  # it reads the record
    line.tick()
    assert len(line.box.launched) == 2 and line.box.file("a").exists()


def test_a_start_whose_claim_and_record_cannot_be_read_is_not_made_twice(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    line.box.limit(2)
    line.box.lost = True
    line.ask("a")
    line.tick()
    with monkeypatch.context() as patch:
        no_record(patch)
        patch.setattr(TaskClaims, "all", lambda _claims: [])  # it leaves out what it cannot read
        line.tick()
    assert len(AdminJobs.records()) == 1 and line.box.launched == ["a"]


@pytest.mark.parametrize(
    ("code", "text", "starts"),
    [
        (1, "", False),  # the service manager cannot be asked
        (0, "no number", False),
        (0, "\n", True),
        (0, "0\n", True),
        (3, "inactive", True),  # macOS and Windows: no start waits there
    ],
)
def test_only_a_clear_answer_that_no_start_waits_frees_an_unreadable_jobs_place(
    line: Line, monkeypatch: pytest.MonkeyPatch, code: int, text: str, starts: bool
):
    """#1580: a query that fails says nothing of the start."""
    line.box.lost = True
    line.ask("a", "b")
    line.tick()
    line.box.lost = False
    real = line.box.systemctl

    def systemctl(asked: list[str]) -> subprocess.CompletedProcess[str]:
        if asked[:3] == ["show", "-p", "Job"]:
            return subprocess.CompletedProcess(asked, code, text, "")
        return real(asked)

    line.box.systemctl = systemctl
    no_record(monkeypatch)
    records_go_stale(monkeypatch)
    later(monkeypatch, STARTER_GONE_S + 1)
    monkeypatch.setattr(line.box, "task", lambda _job: "")  # it reads the record
    line.tick()
    assert len(line.box.launched) == 1 + starts


@pytest.mark.parametrize("waited", [0.0, mgc.WAIT_LIMIT_S - 600])
def test_a_unit_that_never_takes_its_job_ends_its_task_once_at_its_hour(
    line: Line, monkeypatch: pytest.MonkeyPatch, waited: float
):
    """#1597: early in the task's day and at its end; no pass begins the hour again."""
    line.ask("a")
    line.now += waited
    line.tick()
    for _ in range(5):
        line.now += mgc.JOB_LIMIT_S / 6
        line.tick()
        assert line.status("a") == mgc.RUNNING and line.box.running() == ["a"]
    line.now += mgc.JOB_LIMIT_S / 6
    line.tick()
    assert line.status("a") == mgc.FAILED and line.error("a") == mgc.NO_WORKER
    assert "a" not in line.box.running() and not line.box.file("a").exists()
    line.ask("b")
    records_go_stale(monkeypatch)  # its record is as old as its hour
    line.tick()
    assert line.claimed() == ["b"] and line.error("a") == mgc.NO_WORKER
    assert line.box.launched == ["a", "b"]


def test_a_unit_whose_task_the_gate_ended_first_is_stopped_before_its_job_goes(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    """#1597: no pass ran for a while. A worker that finds no job would run the ended task."""
    line.ask("a")
    line.tick()
    line.now += mgc.WAIT_LIMIT_S
    assert line.status("a") == mgc.FAILED and line.error("a") == mgc.NO_WORKER
    real = line.box.systemctl
    refused = subprocess.CompletedProcess([], 1, "", "no answer")
    with monkeypatch.context() as patch:
        patch.setattr(
            line.box, "systemctl", lambda asked: refused if asked[0] == "stop" else real(asked)
        )
        line.tick()
        assert line.box.running() == ["a"] and ended_file(line, "a").exists()
    line.tick()
    assert line.box.running() == [] and spool_of(line, "a") == []


def test_a_restart_gives_a_job_that_no_worker_took_a_new_hour(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    """#1597: the note of the start before the restart does not count for the next one."""
    line.ask("a")
    line.tick()
    line.now += mgc.JOB_LIMIT_S - 60
    line.box.active.clear()  # the machine restarts, and is off for a while
    line.now += mgc.JOB_LIMIT_S
    records_go_stale(monkeypatch)
    line.tick()
    assert line.status("a") == mgc.RUNNING and line.box.launched == ["a", "a"]
    line.now += mgc.JOB_LIMIT_S - 1
    line.tick()
    assert line.status("a") == mgc.RUNNING and line.box.running() == ["a"]
    line.now += 1
    line.tick()
    assert line.status("a") == mgc.FAILED and line.box.running() == []


@pytest.mark.parametrize("began", [True, False])
def test_a_task_that_an_older_version_started_never_runs_again_after_a_restart(
    line: Line, monkeypatch: pytest.MonkeyPatch, began: bool
):
    """#1598: that consumer took the job out of the spool with the claim, before it asked for the unit.

    Its worker does not look at the spool. So nothing is left that could start the task again.
    """
    write = TaskClaims.write

    def older(claims: TaskClaims, claim) -> None:
        write(claims, claim)
        line.box.file(claim.task_id).unlink()

    line.ask("a")
    with monkeypatch.context() as patch:
        patch.setattr(TaskClaims, "write", older)
        patch.setattr(cjc, "_take_job", lambda *_a: None)
        line.tick()
        assert line.box.running() == ["a"]
        (PrimaryRuns.folder() / STATE_FILE).unlink()  # that version had no line
        (line.box.state / mgc.SPOOL_DIR / f"a{mgc.SEEN}").write_text("")  # and noted no start
        if began:
            line.work("a", dies=True)
    line.box.active.clear()  # the machine restarts, with the new version
    records_go_stale(monkeypatch)
    for _ in range(3):
        line.tick()
    assert line.status("a") == mgc.FAILED and line.error("a") == cjc.WORKER_DIED
    assert line.ran == ["a"] * began and line.box.launched == ["a"]
    line.ask("b")
    run_out(line, "b")
    assert line.box.launched == ["a", "b"] and line.ran.count("a") == began


def ended_file(line: Line, name: str) -> Path:
    """Where the job of a task lies that was ended before its worker began (#1610)."""
    return line.box.file(name).with_suffix(".ended")


def spool_of(line: Line, name: str) -> list[str]:
    """What the spool still has of a task, without the note that it was there."""
    names = [path.name for path in line.box.file(name).parent.iterdir()]
    return sorted(
        found for found in names if found.startswith(f"{name}.") and mgc.SEEN not in found
    )


def stops(line: Line, monkeypatch: pytest.MonkeyPatch, code: int) -> None:
    """The service manager refuses each stop, or accepts it and the unit lives on for a while."""
    real = line.box.systemctl
    answer = subprocess.CompletedProcess([], code, "", "")
    monkeypatch.setattr(line.box, "systemctl", lambda a: answer if a[0] == "stop" else real(a))


@pytest.mark.parametrize("code", [1, 0], ids=["refused", "accepted"])
@pytest.mark.parametrize("by_gate", [False, True], ids=["consumer", "gate"])
def test_a_worker_that_resumes_after_its_task_was_shown_as_failed_does_not_run(
    line: Line, monkeypatch: pytest.MonkeyPatch, code: int, by_gate: bool
):
    """#1610: the stop fails, or has not taken effect yet, and the worker goes on."""
    line.ask("a", "b")
    line.tick()
    with monkeypatch.context() as patch:
        stops(line, patch, code)
        if by_gate:
            line.now += mgc.WAIT_LIMIT_S
        else:
            line.now += mgc.JOB_LIMIT_S
            line.tick()
        assert line.status("a") == mgc.FAILED and line.box.running() == ["a"]
        line.work("a")
        assert line.ran == []
    assert line.error("a") == mgc.NO_WORKER
    records_go_stale(monkeypatch)
    line.tick()
    line.tick()
    assert line.status("a") == mgc.FAILED and line.error("a") == mgc.NO_WORKER
    assert spool_of(line, "a") == [] and "a" not in line.claimed()
    assert line.box.launched.count("a") == 1


def test_a_worker_that_takes_its_job_before_the_gate_ends_the_day_is_not_ended(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    """#1610: the gate looked at the spool, and the worker took the job before the gate did."""
    line.ask("a")
    line.now += mgc.WAIT_LIMIT_S - 60
    line.tick()
    line.now += mgc.JOB_LIMIT_S
    real = CloudTasks._overdue

    def slow(tasks: CloudTasks, name: str, task: dict, now: float) -> str | None:
        found = real(tasks, name, task, now)
        if tasks._has_turn():  # this look decides
            line.box.file(name).unlink(missing_ok=True)
        return found

    with monkeypatch.context() as patch:
        patch.setattr(CloudTasks, "_overdue", slow)
        assert shown(line.gate, "a") == mgc.RUNNING


@pytest.mark.parametrize("name", ["_keep_and_send", "persist_report"])
def test_a_consumer_that_dies_before_the_report_leaves_an_ended_task_that_is_reported_once(
    line: Line, monkeypatch: pytest.MonkeyPatch, name: str
):
    """#1610: nothing is shown before the task is taken from its worker, and nothing is lost."""
    line.ask("a")
    line.tick()
    line.now += mgc.JOB_LIMIT_S
    line.killed(monkeypatch, cjc, name)
    assert line.status("a") == mgc.RUNNING and spool_of(line, "a") == ["a.ended"]
    line.work("a")
    assert line.ran == []
    line.tick()
    assert line.status("a") == mgc.FAILED and line.error("a") == mgc.NO_WORKER
    assert spool_of(line, "a") == [] and line.claimed() == []


@pytest.mark.parametrize("name", ["finish", "worker_running"])
def test_a_consumer_that_dies_while_it_stops_an_ended_unit_goes_on_at_the_next_pass(
    line: Line, monkeypatch: pytest.MonkeyPatch, name: str
):
    """#1610: the machine restarts in the middle; the task is neither started nor told again."""
    line.ask("a")
    line.tick()
    line.now += mgc.JOB_LIMIT_S
    with monkeypatch.context() as patch:
        stops(line, patch, 0)
        line.tick()
    assert line.status("a") == mgc.FAILED
    line.box.active.clear()  # the machine restarts
    line.killed(monkeypatch, AdminJobs, name)
    assert spool_of(line, "a") == ["a.ended"]
    records_go_stale(monkeypatch)
    line.tick()
    assert spool_of(line, "a") == [] and line.claimed() == []
    assert line.error("a") == mgc.NO_WORKER and line.box.launched == ["a"]


def test_an_ended_task_stays_ended_on_the_disk_while_its_unit_may_still_begin(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    """#1610: neither an unknown unit, nor a claim that cannot be read, nor an open job is a no."""
    line.ask("a")
    line.tick()
    line.now += mgc.JOB_LIMIT_S
    with monkeypatch.context() as patch:
        stops(line, patch, 0)
        line.tick()
    with monkeypatch.context() as patch:
        patch.setattr(AdminJobs, "unit_state", classmethod(lambda _cls, _job: "unknown"))
        line.tick()
        assert spool_of(line, "a") == ["a.ended"]
    with monkeypatch.context() as patch:
        patch.setattr(TaskClaims, "all", lambda _claims: [])
        no_record(patch)
        line.tick()
        assert spool_of(line, "a") == ["a.ended"]
    line.tick()
    assert spool_of(line, "a") == [] and line.box.running() == []
    job = AdminJobs.records()[0]
    assert job["state"] == "failed", "a unit that comes up late finds no open job"


def no_folder_sync(patch: pytest.MonkeyPatch) -> None:
    """The disk does not say that a folder is written; a file still is."""
    real = os.fsync

    def refuse(descriptor: int) -> None:
        if stat.S_ISDIR(os.fstat(descriptor).st_mode):
            raise OSError(errno.EIO, "x")
        real(descriptor)

    patch.setattr(os, "fsync", refuse)


def test_an_ended_job_that_is_not_safe_on_the_disk_is_not_reported_yet(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    """#1610: after a power loss the job would be back, with its failure shown."""
    line.ask("a")
    line.tick()
    line.now += mgc.JOB_LIMIT_S
    with monkeypatch.context() as patch:
        no_folder_sync(patch)
        line.tick()
        assert line.status("a") == mgc.RUNNING
    line.tick()
    assert line.status("a") == mgc.FAILED and line.error("a") == mgc.NO_WORKER


def test_a_worker_whose_job_may_come_back_after_a_power_loss_does_not_run(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    """#1610: it would run a second time then."""
    line.ask("a")
    line.tick()
    with monkeypatch.context() as patch:
        no_folder_sync(patch)
        line.work("a")
    assert line.ran == []
    line.tick()
    assert line.status("a") == mgc.FAILED and line.box.launched == ["a"]


def test_an_ended_task_whose_report_has_to_wait_keeps_its_reason(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    """#1610: its unit is gone and the store cannot be read once; it is no worker that died."""
    line.ask("a")
    line.tick()
    line.now += mgc.JOB_LIMIT_S
    line.killed(monkeypatch, cjc, "_keep_and_send")
    line.box.active.clear()
    records_go_stale(monkeypatch)

    def unread(_tasks: CloudTasks, _name: str) -> None:
        raise OSError(errno.EIO, "x")

    with monkeypatch.context() as patch:
        patch.setattr(CloudTasks, "job_task", unread)
        line.tick()
    assert spool_of(line, "a") == ["a.ended"] and line.claimed() == ["a"]
    line.tick()
    assert line.status("a") == mgc.FAILED and line.error("a") == mgc.NO_WORKER
    assert spool_of(line, "a") == [] and line.claimed() == []


def test_an_ended_job_takes_no_place_in_the_spool(line: Line, monkeypatch: pytest.MonkeyPatch):
    """#1610: a unit that cannot be stopped must not keep new tasks out."""
    monkeypatch.setattr(mgc, "SPOOL_MAX", 1)
    line.ask("a")
    line.box.file("a").rename(ended_file(line, "a"))
    line.ask("b")
    assert line.box.file("b").exists()


def test_a_worker_that_takes_its_job_after_its_hour_says_so_and_does_not_run(line: Line):
    """#1610: no pass has ended the task yet, but the gate would show it as failed from now on."""
    line.ask("a")
    line.tick()
    seen = line.box.file("a").with_suffix(mgc.SEEN)
    seen.write_text(f"{mgc.time.time() - mgc.JOB_LIMIT_S - 1!r} 0.0 {mgc.UNIT_UP}")
    line.work("a")
    assert line.ran == [] and line.claimed() == []
    assert line.status("a") == mgc.FAILED and line.error("a") == mgc.NO_WORKER


def test_a_worker_whose_start_was_called_failed_is_not_reported_while_it_may_run(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    """#1610: the service manager took the start and gave no answer; the worker has its record."""
    line.ask("a")
    real = line.box.systemctl
    jobs: list[str] = []

    def systemctl(asked: list[str]) -> subprocess.CompletedProcess[str]:
        answer = real(asked)
        if asked[0] == "start":
            jobs.append(line.box.active[0])
            raise subprocess.TimeoutExpired("systemctl", 1)
        return answer

    monkeypatch.setattr(line.box, "systemctl", systemctl)
    monkeypatch.setattr(AdminJobs, "worker_running", classmethod(lambda _cls, job: job in jobs))
    line.tick()
    assert line.status("a") == mgc.RUNNING and line.box.file("a").exists()
    jobs.clear()  # it ended before it took its job
    line.box.active.clear()
    line.tick()
    assert line.status("a") == mgc.FAILED and line.error("a") == cjc.NO_UNIT
    assert spool_of(line, "a") == [] and line.claimed() == []


def test_a_worker_tells_an_ended_job_from_one_that_an_older_version_took(line: Line):
    """#1610, #1598: only what was ended is not run; a spool that cannot be told from it is no yes."""
    line.ask("a", "b")
    line.box.file("a").unlink()
    cjc._take_job(line.box.state, "a")
    line.box.file("b").rename(ended_file(line, "b"))
    with pytest.raises(FileNotFoundError):
        cjc._take_job(line.box.state, "b")
    folder = line.box.file("b").parent
    folder.chmod(0o755)
    with pytest.raises(PermissionError):
        cjc._take_job(line.box.state, "b")
    folder.chmod(0o700)


def test_a_node_whose_primary_ended_the_task_leaves_nothing_a_late_unit_could_run(
    line: Line, monkeypatch: pytest.MonkeyPatch, tmp_path: Path
):
    """#1610: the unit of an earlier start is still to come when the primary says no."""
    pair = Pair(line.box, tmp_path / "owner")
    line.box.lost = True
    pair.tick()
    line.claims.drop("a")  # it was lost; only the job's record is left of that start
    records_go_stale(monkeypatch)
    pair.now += mgc.WAIT_LIMIT_S
    assert shown(pair.owner, "a") == mgc.FAILED
    pair.tick()
    pair.tick()
    assert spool_of(line, "a") == [] and line.claimed() == []
    assert all(record["state"] in ("failed", "interrupted") for record in AdminJobs.records())
    assert shown(pair.owner, "a") == mgc.FAILED and line.box.launched == ["a"]


def test_a_result_is_not_lost_with_a_job_that_came_back(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    """#1610, #1337: the job is there again after a power loss, and its first run has a result."""
    line.ask("a")
    line.tick()
    envelope = {"task_id": "a", "secret": SECRET, "report": DONE, "created_at": line.now}
    assert line.claims.hold("a", envelope)
    line.box.active.clear()
    records_go_stale(monkeypatch)
    line.box.file("a").rename(ended_file(line, "a"))
    line.tick()
    line.tick()
    assert line.status("a") == mgc.COMPLETED
    assert spool_of(line, "a") == [] and line.claimed() == []


def work_on_node(pair: Pair, ran: list[str], *, waits: float = 1.0) -> None:
    """A node's unit runs its worker, which waits so long for its primary's answer, in no real time."""
    job, slept = pair.box.active[0], []
    clock = SimpleNamespace(
        monotonic=lambda: sum(slept), sleep=slept.append, time=lambda: time.time()
    )
    cjc.set_unit_seams(lambda _state, jobs: Worker(jobs, ran, dies=False), pair.send)
    with pytest.MonkeyPatch.context() as patch:
        patch.setattr(cjc, "START_ANSWER_LIMIT_S", waits, raising=False)
        patch.setattr(cjc, "time", clock)
        patch.setattr(cjc, "EARLIER_HAND_OVER_S", 0.0, raising=False)
        try:
            AdminRunner.execute_job(job)
        finally:
            cjc.set_unit_seams()
            pair.box.active.remove(job)


class LatePair(Pair):
    """A node whose consumer dies right after it asked for the unit (#1628).

    The worker reads this machine's clock, so that the story ends now and begins `ago` seconds before.
    """

    def __init__(self, box: Primary, folder: Path, waited: float, ago: float) -> None:
        super().__init__(box, folder)
        self.ran: list[str] = []
        self.now -= ago + waited
        placed(self.owner, "a", "sec-1", self.now)
        os.utime(box.file("a"), (self.now, self.now))
        # An earlier start was claimed and did not happen: since then the task has its whole day.
        ask = {"task_id": "a", "secret": SECRET, "report": {"status": mgc.STARTING}}
        assert self.send(box.state, ask) == mgc.HTTP_OK
        self.now += waited
        box.dies = True
        with pytest.raises(KeyboardInterrupt):
            self.tick()
        box.dies = False
        assert box.running() == ["a"]

    def work(self) -> None:
        """The unit's worker runs now, before the consumer makes another pass."""
        self.now = mgc.time.time()
        work_on_node(self, self.ran)

    def error(self) -> str:
        return self.owner.load()["tasks"]["a"]["error"]


DAY_ENDS = mgc.WAIT_LIMIT_S - 60
LATE = mgc.JOB_LIMIT_S + 60


@pytest.mark.parametrize("up", [True, False], ids=["primary-there", "primary-away"])
@pytest.mark.parametrize("seen", [False, True], ids=["unseen", "seen-late"])
def test_a_late_worker_on_a_node_does_not_run_a_task_its_primary_has_ended(
    line: Line, tmp_path: Path, seen: bool, up: bool
):
    """#1628: the unit was asked for at the end of the day, and begins over an hour later."""
    pair = LatePair(line.box, tmp_path / "owner", DAY_ENDS, LATE)
    if seen:  # a pass finds the unit after 50 minutes, and the primary does not hear of it
        pair.now, pair.up = pair.now + 50 * 60, False
        assert pair.tick() == ["a"]
    pair.now, pair.up = mgc.time.time(), up
    assert shown(pair.owner, "a") == mgc.FAILED and pair.error() == mgc.NO_PLACE
    pair.work()
    assert pair.ran == []
    pair.up = True
    pair.tick()
    assert shown(pair.owner, "a") == mgc.FAILED and pair.error() == mgc.NO_PLACE
    assert spool_of(line, "a") == [] and line.claimed() == [] and line.box.launched == ["a"]
    assert not list((line.box.state / mgc.LOCAL_REPORTS_DIR).glob("*.json"))


def test_a_worker_on_a_node_does_not_run_a_task_that_ended_within_its_hour(
    line: Line, tmp_path: Path
):
    """#1628: the primary ends a task also when the node's yes to the hand-over was lost."""
    pair = LatePair(line.box, tmp_path / "owner", 0.0, 60)
    pair.owner.settle("u", "a", mgc.FAILED)
    pair.work()
    assert pair.ran == [] and pair.error() == mgc.NOT_TAKEN
    pair.tick()
    assert spool_of(line, "a") == [] and line.claimed() == []


def test_a_primary_that_cannot_end_a_task_now_does_not_let_a_late_worker_run_it(
    line: Line, tmp_path: Path
):
    """#1628: it knows the start, the hour is over, and another look holds the lock of its store."""
    fcntl = pytest.importorskip("fcntl")
    pair = LatePair(line.box, tmp_path / "owner", 0.0, LATE)
    word = {"task_id": "a", "secret": SECRET, "report": {"status": mgc.STARTED}}
    assert pair.send(line.box.state, word) == mgc.HTTP_OK
    descriptor = os.open(pair.owner.store_dir(), os.O_RDONLY)
    try:
        fcntl.flock(descriptor, fcntl.LOCK_EX)
        pair.work()
    finally:
        os.close(descriptor)
    assert pair.ran == []


def test_a_late_worker_on_a_node_runs_a_task_its_primary_still_waits_for(
    line: Line, tmp_path: Path
):
    """#1628: the day is not over; the task's hour begins with the worker's word."""
    pair = LatePair(line.box, tmp_path / "owner", 0.0, LATE)
    assert shown(pair.owner, "a") == mgc.RUNNING
    pair.work()
    assert pair.ran == ["a"] and shown(pair.owner, "a") == mgc.COMPLETED


def test_a_worker_on_a_node_tells_its_primary_that_the_hour_begins(line: Line, tmp_path: Path):
    """#1628: it begins 50 minutes after the claim; ten minutes later it must not be ended."""
    pair = LatePair(line.box, tmp_path / "owner", DAY_ENDS, 50 * 60)
    real = Worker.run
    seen: list[str] = []

    def run(worker: Worker, job: dict, send) -> None:
        pair.now += mgc.JOB_LIMIT_S - 60
        seen.append(shown(pair.owner, "a"))
        real(worker, job, send)

    with pytest.MonkeyPatch.context() as patch:
        patch.setattr(Worker, "run", run)
        pair.work()
    assert seen == [mgc.RUNNING] and shown(pair.owner, "a") == mgc.COMPLETED


@pytest.mark.parametrize("ago", [60, LATE], ids=["within-the-hour", "late"])
def test_a_worker_whose_primary_is_away_ends_its_task_when_the_primary_is_back(
    line: Line, tmp_path: Path, ago: float
):
    """#1628: the primary may have ended the task, so it does not run; it does not wait for ever."""
    pair = LatePair(line.box, tmp_path / "owner", 0.0, ago)
    pair.up = False
    pair.work()
    assert pair.ran == [] and shown(pair.owner, "a") == mgc.RUNNING
    pair.up = True
    pair.tick()
    assert shown(pair.owner, "a") == mgc.FAILED and pair.error() == mgc.NO_WORKER
    assert line.box.launched == ["a"] and line.claimed() == []


def test_a_job_waits_again_after_a_restart_of_its_node_and_has_a_new_hour(
    line: Line, monkeypatch: pytest.MonkeyPatch, tmp_path: Path
):
    """#1628: the hour of the start before the restart says nothing about the next one."""
    pair = LatePair(line.box, tmp_path / "owner", 0.0, LATE)
    line.box.active.clear()
    records_go_stale(monkeypatch)
    pair.now = mgc.time.time()
    pair.up = False
    pair.tick()
    assert line.box.running() == [] and spool_of(line, "a") == ["a.json"]
    pair.up = True
    assert pair.tick() == ["a"] and line.box.launched == ["a", "a"]
    pair.work()
    assert pair.ran == ["a"] and shown(pair.owner, "a") == mgc.COMPLETED


def test_a_node_that_dies_before_it_hears_the_yes_of_its_primary_asks_again(
    line: Line, tmp_path: Path
):
    pair = Pair(line.box, tmp_path / "owner")
    send = pair.send

    def dies(state: Path, envelope: dict) -> int:
        send(state, envelope)
        raise Killed

    pair.send = dies
    with pytest.raises(Killed):
        pair.tick()
    assert pair.owner.load()["tasks"]["a"][mgc.START_CLAIMED] and line.box.launched == []
    pair.send = send
    assert pair.tick() == ["a"] and line.box.launched == ["a"]


def hand_over(pair: Pair, meanwhile) -> bool:
    """The primary gives the task to the node, which keeps it; the answer to that is lost."""
    state = pair.owner.load()
    repo = {"repo_url": "https://example.com/r.git", "setup_script": ""}
    state["environments"]["e"] = {"id": "e", "user": "u", **repo}
    state["tasks"]["a"].update(
        status=mgc.PENDING, secret=SECRET, environment_id="e", branch="main", prompt="x"
    )
    pair.owner.save(state)

    async def place(_user: str) -> str:
        return "sec-1"

    async def launch(_node: str, _job: dict) -> bool:
        meanwhile()
        return False

    return asyncio.run(pair.owner.dispatch_job("u", "a", place, launch))


@pytest.mark.parametrize("up", [False, True], ids=["primary-away", "primary-there"])
def test_a_worker_does_not_run_a_task_whose_hand_over_failed_at_its_primary(
    line: Line, tmp_path: Path, up: bool
):
    """#1628: the node was let start it while the primary still waited for the node's answer."""
    pair, ran = Pair(line.box, tmp_path / "owner"), []

    def start() -> None:
        line.box.dies = True  # the consumer, right after it asked for the unit
        with pytest.raises(KeyboardInterrupt):
            pair.tick()
        line.box.dies = False

    hand_over(pair, start)
    assert line.box.running() == ["a"]
    assert shown(pair.owner, "a") == mgc.FAILED
    pair.now, pair.up = pair.now + 60, up
    work_on_node(pair, ran)
    assert ran == []
    pair.up = True
    pair.tick()
    assert pair.owner.load()["tasks"]["a"]["error"] == mgc.NOT_TAKEN
    assert spool_of(line, "a") == [] and line.claimed() == [] and line.box.launched == ["a"]


def test_a_task_whose_hour_has_begun_is_not_ended_by_a_lost_hand_over(line: Line, tmp_path: Path):
    """#1628: its worker has the primary's yes, and may be running it."""
    pair, ran = Pair(line.box, tmp_path / "owner"), []
    hand_over(pair, pair.tick)
    assert shown(pair.owner, "a") == mgc.RUNNING
    work_on_node(pair, ran)
    assert ran == ["a"] and shown(pair.owner, "a") == mgc.COMPLETED


@pytest.mark.parametrize("seen", [False, True], ids=["unseen", "seen-while-away"])
def test_a_worker_has_the_whole_hour_that_its_primary_gave_it(
    line: Line, tmp_path: Path, seen: bool
):
    """#1662: the primary hears after 50 minutes that the unit is up."""
    pair = LatePair(line.box, tmp_path / "owner", 0.0, 0.0)
    if seen:  # the node sees it at once, and the primary does not hear of it
        pair.up = False
        assert pair.tick() == ["a"]
        pair.up = True
    pair.now += 50 * 60
    assert pair.tick() == ["a"]
    for minutes in (11, 48):  # 61 and 109 after the claim
        pair.now += minutes * 60
        assert pair.tick() == ["a"] and shown(pair.owner, "a") == mgc.RUNNING
    ran: list[str] = []
    work_on_node(pair, ran)
    assert ran == ["a"] and shown(pair.owner, "a") == mgc.COMPLETED


@pytest.mark.parametrize("heard", [True, False], ids=["heard", "answer-lost"])
def test_a_node_ends_a_waiting_worker_when_its_primary_says_so(
    line: Line, tmp_path: Path, heard: bool
):
    """#1662: the hour is the primary's, also when the node does not know that it has begun."""
    pair = LatePair(line.box, tmp_path / "owner", 0.0, 0.0)
    pair.now += 50 * 60
    send = pair.send
    if not heard:
        pair.send = lambda state, envelope: send(state, envelope) and 0
    assert pair.tick() == ["a"]
    pair.send = send
    pair.now, pair.up = pair.now + mgc.JOB_LIMIT_S - 1, False
    assert pair.tick() == ["a"], "without an answer nothing is decided"
    pair.up = True
    assert pair.tick() == ["a"] and shown(pair.owner, "a") == mgc.RUNNING
    pair.now += 1
    assert pair.tick() == [] and shown(pair.owner, "a") == mgc.FAILED
    pair.tick()
    assert spool_of(line, "a") == [] and line.claimed() == [] and line.box.launched == ["a"]


@pytest.mark.parametrize("answer", [0, mgc.HTTP_UNAVAILABLE], ids=["away", "store-busy"])
def test_a_worker_waits_for_the_answer_of_its_primary(line: Line, tmp_path: Path, answer: int):
    """#1628: a primary that restarts costs no task."""
    pair, ran, asked = Pair(line.box, tmp_path / "owner"), [], []
    assert pair.tick() == ["a"]
    send = pair.send

    def later(state: Path, envelope: dict) -> int:
        asked.append(envelope["report"]["status"])
        return answer if len(asked) < 3 else send(state, envelope)

    pair.send = later
    work_on_node(pair, ran, waits=60.0)
    assert asked == [mgc.STARTED] * 3 + [mgc.COMPLETED]
    assert ran == ["a"] and shown(pair.owner, "a") == mgc.COMPLETED


def test_a_worker_on_a_node_that_cannot_read_its_store_does_not_run(
    line: Line, monkeypatch: pytest.MonkeyPatch, tmp_path: Path
):
    """#1628: it cannot tell whose task it has, so it cannot tell whether that has ended."""
    pair, ran = Pair(line.box, tmp_path / "owner"), []
    assert pair.tick() == ["a"]
    pair.owner.settle("u", "a", mgc.FAILED)
    real = CloudTasks.job_task

    def unread(tasks: CloudTasks, name: str) -> object:
        if tasks.state_dir == line.box.state:
            raise OSError(errno.EIO, "x")
        return real(tasks, name)

    monkeypatch.setattr(CloudTasks, "job_task", unread)
    work_on_node(pair, ran)
    assert ran == []


def test_a_primary_of_an_earlier_version_gets_its_task_run(line: Line, tmp_path: Path):
    """It does not know the question: it refuses the word, but only for a task that still runs."""
    pair, ran = Pair(line.box, tmp_path / "owner"), []
    send = pair.send

    def earlier(state: Path, envelope: dict) -> int:
        if envelope["report"]["status"] not in (mgc.STARTING, mgc.STARTED):
            return send(state, envelope)
        task = pair.owner.load()["tasks"]["a"]
        return mgc.HTTP_BAD if task["status"] == mgc.RUNNING else mgc.HTTP_CONFLICT

    pair.send = earlier
    assert pair.tick() == ["a"] and pair.tick() == ["a"]
    work_on_node(pair, ran)
    assert ran == ["a"] and shown(pair.owner, "a") == mgc.COMPLETED


class Clock:
    """What a worker waits by: its sleeps and its primary's answers take no real time."""

    def __init__(self, monkeypatch: pytest.MonkeyPatch) -> None:
        self.now, self.slept_until, self.due = 0.0, 0.0, []
        waits = SimpleNamespace(monotonic=lambda: self.now, sleep=self.sleep, time=time.time)
        monkeypatch.setattr(cjc, "time", waits)

    def sleep(self, seconds: float) -> None:
        self.pass_time(seconds)
        self.slept_until = self.now

    def pass_time(self, seconds: float) -> None:
        self.now += seconds
        for at, happens in list(self.due):
            if self.now >= at:
                self.due.remove((at, happens))
                happens()


def start_worker(pair: Pair, ran: list[str]) -> None:
    """The node's unit runs its worker, with the limits it has in the product."""
    job = pair.box.active[0]
    cjc.set_unit_seams(lambda _state, jobs: Worker(jobs, ran, dies=False), pair.send)
    try:
        AdminRunner.execute_job(job)
    finally:
        cjc.set_unit_seams()
        pair.box.active.remove(job)


def test_a_worker_learns_that_an_earlier_primary_lost_its_hand_over(
    line: Line, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
):
    """#1628: that primary refuses the word while it still waits for the node's answer."""
    pair, ran = Pair(line.box, tmp_path / "owner"), []
    send = pair.send

    def earlier(state: Path, envelope: dict) -> int:
        if envelope["report"]["status"] not in (mgc.STARTING, mgc.STARTED):
            return send(state, envelope)
        task = pair.owner.load()["tasks"]["a"]
        return mgc.HTTP_BAD if task["status"] == mgc.RUNNING else mgc.HTTP_CONFLICT

    pair.send = earlier
    assert pair.tick() == ["a"]
    clock = Clock(monkeypatch)
    # Its call to the node is given up after some seconds, and it ends the task.
    clock.due.append((6.0, lambda: pair.owner.settle("u", "a", mgc.FAILED)))
    start_worker(pair, ran)
    assert ran == [] and shown(pair.owner, "a") == mgc.FAILED


@pytest.mark.parametrize(
    ("takes", "answers"),
    [([599.0, 0.0], [503, 200]), ([1.0, 600.0], [503, 200]), ([601.0], [200])],
    ids=["asked-after-the-end", "answered-after-the-end", "first-answer-after-the-end"],
)
def test_no_answer_after_the_ten_minutes_starts_a_job(
    line: Line,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    takes: list[float],
    answers: list[int],
):
    """#1680: the primary is back, or the worker goes on, when it has waited as long as it may."""
    pair, ran = Pair(line.box, tmp_path / "owner"), []
    assert pair.tick() == ["a"]
    clock, send = Clock(monkeypatch), pair.send

    def slow(state: Path, envelope: dict) -> int:
        if envelope["report"]["status"] != mgc.STARTED:
            return send(state, envelope)
        clock.pass_time(takes.pop(0))
        return answers.pop(0)

    pair.send = slow
    start_worker(pair, ran)
    assert ran == [] and clock.slept_until <= cjc.START_ANSWER_LIMIT_S


def test_the_first_word_of_a_start_begins_the_hour_though_no_claim_is_known(
    line: Line, tmp_path: Path
):
    """The primary was updated between the claim and the worker's word."""
    pair = Pair(line.box, tmp_path / "owner")
    word = {"task_id": "a", "secret": SECRET, "report": {"status": mgc.STARTED}}
    pair.now += 50 * 60
    assert pair.send(line.box.state, word) == mgc.HTTP_OK
    pair.now += mgc.JOB_LIMIT_S - 1
    assert shown(pair.owner, "a") == mgc.RUNNING
    pair.now += 1
    assert shown(pair.owner, "a") == mgc.FAILED


def test_a_primary_gives_no_yes_to_a_task_whose_hour_is_over(line: Line, tmp_path: Path):
    """Also while another process decides a start there, and nothing can be ended."""
    fcntl = pytest.importorskip("fcntl")
    pair = Pair(line.box, tmp_path / "owner")
    assert pair.tick() == ["a"]
    pair.now += mgc.JOB_LIMIT_S
    word = {"task_id": "a", "secret": SECRET, "report": {"status": mgc.STARTED}}
    descriptor = os.open(pair.owner.store_dir(), os.O_RDONLY)
    try:
        fcntl.flock(descriptor, fcntl.LOCK_EX)
        assert pair.send(line.box.state, word) == mgc.HTTP_UNAVAILABLE, "the worker asks again"
    finally:
        os.close(descriptor)
    assert pair.send(line.box.state, word) == mgc.HTTP_CONFLICT


def left_report(line: Line) -> Path:
    """The result of a finished task, still on its way to the gate."""
    line.ask("a")
    line.tick()
    line.work("a")
    (left,) = (line.gate.store_dir() / mgc.LOCAL_REPORTS_DIR).glob("*.json")
    return left


@pytest.mark.parametrize("how", ["open", "read"])
def test_a_left_result_that_cannot_be_read_once_is_taken_at_the_next_pass(
    line: Line, monkeypatch: pytest.MonkeyPatch, how: str
):
    """#1440: it is the only copy, the checkout and the held one are gone."""
    left = left_report(line)
    with monkeypatch.context() as patch:
        unreadable(patch, f"{mgc.LOCAL_REPORTS_DIR}/{left.name}", how)
        assert line.status("a") == mgc.RUNNING and left.exists()
    assert line.status("a") == mgc.COMPLETED and not left.exists()


def test_a_left_result_that_is_written_anew_while_it_is_read_is_kept(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    """#1440: the gate looked at the file before and read the one after."""
    left = left_report(line)
    real = os.open

    def anew(path: object, *given: object, **named: object) -> int:
        if str(path) == str(left):
            fresh = left.with_suffix(".new")
            fresh.write_bytes(left.read_bytes())
            fresh.replace(left)
        return real(path, *given, **named)

    with monkeypatch.context() as patch:
        patch.setattr(os, "open", anew)
        assert line.status("a") == mgc.RUNNING and left.exists()
    assert line.status("a") == mgc.COMPLETED


@pytest.mark.parametrize("content", ["{", "[]", '{"task_id": "a"}'])
def test_a_left_result_that_was_read_whole_and_is_malformed_goes(line: Line, content: str):
    left = left_report(line)
    left.write_text(content)
    assert line.status("a") == mgc.RUNNING and not left.exists()


def looks_fail(patch: pytest.MonkeyPatch, *paths: Path) -> None:
    """A disk that cannot look up these paths, on a Python (3.14) whose `is_file` then says no."""

    def failing(real: Callable[..., object]) -> Callable[..., object]:
        def look(path: object, *given: object, **named: object) -> object:
            if not isinstance(path, int) and Path(os.fsdecode(path)) in paths:
                raise OSError(errno.EIO, os.strerror(errno.EIO))
            return real(path, *given, **named)

        return look

    def quiet(name: str) -> Callable[[Path], bool]:
        real = getattr(Path, name)

        def ask(path: Path) -> bool:
            try:
                return real(path)
            except OSError:
                return False

        return ask

    for name in ("exists", "is_file", "is_dir"):
        patch.setattr(Path, name, quiet(name))
    for name in ("stat", "lstat"):
        patch.setattr(os, name, failing(getattr(os, name)))


def test_a_left_result_is_kept_while_the_store_folder_cannot_be_looked_up(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
):
    """#1440: the empty folder above it is not the store, and does not say the task is unknown."""
    line = Line(Primary(tmp_path, monkeypatch))
    store = line.box.state / mgc.STORE_DIR
    store.mkdir()
    left = left_report(line)
    assert left.parent.parent == store
    real = os.stat

    def once(number: int) -> Callable[..., os.stat_result]:
        looks = iter(range(1, 1000))

        def look(path: object, *given: object, **named: object) -> os.stat_result:
            if (
                not isinstance(path, int)
                and Path(os.fsdecode(path)) == store
                and next(looks) == number
            ):
                raise OSError(errno.EIO, os.strerror(errno.EIO))
            return real(path, *given, **named)

        return look

    for number in range(1, 9):  # the look for the results, then each one while one is taken
        with monkeypatch.context() as patch:
            patch.setattr(os, "stat", once(number))
            line.gate.take_local_reports({mgc.LOCAL_NODE})
        assert left.exists() or shown(line.gate, "a") == mgc.COMPLETED, "the only copy is gone"
    assert line.status("a") == mgc.COMPLETED and not left.exists()


def test_a_result_in_time_that_cannot_be_looked_up_after_the_hour_is_not_given_up(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    """#1440: whether it waits is unknown, so the task is not ended before the gate knows."""
    left = left_report(line)
    line.now += mgc.WAIT_LIMIT_S + mgc.JOB_LIMIT_S
    with monkeypatch.context() as patch:
        looks_fail(patch, left)
        assert shown(line.gate, "a") == mgc.RUNNING
        line.gate.take_local_reports({mgc.LOCAL_NODE})
    assert left.exists() or shown(line.gate, "a") == mgc.COMPLETED
    assert line.status("a") == mgc.COMPLETED and not left.exists()


@pytest.mark.parametrize("what", [".json", mgc.SEEN])
def test_a_waiting_job_that_cannot_be_looked_up_is_not_ended(
    line: Line, monkeypatch: pytest.MonkeyPatch, what: str
):
    """#1440: a job that seems to have left the spool long ago would be over."""
    line.ask("a")
    line.now += mgc.JOB_LIMIT_S + 1
    assert shown(line.gate, "a") == mgc.RUNNING, "it waits for its place"
    entry = line.box.state / mgc.SPOOL_DIR / ("a" + what)
    if what == mgc.SEEN:
        assert line.tick() == 1  # its hour begins now, and its worker takes the job
        (entry.parent / ("a" + mgc.JOB)).unlink()
    with monkeypatch.context() as patch:
        looks_fail(patch, entry)
        assert shown(line.gate, "a") == mgc.RUNNING, "nobody could tell"
    assert shown(line.gate, "a") == mgc.RUNNING


def test_a_start_is_not_claimed_while_the_store_folder_cannot_be_locked(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    """#1440: the end of the wait may be decided at the same moment."""
    line.ask("a")
    real, store = os.open, line.gate.store_dir()

    def fails(path: object, flags: int, *given: object, **named: object) -> int:
        if flags & os.O_DIRECTORY and str(path) == str(store):
            raise OSError(errno.EIO, os.strerror(errno.EIO))
        return real(path, flags, *given, **named)

    with monkeypatch.context() as patch:
        patch.setattr(os, "open", fails)
        assert line.tick() == 0 and line.box.launched == []
        line.now += mgc.WAIT_LIMIT_S + 1
        assert shown(line.gate, "a") == mgc.RUNNING
        line.now -= mgc.WAIT_LIMIT_S + 1
    assert line.tick() == 1


def test_a_finished_task_is_told_again_when_the_store_folder_cannot_be_looked_up(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    """#1440: the runner's own call says "not now" and does not stop its pass."""
    envelope = {"task_id": "a", "secret": SECRET, "report": DONE, "created_at": line.now}
    with monkeypatch.context() as patch:
        looks_fail(patch, line.box.state / mgc.STORE_DIR)
        assert cjc.default_report_sender(line.box.state, envelope) == 0


def once_failing(patch: pytest.MonkeyPatch, path: Path, inside: str) -> list[bool]:
    """The first look at `path` made below the function `inside` fails; what it returns says so."""
    real, failed = os.stat, []

    def look(asked: object, *given: object, **named: object) -> os.stat_result:
        if not failed and asked == path and inside in {frame.function for frame in inspect.stack()}:
            failed.append(True)
            raise OSError(errno.EIO, os.strerror(errno.EIO))
        return real(asked, *given, **named)

    patch.setattr(os, "stat", look)
    return failed


def test_a_result_that_moves_into_the_store_while_the_hour_ends_is_not_lost(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    """#1440: the runner copies it into the store and then drops its own copy."""
    store = line.box.state / mgc.STORE_DIR
    store.mkdir()
    placed(line.gate, "a", mgc.LOCAL_NODE, line.now)
    with monkeypatch.context() as patch:
        failed = once_failing(patch, store, "default_report_sender")
        assert cjc._keep_and_send(line.box.state, "a", SECRET, DONE, None, line.now) == (True, 0)
    assert failed
    line.now += mgc.JOB_LIMIT_S + 1
    runner = CloudJobConsumer(line.box.state, clock=lambda: line.now)
    old, new = (folder / mgc.LOCAL_REPORTS_DIR / "a.json" for folder in (line.box.state, store))
    real, moved = os.stat, []

    def look(path: object, *given: object, **named: object) -> os.stat_result:
        if path == old and not moved:
            moved.append(runner.flush_reports())
        return real(path, *given, **named)

    with monkeypatch.context() as patch:
        patch.setattr(os, "stat", look)
        assert shown(line.gate, "a") == mgc.RUNNING
    assert moved == [1] and new.is_file() and not old.exists()
    assert line.status("a") == mgc.COMPLETED


def test_a_result_that_another_gate_stored_is_not_overwritten_by_the_end_of_the_hour(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    """#1440: this gate read the task as running before, and decides after."""
    left = left_report(line)
    line.now += mgc.WAIT_LIMIT_S + mgc.JOB_LIMIT_S
    other, real = CloudTasks(str(line.box.state), clock=lambda: line.now), line.gate._result_waits

    def meanwhile(name: str) -> bool:
        assert other.take_local_reports({mgc.LOCAL_NODE}) == 1 and not left.exists()
        return real(name)

    monkeypatch.setattr(line.gate, "_result_waits", meanwhile)
    assert shown(line.gate, "a") == mgc.COMPLETED
    assert other.load()["tasks"]["a"]["status"] == mgc.COMPLETED


CREATE = json.dumps(
    {
        "new_task": {"environment_id": "env_x", "branch": "main"},
        "input_items": [
            {"type": "message", "role": "user", "content": [{"content_type": "text", "text": "do"}]}
        ],
    }
).encode()
CHANGES: dict[str, Callable[[CloudTasks], object]] = {
    "add an environment": lambda gate: gate.add_environment(
        "other", "https://example.invalid/o.git"
    ),
    "remove an environment": lambda gate: gate.remove_environment("env_y"),
    "create a task": lambda gate: gate.answer("u", "POST", "wham/tasks", {}, CREATE),
    "bind an account": lambda gate: gate.bind_account("u", "a", "somebody"),
    "settle as refused": lambda gate: gate.settle("u", "a", mgc.FAILED),
    "settle as taken": lambda gate: gate.settle("u", "a", mgc.RUNNING),
    "a node is away": lambda gate: gate.sync_away({mgc.LOCAL_NODE}),
    "a restart": lambda gate: gate.note_restart(),
    "the end of the hour": lambda gate: shown(gate, "open"),
    "another result": lambda gate: gate.report(mgc.LOCAL_NODE, "open", SECRET, DONE),
    "a claimed start": lambda gate: gate.report(
        mgc.LOCAL_NODE, "open", SECRET, {"status": mgc.STARTING}
    ),
}


@pytest.fixture
def two_gates(line: Line) -> CloudTasks:
    """A second gate on the store of `line`, with a task whose result is on its way to it."""
    (line.box.state / mgc.CLOUD_FILE).write_text('{"enabled": true, "host": "linux"}')
    (line.box.state / mgc.STORE_DIR).mkdir()
    environment = {"label": "l", "repo_url": "https://example.invalid/x.git", "setup_script": ""}
    with line.gate.changing() as state:
        for name in ("env_x", "env_y"):
            state["environments"][name] = {"id": name, **environment}
        line.gate.save(state)
    for name in ("a", "open"):
        placed(line.gate, name, mgc.LOCAL_NODE, line.now)
    return CloudTasks(str(line.box.state), clock=lambda: line.now)


@pytest.mark.parametrize("ended", [mgc.COMPLETED, mgc.FAILED])
@pytest.mark.parametrize("change", CHANGES)
def test_a_change_keeps_what_another_gate_stored_just_before_it(
    line: Line, two_gates: CloudTasks, monkeypatch: pytest.MonkeyPatch, change: str, ended: str
):
    """#1440: also a task it has never seen, and a failed one with its own error and partial diff."""
    result = dict(DONE, status=ended, diff="+work", error=None if ended == mgc.COMPLETED else "x")
    stored: dict[str, dict] = {}
    turn, save = CloudTasks._starts, line.gate.save

    @contextlib.contextmanager
    def later(*, wait: float) -> Iterator[bool]:
        if not stored:
            stored["not yet"] = {}
            placed(two_gates, "new", mgc.LOCAL_NODE, came)
            for name in ("a", "new"):
                assert two_gates.report(mgc.LOCAL_NODE, name, SECRET, result)[0] == mgc.HTTP_OK
            stored.clear()
            stored.update({name: two_gates.load()["tasks"][name] for name in ("a", "new")})
        with turn(line.gate, wait=wait) as held:
            yield held

    def save_in_turn(state: dict) -> None:
        assert line.gate._has_turn(), "it was read before the store was locked"
        save(state)

    came = line.now
    two_gates.clock = lambda: came
    if change == "the end of the hour":
        line.now += mgc.WAIT_LIMIT_S + mgc.JOB_LIMIT_S
    with monkeypatch.context() as patch:
        patch.setattr(line.gate, "_starts", later)
        patch.setattr(line.gate, "save", save_in_turn)
        CHANGES[change](line.gate)
    tasks = line.gate.load()["tasks"]
    assert set(stored) == {"a", "new"} and stored["a"]["diff"] == "+work"
    assert {name: tasks[name] for name in stored} == stored


@pytest.mark.parametrize("change", ["settle as refused", "the end of the hour"])
def test_a_task_whose_result_waits_is_not_ended_by_another_change(
    line: Line, two_gates: CloudTasks, change: str
):
    """#1440: its result is left for the store, which had no time for it yet."""
    for name in ("a", "open"):
        assert cjc.persist_report(two_gates.store_dir(), name, SECRET, DONE, line.now)
    line.now += mgc.WAIT_LIMIT_S + mgc.JOB_LIMIT_S
    CHANGES[change](line.gate)
    assert two_gates.take_local_reports({mgc.LOCAL_NODE}) == 2
    assert [line.status(name) for name in ("a", "open")] == [mgc.COMPLETED] * 2


@pytest.mark.parametrize("failing", ["once", "always"])
def test_a_result_waits_while_the_store_cannot_be_locked(
    line: Line, two_gates: CloudTasks, monkeypatch: pytest.MonkeyPatch, failing: str
):
    """#1440: a lock that fails (ENOLCK) is not held; the other gate is in the middle of a write."""
    import fcntl  # not on Windows, where this file is only collected

    monkeypatch.setattr(mgc, "STORE_WAIT_S", 0.1)
    result = dict(DONE, diff="+work")
    assert cjc.persist_report(two_gates.store_dir(), "a", SECRET, result, line.now)
    left = two_gates.store_dir() / mgc.LOCAL_REPORTS_DIR / "a.json"
    real, failed = fcntl.flock, []

    def flock(*given: object) -> None:
        if failing == "always" or not failed:
            failed.append(True)
            raise OSError(errno.ENOLCK, os.strerror(errno.ENOLCK))
        real(*given)

    with line.gate.changing() as state:
        with monkeypatch.context() as patch:
            patch.setattr(fcntl, "flock", flock)
            assert two_gates.take_local_reports({mgc.LOCAL_NODE}) == 0
            assert two_gates.report(mgc.LOCAL_NODE, "a", SECRET, DONE)[0] == mgc.HTTP_UNAVAILABLE
        line.gate.save(state)
    assert failed and left.is_file()
    assert two_gates.take_local_reports({mgc.LOCAL_NODE}) == 1
    assert line.gate.load()["tasks"]["a"]["diff"] == "+work"


def test_no_job_starts_while_its_start_cannot_be_locked(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    """#1440: without the lock nobody knows whether the task is being ended just then."""
    import fcntl  # not on Windows, where this file is only collected

    line.ask("a")
    folder, real = line.gate.store_dir().stat().st_ino, fcntl.flock

    def flock(handle: object, how: int) -> None:
        number = handle if isinstance(handle, int) else handle.fileno()
        if os.fstat(number).st_ino == folder:
            raise OSError(errno.ENOLCK, os.strerror(errno.ENOLCK))
        real(handle, how)

    with monkeypatch.context() as patch:
        patch.setattr(fcntl, "flock", flock)
        assert line.tick() == 0
    assert line.tick() == 1
    line.work("a")
    assert line.status("a") == mgc.COMPLETED and line.ran == ["a"]


def test_two_gates_and_the_end_of_the_hour_at_once_lose_no_result(tmp_path: Path):
    """#1440: 200 results, each published and taken while two gates look whether its hour is over."""
    state, now = tmp_path / "gate", time.time()
    store, late = state / mgc.STORE_DIR, now + mgc.JOB_LIMIT_S + 1
    store.mkdir(parents=True)
    first, last = (CloudTasks(str(state), clock=lambda at=at: at) for at in (now, late))
    together = threading.Barrier(4)

    def publish(name: str) -> None:
        assert cjc.persist_report(store, name, SECRET, DONE, late)
        cjc._delete_report(state, name)

    def gate(name: str) -> None:
        tasks = CloudTasks(str(state), clock=lambda: late)
        shown(tasks, name)
        tasks.take_local_reports({mgc.LOCAL_NODE})

    def expiry(name: str) -> None:
        tasks = CloudTasks(str(state), clock=lambda: late)
        tasks.expire(tasks.load())

    def at_once(step: Callable[[str], None], name: str) -> None:
        together.wait(30)
        step(name)

    with ThreadPoolExecutor(4) as pool:
        for name in (f"task{number}" for number in range(200)):
            placed(first, name, mgc.LOCAL_NODE, now)
            assert cjc.persist_report(state, name, SECRET, DONE, now)
            list(pool.map(at_once, (publish, gate, gate, expiry), [name] * 4))
            last.take_local_reports({mgc.LOCAL_NODE})
            assert last.load()["tasks"][name]["status"] == mgc.COMPLETED, name


def test_a_state_replaced_while_it_is_read_is_read_in_its_new_form(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
):
    """#2386: a writer's rename between the look at the file and its opening is no changed file."""
    state = tmp_path / "gate"
    (state / mgc.STORE_DIR).mkdir(parents=True)
    tasks = CloudTasks(str(state))
    tasks.save({"environments": {}, "tasks": {"old": {}}})
    real_open, replaced = os.open, []

    def open_after_a_replace(path, *args, **kwargs):
        if Path(path).name == mgc.STATE_FILE and not replaced:
            replaced.append(path)  # the order that the loaded suite makes: look, replace, open
            tasks.save({"environments": {}, "tasks": {"new": {}}})
        return real_open(path, *args, **kwargs)

    monkeypatch.setattr(os, "open", open_after_a_replace)
    assert set(tasks.load()["tasks"]) == {"new"}
    assert replaced


def test_a_late_worker_does_not_run_when_the_store_cannot_be_looked_up_once(
    line: Line, monkeypatch: pytest.MonkeyPatch
):
    """#2035: nobody can say whether the hour is over, so the worker asks again."""
    store = line.box.state / mgc.STORE_DIR
    store.mkdir()
    line.ask("a")
    assert line.tick() == 1
    seen = line.box.file("a").with_suffix(mgc.SEEN)
    seen.write_text(f"{mgc.time.time() - mgc.JOB_LIMIT_S - 10} 0.0 {mgc.UNIT_UP}")
    Clock(monkeypatch)
    with monkeypatch.context() as patch:
        failed = once_failing(patch, store, "hour_is_over")
        line.work("a")
    assert failed and line.ran == []
    assert line.status("a") == mgc.FAILED and line.error("a") == mgc.NO_WORKER


@pytest.mark.parametrize("comes_back", [True, False])
def test_a_worker_in_time_waits_until_its_store_can_be_read(
    line: Line, monkeypatch: pytest.MonkeyPatch, comes_back: bool
):
    """#2035: it runs once that is known, and never when it does not become known in time."""
    line.ask("a")
    assert line.tick() == 1
    clock, real = Clock(monkeypatch), CloudTasks.hour_is_over

    def unread(tasks: CloudTasks, name: str) -> bool:
        if comes_back and clock.now > 0:
            return real(tasks, name)
        raise OSError(errno.EIO, os.strerror(errno.EIO))

    monkeypatch.setattr(CloudTasks, "hour_is_over", unread)
    line.work("a")
    assert line.ran == (["a"] if comes_back else [])
    assert line.status("a") == (mgc.COMPLETED if comes_back else mgc.FAILED)
