"""Whether an agent run runs now and how much memory it uses, asked of the machine for each kind."""

import os
import re
import subprocess
from pathlib import Path
from typing import Any, Final

from dreamference.admin.jobs import (
    ENDED_UNIT_STATES,
    OPEN_STATES,
    QUEUED_GRACE,
    STATE_RUNNING,
    UNIT_ACTIVE,
    UNIT_FAILED,
    AdminJobs,
)
from dreamference.node.agent_runs.agent_run import AgentRun
from dreamference.node.agent_runs.job_records import JobRecords
from dreamference.vllm_server.model_gate_cloud import SPOOL_DIR

CLOUD: Final[str] = "cloud"
AUTOMATION: Final[str] = "automation"
UNREAD: Final[str] = "unread"  # a job whose record cannot be read now; its id is the job's
RUN_MEMORY: Final[int] = 8 * 1024**3  # `MemoryMax` of the admin job unit and of an automation
AUTOMATION_SCOPE: Final[str] = "ragon-automation-{}.scope"
# `RUNNER_NAME` of `ragon-rs/automations-sched`, or `ragon automations run-one`; then the run's id.
RUNNER: Final[re.Pattern[str]] = re.compile(r"ragon-automation-run-one(\.exe)?")
RUN_ONE: Final[str] = "run-one"
PROC: Final[Path] = Path("/proc")
PS: Final[tuple[str, ...]] = ("ps", "-axww", "-o", "command=")
ASK_TIMEOUT_S: Final[float] = 10.0
# The clear answers to "which start of this unit waits": systemd's, and those of `NativeJobUnits`, which
# has no waiting starts and says that the unit has ended. Any other answer says nothing.
NO_START_WAITS: Final[tuple[tuple[int, str], ...]] = (
    (0, ""),
    (0, "0"),
    (3, "inactive"),
    (3, "failed"),
)


class LiveRuns:
    """One look at the running agent runs, for one pass over the queue under its lock.

    Every starter can ask for every kind, also for a run that another process launched and died
    before it wrote anything down.
    """

    def __init__(self) -> None:
        """Nothing is read before the first question."""
        self._cloud: dict[str, str] | None = None
        self._unread: list[str] = []

    def now(self) -> list[AgentRun]:
        """Every run of these kinds that the machine shows, whether or not a queue knows it.

        A version from before the queue told no queue of the runs it started. The time each was
        asked for is not known.
        """
        jobs = self._cloud_jobs()
        found = [
            *((task_id, CLOUD) for task_id in jobs),
            *((job_id, UNREAD) for job_id in self._unread),
            *((run_id, AUTOMATION) for run_id in self._runners()),
        ]
        return [AgentRun(run_id, kind, RUN_MEMORY, 0.0) for run_id, kind in found]

    def used(self, run: AgentRun) -> int | None:
        """The memory the run uses in bytes, 0 when unknown, None when it does not run."""
        if run.kind == CLOUD:
            return self._cloud_used(run.run_id)
        if run.kind == AUTOMATION:
            return self._automation_used(run.run_id)
        if run.kind == UNREAD:
            self._cloud_jobs()
            return self._unread_used(run.run_id) if run.run_id in self._unread else None
        return None

    def launched(self, task_id: str, job_id: str) -> None:
        """Note a cloud task launched in this pass, so that the job records are read once."""
        self._cloud_jobs()[task_id] = job_id

    def begun(self, run: AgentRun) -> bool:
        """Whether a run that `used` counts has really begun, so that it never waits again.

        A cloud task counts from its record on. It has begun once its worker has taken its job out of
        the spool: until then a restart of the machine makes it wait again. An automation counts only
        while its runner lives.
        """
        if run.kind != CLOUD:
            return True
        job_id = self._cloud_jobs().get(run.run_id)
        if job_id is None:
            return False
        try:
            record = JobRecords.read(job_id) or {}
            if record.get("state") != STATE_RUNNING:
                return False
            spool = Path(str(record["inputs"].get("state_dir"))) / SPOOL_DIR
            (spool / f"{run.run_id}.json").lstat()
        except FileNotFoundError:
            return True
        except OSError:
            pass  # not known now: it keeps its place in line, and is counted
        return False

    def up(self, task_id: str) -> bool:
        """Whether the unit of a cloud task is up; its worker may not have the job yet."""
        job_id = self._cloud_jobs().get(task_id)
        return job_id is not None and AdminJobs.unit_state(job_id) == UNIT_ACTIVE

    def _cloud_jobs(self) -> dict[str, str]:
        """The job of each cloud task whose record is open."""
        if self._cloud is None:
            records, self._unread = JobRecords.all()
            self._cloud = {
                str(record["inputs"].get("task_id")): str(record["id"])
                for record in records
                if self._is_open(record)
            }
        return self._cloud

    @staticmethod
    def _is_open(record: dict[str, Any]) -> bool:
        return (
            record.get("action") == AdminJobs.CLOUD_JOB_ACTION
            and record.get("state") in OPEN_STATES
            and isinstance(record.get("inputs"), dict)
        )

    def _cloud_used(self, task_id: str) -> int | None:
        job_id = self._cloud_jobs().get(task_id)
        if job_id is None:
            return None
        try:
            record = JobRecords.read(job_id)
        except OSError:
            return self._memory(AdminJobs.unit_name(job_id))  # it was open a moment ago
        if record is None or not self._is_open(record) or AdminJobs.is_stale(record):
            return None
        return self._memory(AdminJobs.unit_name(job_id))

    @classmethod
    def _unread_used(cls, job_id: str) -> int | None:
        """A job that nobody can name counts as an agent run while it runs or may still start."""
        unit = AdminJobs.unit_state(job_id)
        ended = unit in ENDED_UNIT_STATES and not AdminJobs.worker_running(job_id)
        if ended and (unit == UNIT_FAILED or not cls._may_come_up(job_id)):
            return None
        return cls._memory(AdminJobs.unit_name(job_id))

    @staticmethod
    def _may_come_up(job_id: str) -> bool:
        """Whether a unit that is not up was asked for: its start waits, or its job is a new one.

        A job is new for as long as `AdminJobs.is_stale` lets one wait whose record can be read; its
        folder says when it was last written.
        """
        asked = ["show", "-p", "Job", "--value", AdminJobs.unit_name(job_id)]
        try:
            answer = AdminJobs.systemctl(asked)
        except (OSError, subprocess.SubprocessError):
            return True
        if (answer.returncode, answer.stdout.strip()) not in NO_START_WAITS:
            return True
        try:
            written = AdminJobs.job_dir(job_id).stat().st_mtime
        except OSError:
            return False  # the service manager has just said that the unit is gone
        return abs(AdminJobs.now().timestamp() - written) < QUEUED_GRACE.total_seconds()

    @classmethod
    def _automation_used(cls, run_id: str) -> int | None:
        """The runner carries the run's id as its last argument from its first moment on."""
        return cls._memory(AUTOMATION_SCOPE.format(run_id)) if cls._runner_lives(run_id) else None

    @classmethod
    def _runner_lives(cls, run_id: str) -> bool:
        return any(len(line) > 1 and line[-1] == run_id for line in cls._processes())

    @classmethod
    def _runners(cls) -> list[str]:
        """The run id of each automation runner that lives, by its own command line."""
        return [
            line[-1]
            for line in cls._processes(own=True)
            if len(line) > 1
            and (RUNNER.fullmatch(re.split(r"[/\\]", line[0])[-1]) or line[-2] == RUN_ONE)
        ]

    @staticmethod
    def _arguments(entry: Path, user: int | None) -> list[str] | None:
        """One process's arguments; None when it has gone, or is not this user's."""
        try:
            if user is not None and entry.stat().st_uid != user:
                return None
            return os.fsdecode(entry.read_bytes().rstrip(b"\0")).split("\0")
        except OSError:
            return None

    @staticmethod
    def _processes(*, own: bool = False) -> list[list[str]]:
        """The arguments of each process of this machine; with `own`, only of this user's."""
        if PROC.is_dir():
            mine = os.geteuid() if own else None
            lines = (LiveRuns._arguments(entry, mine) for entry in PROC.glob("[0-9]*/cmdline"))
            return [line for line in lines if line is not None]
        try:
            listed = subprocess.run(PS, capture_output=True, text=True, timeout=ASK_TIMEOUT_S)
        except (OSError, subprocess.SubprocessError):
            # Never on a primary, which runs Linux. Elsewhere a run that waits must not be taken for
            # one that runs: it would wait for itself.
            return []
        return [line.split() for line in listed.stdout.splitlines()]

    @staticmethod
    def _memory(unit: str) -> int:
        try:
            shown = AdminJobs.systemctl(["show", "-p", "MemoryCurrent", "--value", unit]).stdout
        except (OSError, subprocess.SubprocessError):
            return 0
        return int(shown) if shown.strip().isdigit() else 0
