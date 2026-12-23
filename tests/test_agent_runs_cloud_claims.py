"""The seams between the queue of agent runs (#1120) and the claims of cloud tasks (#1337).

The gate keeps the tasks and the consumer's own sender is used, so that a report nobody should have
made shows in the task. The units are faked; the worker is the job unit's own entry point.
"""

import errno
import json
import os
import sys
from pathlib import Path

import pytest
from test_agent_runs_cloud import DONE, SECRET, Primary, placed, records_go_stale, shown

from dreamference.admin.jobs import AdminJobs
from dreamference.admin.runner import AdminRunner
from dreamference.node.agent_runs.agent_run import AgentRun
from dreamference.node.agent_runs.live_runs import AUTOMATION
from dreamference.node.agent_runs.primary_runs import RUN_MEMORY, PrimaryRuns
from dreamference.node.agent_runs.run_queue import STATE_FILE
from dreamference.remote import cloud_job_consumer as cjc
from dreamference.remote.cloud_job_consumer import CloudJobConsumer
from dreamference.remote.cloud_task_claims import TaskClaims
from dreamference.remote.cloud_task_storage import DISK_FULL
from dreamference.vllm_server import model_gate_cloud as mgc
from dreamference.vllm_server.model_gate_cloud import CloudTasks

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the spool needs POSIX folders")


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
