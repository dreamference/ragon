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
from dreamference.remote import cloud_job_consumer
from dreamference.remote.cloud_job_consumer import CloudJobConsumer, persist_report
from dreamference.remote.cloud_task_claims import TaskClaims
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
        self.launched: list[str] = []
        self.lost = False
        self.broken = False
        self.failed: list[str] = []
        # The process list is the whole machine's: only the runners a test names are its own.
        self.runners: list[str] = []
        real = getattr(LiveRuns, "_runners", list)
        monkeypatch.setattr(
            LiveRuns,
            "_runners",
            staticmethod(lambda: [run_id for run_id in real() if run_id in self.runners]),
            raising=False,
        )
        self.dies = False
        self.dies_before = False
        self.problem: str | None = None
        self.state = tmp_path / "gate"
        self.state.mkdir()
        (self.state / mgc.CLOUD_FILE).write_text('{"enabled":true}')
        self.reports: list[dict] = []
        self.stamp = 1_000_000_000
        monkeypatch.setattr(AdminJobs, "install_unit", classmethod(lambda _cls, _bin: True))
        monkeypatch.setattr(AdminJobs, "systemctl", classmethod(lambda _cls, a: self.systemctl(a)))
        # What is installed here must not decide a test; the claims' own tests ask the runtime.
        monkeypatch.setattr(cloud_job_consumer, "before_claim", lambda: ("", self.problem))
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
            self.launched.append(self.task(job))
            if self.broken:  # systemd took the start, and the unit fails before its worker runs
                self.failed.append(job)
            elif not self.lost:  # else systemd took the start, and the unit never comes up
                self.active.append(job)
            if self.dies:
                raise KeyboardInterrupt  # the consumer is killed right after the unit started
        if arguments[0] == "stop" and job in self.active:
            self.active.remove(job)
        text = "failed" if job in self.failed else "active" if job in self.active else "inactive"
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
        started = CloudJobConsumer(self.state, admin_bin="/bin/true", sender=sender).tick()[
            "started"
        ]
        self.begin()
        return started

    def begin(self) -> None:
        """The worker of each unit that is up takes its job, as the unit's own entry point does."""
        for job in self.active:
            AdminJobs.update(job, lambda record: record.update(state="running") or True)
            cloud_job_consumer._take_job(self.state, self.task(job))

    def end(self, name: str) -> None:
        job = next(job for job in self.active if self.task(job) == name)
        self.active.remove(job)
        TaskClaims(self.state).drop(name)  # the worker does it when its report and folders are done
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
    records_go_stale(monkeypatch)
    for _ in range(3):
        primary.tick()
        for name in primary.running():
            assert not primary.file(name).exists()
            primary.end(name)
    assert primary.launched == ["a", "b"], "each ran once, the first first"


def records_go_stale(monkeypatch: pytest.MonkeyPatch) -> None:
    later = AdminJobs.now() + QUEUED_GRACE + timedelta(seconds=1)
    monkeypatch.setattr(AdminJobs, "now", classmethod(lambda _cls: later))


def test_a_unit_that_never_comes_up_after_its_start_costs_the_task_no_place(
    primary: Primary, monkeypatch: pytest.MonkeyPatch
):
    primary.limit(1)
    primary.ask("a", "b")
    primary.lost = True
    primary.tick()
    primary.lost = False
    assert primary.tick() == 0 and primary.launched == ["a"], "it may still come up"
    records_go_stale(monkeypatch)
    primary.tick()
    assert primary.running() == ["a"] and primary.launched == ["a", "a"]
    primary.end("a")
    primary.tick()
    assert primary.launched == ["a", "a", "b"]


def test_an_automation_does_not_overtake_a_task_that_never_launched(
    primary: Primary, monkeypatch: pytest.MonkeyPatch
):
    primary.limit(1)
    primary.ask("a")
    cut_off(primary, primary.tick)
    assert primary.tick() == 0
    records_go_stale(monkeypatch)
    queue = PrimaryRuns.queue()
    assert queue.add(AgentRun("auto", AUTOMATION, RUN_MEMORY, 1.0))
    assert queue.start(lambda _run: True, mine=lambda run: run.run_id == "auto") == []
    assert primary.tick() == 1 and primary.running() == ["a"]


def test_a_unit_that_comes_up_during_the_look_leaves_no_ghost_in_the_line(
    primary: Primary, monkeypatch: pytest.MonkeyPatch
):
    """The queue saw no unit, the consumer sees it, the worker takes the job: nobody asks again."""
    primary.limit(1)
    primary.ask("a")
    primary.lost = True
    begun = LiveRuns.begun

    def comes_up(live: LiveRuns, run: AgentRun) -> bool:
        seen = begun(live, run)
        if not primary.active:
            primary.active.append(AdminJobs.records()[0]["id"])
        return seen

    monkeypatch.setattr(LiveRuns, "begun", comes_up)
    assert primary.tick() == 1 and not primary.file("a").exists()
    primary.end("a")
    primary.tick()
    queue = PrimaryRuns.queue()
    assert queue.add(AgentRun("auto", AUTOMATION, RUN_MEMORY, 1.0))
    started = queue.start(lambda _run: True, mine=lambda run: run.run_id == "auto")
    assert [run.run_id for run in started] == ["auto"]


@pytest.mark.parametrize("seen", [True, False])
def test_a_unit_that_comes_up_after_its_consumer_died_runs_once(primary: Primary, seen: bool):
    """The unit is up at the next look, or it has run and ended before anybody looked."""
    primary.limit(1)
    primary.ask("a", "b")
    cut_off(primary, primary.tick)
    assert primary.tick() == 0
    job = next(r["id"] for r in AdminJobs.records() if r["inputs"]["task_id"] == "a")
    primary.active.append(job)
    if seen:
        assert primary.tick() == 1 and primary.running() == ["a"]
    primary.end("a")
    primary.tick()
    primary.tick()
    assert primary.launched == ["b"], "a was never started again"
    assert primary.running() == ["b"] and not primary.file("a").exists()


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
    primary.tick()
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
    primary.file("a").unlink()  # its worker has it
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
        (mgc.WAIT_LIMIT_S - 50, mgc.RUNNING, True),
        (mgc.WAIT_LIMIT_S, mgc.RUNNING, False),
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
    primary.file("a").unlink()  # its worker has it
    # The gate is back 100 seconds after the start, and the primary was down for 300 more later on.
    task.update(paused_s=1200.0 + 1100.0 + 300.0, paused_at=None)
    tasks.save(state)
    clock[0] = 6000.0 + 400.0 + mgc.JOB_LIMIT_S - 1
    assert shown(tasks, "a") == mgc.RUNNING
    clock[0] += 1
    assert shown(tasks, "a") == mgc.FAILED and "in time" in tasks.load()["tasks"]["a"]["error"]


def test_the_note_of_a_start_outlives_the_hour_of_a_task_whose_clock_stood(primary: Primary):
    primary.ask("a")
    primary.tick()
    note = primary.state / mgc.SPOOL_DIR / ("a" + mgc.SEEN)
    now = mgc.time.time()
    os.utime(note, (now - 2 * mgc.JOB_LIMIT_S, now - 2 * mgc.JOB_LIMIT_S))
    primary.ask("b")
    assert note.exists()


SECRET = "s" * 40
DONE = {"status": mgc.COMPLETED, "turns": [], "diff": "", "error": None}


def placed(tasks: CloudTasks, name: str, node: str, created: float) -> None:
    """Keep a running task in the gate's store, as a dispatch leaves it."""
    state = tasks.load()
    state["tasks"][name] = {
        "id": name,
        "user": "u",
        "status": mgc.RUNNING,
        "node_id": node,
        "report_digest": mgc.digest(SECRET),
        "created_at": created,
        "updated_at": created,
        "last_up_at": created,
        "paused_at": None,
        "paused_s": 0.0,
    }
    tasks.save(state)


def shown(tasks: CloudTasks, name: str) -> str:
    """The status a user reads."""
    state = tasks.load()
    tasks.expire(state)
    return state["tasks"][name]["status"]


class Pair:
    """A connected secondary with an old job in its spool, and the primary that owns the task."""

    def __init__(self, box: Primary, folder: Path) -> None:
        self.box, self.now = box, mgc.time.time()
        folder.mkdir()
        self.up = True
        self.owner = CloudTasks(str(folder), clock=lambda: self.now)
        placed(self.owner, "a", "sec-1", self.now)
        box.ask("a")
        os.utime(box.file("a"), (self.now, self.now))
        (box.state / "placement.json").write_text(
            """{"node_id": "sec-1", "role": "secondary", "capacity": 4, "key": "%s", "primary":
            {"node_id": "pri-1", "host": "127.0.0.1", "port": 1, "server_name": "pri-1",
            "ca_file": "ca.pem"}}"""
            % ("ab" * 32)
        )

    def send(self, _state: Path, envelope: dict) -> int:
        """What the signed call to the primary answers; 0 when it is away."""
        if not self.up:
            return 0
        name, secret = envelope["task_id"], envelope["secret"]
        return self.owner.report("sec-1", name, secret, envelope["report"])[0]

    def tick(self) -> list[str]:
        consumer = CloudJobConsumer(
            self.box.state, admin_bin="/bin/true", sender=self.send, clock=lambda: self.now
        )
        consumer.tick()
        return self.box.running()

    def result(self) -> int:
        envelope = {"task_id": "a", "secret": SECRET, "report": DONE}
        return self.send(self.box.state, envelope)


def test_a_node_starts_no_job_that_its_primary_has_shown_as_failed(
    primary: Primary, tmp_path: Path
):
    pair = Pair(primary, tmp_path / "owner")
    pair.now += 65 * 60
    assert shown(pair.owner, "a") == mgc.FAILED
    assert pair.tick() == []
    assert not primary.file("a").exists(), "nobody waits for it"


def test_a_job_that_starts_late_on_a_node_has_its_whole_hour(primary: Primary, tmp_path: Path):
    pair = Pair(primary, tmp_path / "owner")
    pair.now += mgc.JOB_LIMIT_S - 60
    assert pair.tick() == ["a"]
    pair.now += mgc.JOB_LIMIT_S - 1
    assert shown(pair.owner, "a") == mgc.RUNNING
    assert pair.result() == mgc.HTTP_OK
    assert shown(pair.owner, "a") == mgc.COMPLETED


def test_a_node_waits_for_the_word_of_its_primary(primary: Primary, tmp_path: Path):
    pair = Pair(primary, tmp_path / "owner")
    pair.up = False
    pair.now += 60
    assert pair.tick() == [] and primary.file("a").exists()
    # The primary stops the task's clock while the node is away, so the node's own count says nothing.
    state = pair.owner.load()
    state["tasks"]["a"]["paused_at"] = pair.now
    pair.owner.save(state)
    pair.now += mgc.WAIT_LIMIT_S
    assert pair.tick() == [] and primary.file("a").exists()
    pair.up = True
    assert pair.tick() == ["a"]
    assert pair.result() == mgc.HTTP_OK


class Day:
    """A task of this primary that has waited until shortly before its day ends."""

    def __init__(self, box: Primary) -> None:
        self.box, self.now = box, mgc.time.time()
        self.gate = CloudTasks(str(box.state), clock=lambda: self.now)
        placed(self.gate, "a", mgc.LOCAL_NODE, self.now - mgc.WAIT_LIMIT_S + 50)
        box.ask("a")

    def tick(self) -> int:
        return CloudJobConsumer(
            self.box.state, admin_bin="/bin/true", clock=lambda: self.now
        ).tick()["started"]


def test_a_task_whose_start_was_claimed_is_not_ended_by_the_day(primary: Primary):
    """The consumer dies between the claim and the unit, and the day ends before it is back."""
    day = Day(primary)
    primary.dies_before = True
    with pytest.raises(KeyboardInterrupt):
        day.tick()
    primary.dies_before = False
    day.now += 60
    assert primary.file("a").exists()
    assert shown(day.gate, "a") == mgc.RUNNING


def cut_off(box: Primary, tick) -> None:
    """The consumer dies between the claim and the unit."""
    box.dies_before = True
    with pytest.raises(KeyboardInterrupt):
        tick()
    box.dies_before = False
    assert box.running() == []


def test_a_claim_without_a_unit_leaves_the_task_its_day_and_its_hour(
    primary: Primary, monkeypatch: pytest.MonkeyPatch
):
    day = Day(primary)
    day.now -= mgc.WAIT_LIMIT_S / 2
    cut_off(primary, day.tick)
    day.now += 61 * 60
    assert shown(day.gate, "a") == mgc.RUNNING, "it never started"
    later = AdminJobs.now() + timedelta(minutes=61)
    monkeypatch.setattr(AdminJobs, "now", classmethod(lambda _cls: later))
    assert day.tick() == 1 and primary.running() == ["a"]
    primary.file("a").unlink()  # its worker has it
    day.now += mgc.JOB_LIMIT_S - 1
    assert shown(day.gate, "a") == mgc.RUNNING, "its hour begins with its unit"
    day.now += 1
    assert shown(day.gate, "a") == mgc.FAILED
    assert "in time" in day.gate.load()["tasks"]["a"]["error"]


def test_a_claim_without_a_unit_ends_as_a_wait_when_the_day_is_over(primary: Primary):
    day = Day(primary)
    cut_off(primary, day.tick)
    day.now += mgc.JOB_LIMIT_S - 1
    assert shown(day.gate, "a") == mgc.RUNNING, "its unit may be up"
    day.now += 1
    assert shown(day.gate, "a") == mgc.FAILED
    assert day.gate.load()["tasks"]["a"]["error"] == mgc.NO_PLACE
    assert day.tick() == 0 and not primary.file("a").exists()


def test_a_node_that_dies_before_the_unit_leaves_the_task_its_day(primary: Primary, tmp_path: Path):
    pair = Pair(primary, tmp_path / "owner")
    came = pair.now
    cut_off(primary, pair.tick)
    pair.now += 61 * 60
    assert shown(pair.owner, "a") == mgc.RUNNING, "it never started"
    ask = {"task_id": "a", "secret": SECRET, "report": {"status": mgc.STARTING}}
    assert pair.send(primary.state, ask) == mgc.HTTP_OK
    pair.now = came + mgc.WAIT_LIMIT_S
    assert pair.send(primary.state, ask) == mgc.HTTP_CONFLICT, "asking does not lengthen the day"
    assert shown(pair.owner, "a") == mgc.FAILED
    assert pair.owner.load()["tasks"]["a"]["error"] == mgc.NO_PLACE


def test_the_hour_of_a_nodes_job_begins_once_when_its_unit_is_up(primary: Primary, tmp_path: Path):
    pair = Pair(primary, tmp_path / "owner")
    assert pair.tick() == ["a"]
    pair.now += mgc.JOB_LIMIT_S - 1
    again = {"task_id": "a", "secret": SECRET, "report": {"status": mgc.STARTED}}
    assert pair.send(primary.state, again) == mgc.HTTP_OK
    assert shown(pair.owner, "a") == mgc.RUNNING
    pair.now += 1
    assert shown(pair.owner, "a") == mgc.FAILED
    assert "did not finish in time" in pair.owner.load()["tasks"]["a"]["error"]


def test_a_unit_on_a_node_that_never_takes_its_job_is_stopped_at_its_hour(
    primary: Primary, tmp_path: Path
):
    """#1597: the primary ends the task by its own clock, and the node leaves no unit behind."""
    pair = Pair(primary, tmp_path / "owner")
    assert pair.tick() == ["a"]
    for _ in range(3):
        pair.now += mgc.JOB_LIMIT_S / 4
        assert pair.tick() == ["a"] and shown(pair.owner, "a") == mgc.RUNNING
    pair.now += mgc.JOB_LIMIT_S / 4
    assert pair.tick() == [] and not primary.file("a").exists()
    assert shown(pair.owner, "a") == mgc.FAILED and primary.launched == ["a"]


@pytest.mark.parametrize(
    ("status", "error"), [(mgc.PENDING, mgc.NOT_TAKEN), (mgc.RUNNING, mgc.NO_START)]
)
def test_a_task_without_a_known_start_is_not_said_to_have_run(
    primary: Primary, status: str, error: str
):
    gate = CloudTasks(str(primary.state))
    placed(gate, "a", mgc.LOCAL_NODE, mgc.time.time() - mgc.JOB_LIMIT_S)
    state = gate.load()
    state["tasks"]["a"]["status"] = status
    gate.save(state)
    gate.expire(state)
    assert state["tasks"]["a"]["status"] == mgc.FAILED
    assert state["tasks"]["a"]["error"] == error


def test_the_day_does_not_end_a_task_while_its_start_is_decided(primary: Primary):
    fcntl = pytest.importorskip("fcntl")
    day = Day(primary)
    day.now += 60
    descriptor = os.open(day.gate.store_dir(), os.O_RDONLY)
    try:
        fcntl.flock(descriptor, fcntl.LOCK_EX)
        assert shown(day.gate, "a") == mgc.RUNNING, "the next look decides"
    finally:
        os.close(descriptor)
    assert shown(day.gate, "a") == mgc.FAILED
    assert day.tick() == 0 and not primary.file("a").exists()


def test_a_start_that_did_not_happen_takes_nothing_from_the_wait(primary: Primary, monkeypatch):
    now = [mgc.time.time()]
    gate = CloudTasks(str(primary.state), clock=lambda: now[0])
    placed(gate, "a", mgc.LOCAL_NODE, now[0])
    primary.ask("a")
    consumer = CloudJobConsumer(primary.state, admin_bin="/bin/true", clock=lambda: now[0])

    def full(*_args: object, **_kwargs: object) -> None:
        raise OSError("disk full")

    with monkeypatch.context() as patch:
        patch.setattr(AdminJobs, "start", full)
        assert consumer.tick()["started"] == 0
    primary.free = 0
    for _ in range(3):
        now[0] += mgc.JOB_LIMIT_S - 60
        assert consumer.tick()["started"] == 0
        assert shown(gate, "a") == mgc.RUNNING, "it waits again"
    primary.free = 1000 * GIB
    assert consumer.tick()["started"] == 1


def test_a_long_outage_after_a_long_wait_loses_no_result(primary: Primary):
    now = [mgc.time.time()]
    gate = CloudTasks(str(primary.state), clock=lambda: now[0])
    placed(gate, "a", mgc.LOCAL_NODE, now[0])
    primary.ask("a")
    now[0] += 2 * mgc.JOB_LIMIT_S
    consumer = CloudJobConsumer(primary.state, admin_bin="/bin/true", clock=lambda: now[0])
    assert consumer.tick()["started"] == 1
    note = primary.state / mgc.SPOOL_DIR / ("a" + mgc.SEEN)
    os.utime(note, (now[0], now[0]))
    now[0] += 600
    gate.sync_away(set())
    now[0] += mgc.WAIT_LIMIT_S + mgc.JOB_LIMIT_S  # the primary is down
    gate.note_restart()
    gate.sync_away(set())
    job = {"task_id": "b", "repo_url": "https://example.com/repo.git", "branch": "main"}
    assert gate.spool({**job, "setup_script": "", "prompt": "Fix it", "report_secret": SECRET})
    assert shown(gate, "a") == mgc.RUNNING, "it has run for ten minutes"
    assert persist_report(gate.store_dir(), "a", SECRET, DONE, now[0])
    assert gate.take_local_reports({mgc.LOCAL_NODE}) == 1
    assert shown(gate, "a") == mgc.COMPLETED
    now[0] += mgc.WAIT_LIMIT_S + 1
    assert gate.spool(
        {**job, "task_id": "c", "setup_script": "", "prompt": "x", "report_secret": SECRET}
    )
    assert not note.exists(), "an ended task keeps no note"


def test_a_waiting_run_is_not_its_own_reason_to_wait_where_processes_cannot_be_listed(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
):
    monkeypatch.setattr(live_runs, "PROC", tmp_path / "none")
    monkeypatch.setattr(live_runs, "PS", ("no-such-program",))
    assert LiveRuns().used(AgentRun("run-1", AUTOMATION, RUN_MEMORY, 1.0)) is None
