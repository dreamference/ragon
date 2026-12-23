"""Cloud tasks wait in the primary's one queue of agent runs (tracker #1120, part 2)."""

import os
import subprocess
import sys
import uuid
from datetime import timedelta
from pathlib import Path

import pytest

from dreamference.admin.jobs import QUEUED_GRACE, AdminJobs
from dreamference.config import AdminSettings
from dreamference.node.agent_runs import live_runs
from dreamference.node.agent_runs.agent_run import AgentRun
from dreamference.node.agent_runs.live_runs import AUTOMATION, LiveRuns
from dreamference.node.agent_runs.primary_runs import RUN_MEMORY, PrimaryRuns
from dreamference.node.agent_runs.run_queue import STARTER_GONE_S
from dreamference.remote.cloud_job_consumer import CloudJobConsumer
from dreamference.vllm_server import model_gate_cloud as mgc
from dreamference.vllm_server.model_gate_cloud import CloudTasks

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="the spool needs POSIX folders")
GIB = 1024**3


class Primary:
    """A primary with a gate folder and faked units: a started unit is active until `end`."""

    def __init__(self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
        monkeypatch.setenv("HOME", str(tmp_path / "home"))
        self.config = tmp_path / "config.toml"
        self.free = 1000 * GIB
        self.active: list[str] = []
        self.dies = False
        self.dies_before = False
        self.state = tmp_path / "gate"
        self.state.mkdir()
        (self.state / mgc.CLOUD_FILE).write_text('{"enabled":true}')
        self.reports: list[dict] = []
        self.stamp = 1_000_000_000
        monkeypatch.setattr(AdminJobs, "install_unit", classmethod(lambda _cls, _bin: True))
        monkeypatch.setattr(AdminJobs, "systemctl", classmethod(lambda _cls, a: self.systemctl(a)))
        monkeypatch.setattr(PrimaryRuns, "available", staticmethod(lambda: self.free))
        monkeypatch.setattr(PrimaryRuns, "others", staticmethod(list))
        monkeypatch.setattr(
            PrimaryRuns,
            "limit",
            staticmethod(lambda: AdminSettings.value("server", "maxAgentRuns", self.config)),
        )

    def systemctl(self, arguments: list[str]) -> subprocess.CompletedProcess[str]:
        job = arguments[-1].removeprefix("ragon-admin-job@").removesuffix(".service")
        if arguments[0] == "start":
            assert self.task(job) not in self.running(), "started twice"
            if self.dies_before:
                raise KeyboardInterrupt  # the consumer is killed: a record, and no unit
            self.active.append(job)
            if self.dies:
                raise KeyboardInterrupt  # the consumer is killed right after the unit started
        text = "active" if job in self.active else "inactive"
        return subprocess.CompletedProcess(
            arguments, 0, f"{text}\n" if arguments[0] == "is-active" else "", ""
        )

    @staticmethod
    def task(job: str) -> str:
        record = AdminJobs.read(job)
        assert record is not None
        return record["inputs"]["task_id"]

    def running(self) -> list[str]:
        return [self.task(job) for job in self.active]

    def ask(self, *names: str) -> None:
        for name in names:
            assert CloudTasks(str(self.state)).spool(
                {
                    "task_id": name,
                    "repo_url": "https://example.com/repo.git",
                    "branch": "main",
                    "setup_script": "",
                    "prompt": "Fix it",
                    "report_secret": "s" * 40,
                }
            )
            self.stamp += 1
            now = self.file(name).stat().st_mtime_ns
            os.utime(self.file(name), ns=(now, now - 10**12 + self.stamp))

    def file(self, name: str) -> Path:
        return self.state / mgc.SPOOL_DIR / f"{name}.json"

    def tick(self) -> int:
        """One run of the timer: a new process each time."""
        sender = lambda _state, envelope: self.reports.append(envelope) or 200  # noqa: E731
        return CloudJobConsumer(self.state, admin_bin="/bin/true", sender=sender).tick()["started"]

    def end(self, name: str) -> None:
        job = next(job for job in self.active if self.task(job) == name)
        self.active.remove(job)
        AdminJobs.finish(job, "done", {"ok": True})

    def limit(self, most: int) -> None:
        assert "error" not in AdminSettings.set("server", {"maxAgentRuns": most}, self.config)


@pytest.fixture
def primary(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Primary:
    return Primary(tmp_path, monkeypatch)


def test_tasks_over_the_cap_wait_in_order_of_arrival_and_start_when_one_ends(primary: Primary):
    primary.limit(2)
    primary.ask("z", "y", "x", "a")
    assert primary.tick() == 2
    assert primary.running() == ["z", "y"]
    assert not primary.file("z").exists() and primary.file("x").exists()
    assert primary.tick() == 0
    primary.end("z")
    assert primary.tick() == 1
    assert primary.running() == ["y", "x"], "x came before a"
    primary.end("y")
    primary.tick()
    assert primary.running() == ["x", "a"]
    assert not list((primary.state / mgc.SPOOL_DIR).glob("*.json")) and not primary.reports


def test_a_lower_limit_in_admin_holds_from_the_next_start(primary: Primary):
    primary.ask("a", "b")
    primary.tick()
    primary.ask("c")
    primary.limit(1)
    primary.tick()
    assert primary.running() == ["a", "b"], "no run is stopped"
    primary.end("a")
    primary.tick()
    assert primary.running() == ["b"]
    primary.end("b")
    primary.tick()
    assert primary.running() == ["c"]


def test_the_memory_check_still_refuses(primary: Primary):
    primary.ask("a", "b")
    primary.free = 15 * GIB
    assert primary.tick() == 0
    primary.free = 16 * GIB
    primary.tick()
    assert primary.running() == ["a"], "a may still take its whole 8 GiB"
    template = Path(AdminJobs.start.__func__.__code__.co_filename).parent / "units"
    assert "MemoryMax=8G" in (template / "ragon-admin-job@.service").read_text()
    assert RUN_MEMORY == 8 * GIB


def test_a_consumer_that_dies_right_after_the_start_leaves_no_uncounted_run(primary: Primary):
    primary.limit(1)
    primary.ask("a", "b")
    primary.dies = True
    with pytest.raises(KeyboardInterrupt):
        primary.tick()
    primary.dies = False
    assert [run.run_id for run in PrimaryRuns.queue().waiting()] == ["a", "b"], "nothing written"
    primary.tick()
    assert primary.running() == ["a"], "counted, not started again, and b waits"
    assert not primary.file("a").exists()
    primary.end("a")
    primary.tick()
    assert primary.running() == ["b"]


def test_a_job_that_ran_and_is_still_spooled_is_not_run_again(primary: Primary):
    primary.ask("a")
    primary.dies = True
    with pytest.raises(KeyboardInterrupt):
        primary.tick()
    primary.dies = False
    primary.end("a")
    assert primary.tick() == 0
    assert primary.running() == [] and not primary.file("a").exists() and not primary.reports


def test_a_consumer_that_dies_before_the_start_loses_no_task(primary: Primary, monkeypatch):
    primary.ask("a")

    def dies(*_args: object, **_kwargs: object) -> None:
        raise KeyboardInterrupt

    with monkeypatch.context() as patch:
        patch.setattr(AdminJobs, "start", dies)
        with pytest.raises(KeyboardInterrupt):
            primary.tick()
    assert primary.file("a").exists()
    primary.tick()
    assert primary.running() == ["a"]


def test_a_consumer_that_dies_between_the_record_and_the_unit_loses_no_task(
    primary: Primary, monkeypatch: pytest.MonkeyPatch
):
    primary.limit(1)
    primary.ask("a", "b")
    primary.dies_before = True
    with pytest.raises(KeyboardInterrupt):
        primary.tick()
    primary.dies_before = False
    assert primary.tick() == 0, "the unit may still come up"
    assert primary.file("a").exists() and primary.running() == []
    later = AdminJobs.now() + QUEUED_GRACE + timedelta(seconds=1)
    monkeypatch.setattr(AdminJobs, "now", classmethod(lambda _cls: later))
    for _ in range(3):
        primary.tick()
        for name in primary.running():
            assert not primary.file(name).exists()
            primary.end(name)
    done = [
        record["inputs"]["task_id"] for record in AdminJobs.records() if record["state"] == "done"
    ]
    assert sorted(done) == ["a", "b"], "each ran once"


def test_a_task_waits_for_an_automation_that_came_first(primary: Primary):
    primary.limit(1)
    assert PrimaryRuns.queue().add(AgentRun("auto", AUTOMATION, RUN_MEMORY, 1.0))
    primary.ask("a")
    assert primary.tick() == 0
    assert [run.run_id for run in PrimaryRuns.queue().waiting()] == ["auto", "a"]


def test_a_run_whose_starter_has_gone_holds_nobody_up(primary: Primary, monkeypatch):
    assert PrimaryRuns.queue().add(AgentRun("auto", AUTOMATION, RUN_MEMORY, 1.0))
    later = mgc.time.time() + STARTER_GONE_S + 1
    monkeypatch.setattr(PrimaryRuns, "clock", staticmethod(lambda: later))
    primary.ask("a")
    assert primary.tick() == 1
    assert [run.run_id for run in PrimaryRuns.queue().waiting()] == ["auto"], "it keeps its place"


def test_a_running_automation_counts_and_its_end_frees_the_place(primary: Primary):
    """A real process with the runner's arguments, started by nobody the queue knows."""
    primary.limit(1)
    run_id = f"auto-{uuid.uuid4()}"  # the process list is the whole machine's
    PrimaryRuns.queue().add(AgentRun(run_id, AUTOMATION, RUN_MEMORY, 1.0))
    command = [sys.executable, "-c", "import time; print('up', flush=True); time.sleep(60)"]
    with subprocess.Popen([*command, run_id], stdout=subprocess.PIPE, text=True) as runner:
        assert runner.stdout is not None and runner.stdout.readline() == "up\n"
        try:
            assert LiveRuns().used(AgentRun(run_id, AUTOMATION, 1, 0.0)) == 0
            assert LiveRuns().used(AgentRun(run_id + "-2", AUTOMATION, 1, 0.0)) is None
            primary.ask("a")
            assert primary.tick() == 0
        finally:
            runner.kill()
    assert primary.tick() == 1


def test_a_waiting_task_does_not_run_out_of_time(primary: Primary):
    clock = [1000.0]
    tasks = CloudTasks(str(primary.state), clock=lambda: clock[0])
    task = {"id": "a", "status": mgc.RUNNING, "created_at": 1000.0, "updated_at": 1000.0}
    state = {"environments": {}, "tasks": {"a": task}}
    primary.ask("a")
    clock[0] += 5 * mgc.JOB_LIMIT_S
    tasks.expire(state)
    assert task["status"] == mgc.RUNNING, "it waits for its place"
    consumer = CloudJobConsumer(primary.state, admin_bin="/bin/true", clock=lambda: clock[0])
    assert consumer.tick()["started"] == 1
    clock[0] += mgc.JOB_LIMIT_S - 1
    tasks.expire(state)
    assert task["status"] == mgc.RUNNING, "its hour begins with its start"
    clock[0] += 1
    tasks.expire(state)
    assert task["status"] == mgc.FAILED and "in time" in task["error"]


def test_a_task_that_never_finds_room_ends_after_a_day(primary: Primary):
    clock = [1000.0]
    task = {"id": "a", "status": mgc.RUNNING, "created_at": 1000.0, "updated_at": 1000.0}
    primary.ask("a")
    clock[0] += mgc.WAIT_LIMIT_S
    CloudTasks(str(primary.state), clock=lambda: clock[0]).expire(
        {"environments": {}, "tasks": {"a": task}}
    )
    assert task["status"] == mgc.FAILED and task["error"] == mgc.NO_PLACE
    late = mgc.time.time() + mgc.WAIT_LIMIT_S
    CloudJobConsumer(primary.state, admin_bin="/bin/true", clock=lambda: late).tick()
    assert not primary.file("a").exists() and primary.running() == [], "no task of this machine"


@pytest.mark.parametrize(
    ("waited", "status", "starts"),
    [
        (mgc.WAIT_LIMIT_S - 2 * mgc.LAST_START_S, mgc.RUNNING, True),
        (mgc.WAIT_LIMIT_S - 1, mgc.RUNNING, False),
        (mgc.WAIT_LIMIT_S + 1800, mgc.FAILED, False),
        (5.0, mgc.FAILED, False),
    ],
)
def test_a_place_that_comes_too_late_starts_no_task_that_the_gate_has_ended(
    primary: Primary, waited: float, status: str, starts: bool
):
    now = mgc.time.time()
    tasks = CloudTasks(str(primary.state))
    task = {"id": "a", "status": status, "created_at": now - waited, "updated_at": now}
    tasks.save({"environments": {}, "tasks": {"a": task}})
    primary.ask("a")
    assert primary.tick() == int(starts)
    assert primary.running() == (["a"] if starts else [])
    assert primary.file("a").exists() == (status == mgc.RUNNING and not starts)


def test_the_time_a_waiting_tasks_clock_stood_does_not_lengthen_its_hour(primary: Primary):
    clock = [1000.0]
    tasks = CloudTasks(str(primary.state), clock=lambda: clock[0])
    task = {"id": "a", "status": mgc.RUNNING, "created_at": 1000.0, "updated_at": 1000.0}
    state = {"environments": {}, "tasks": {"a": task}}
    primary.ask("a")
    task.update(paused_s=1200.0, paused_at=5000.0)
    clock[0] = 6000.0
    tasks.save(state)
    consumer = CloudJobConsumer(primary.state, admin_bin="/bin/true", clock=lambda: clock[0])
    assert consumer.tick()["started"] == 1
    # The gate is back 100 seconds after the start, and the primary was down for 300 more later on.
    task.update(paused_s=1200.0 + 1100.0 + 300.0, paused_at=None)
    clock[0] = 6000.0 + 400.0 + mgc.JOB_LIMIT_S - 1
    tasks.expire(state)
    assert task["status"] == mgc.RUNNING
    clock[0] += 1
    tasks.expire(state)
    assert task["status"] == mgc.FAILED and "in time" in task["error"]


def test_the_note_of_a_start_outlives_the_hour_of_a_task_whose_clock_stood(primary: Primary):
    primary.ask("a")
    primary.tick()
    note = primary.state / mgc.SPOOL_DIR / ("a" + mgc.SEEN)
    now = mgc.time.time()
    os.utime(note, (now - 2 * mgc.JOB_LIMIT_S, now - 2 * mgc.JOB_LIMIT_S))
    primary.ask("b")
    assert note.exists()


def test_a_waiting_run_is_not_its_own_reason_to_wait_where_processes_cannot_be_listed(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
):
    monkeypatch.setattr(live_runs, "PROC", tmp_path / "none")
    monkeypatch.setattr(live_runs, "PS", ("no-such-program",))
    assert LiveRuns().used(AgentRun("run-1", AUTOMATION, RUN_MEMORY, 1.0)) is None
