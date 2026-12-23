"""Whether an agent run runs now and how much memory it uses, asked of the machine for each kind."""

import subprocess
from pathlib import Path
from typing import Final

from dreamference.admin.jobs import OPEN_STATES, STATE_RUNNING, UNIT_ACTIVE, AdminJobs
from dreamference.node.agent_runs.agent_run import AgentRun

CLOUD: Final[str] = "cloud"
AUTOMATION: Final[str] = "automation"
AUTOMATION_SCOPE: Final[str] = "ragon-automation-{}.scope"
PROC: Final[Path] = Path("/proc")
PS: Final[tuple[str, ...]] = ("ps", "-axww", "-o", "command=")
ASK_TIMEOUT_S: Final[float] = 10.0


class LiveRuns:
    """One look at the running agent runs, for one pass over the queue under its lock.

    Every starter can ask for every kind, also for a run that another process launched and died
    before it wrote anything down.
    """

    def __init__(self) -> None:
        """Nothing is read before the first question."""
        self._cloud: dict[str, str] | None = None

    def used(self, run: AgentRun) -> int | None:
        """The memory the run uses in bytes, 0 when unknown, None when it does not run."""
        if run.kind == CLOUD:
            return self._cloud_used(run.run_id)
        if run.kind == AUTOMATION:
            return self._automation_used(run.run_id)
        return None

    def launched(self, task_id: str, job_id: str) -> None:
        """Note a cloud task launched in this pass, so that the job records are read once."""
        self._cloud_jobs()[task_id] = job_id

    def begun(self, run: AgentRun) -> bool:
        """Whether a run that `used` counts is really up.

        A cloud task counts from its record on, which does not say that its unit ever comes up. An
        automation counts only while its runner lives.
        """
        if run.kind != CLOUD:
            return True
        job_id = self._cloud_jobs().get(run.run_id)
        record = AdminJobs.read(job_id) if job_id else None
        if job_id is None or record is None:
            return False
        return record.get("state") == STATE_RUNNING or AdminJobs.unit_state(job_id) == UNIT_ACTIVE

    def _cloud_jobs(self) -> dict[str, str]:
        """The job of each cloud task whose record is open."""
        if self._cloud is None:
            self._cloud = {
                str(record["inputs"].get("task_id")): str(record["id"])
                for record in AdminJobs.records()
                if record.get("action") == AdminJobs.CLOUD_JOB_ACTION
                and record.get("state") in OPEN_STATES
            }
        return self._cloud

    def _cloud_used(self, task_id: str) -> int | None:
        job_id = self._cloud_jobs().get(task_id)
        record = AdminJobs.read(job_id) if job_id else None
        if (
            job_id is None
            or record is None
            or record.get("state") not in OPEN_STATES
            or AdminJobs.is_stale(record)
        ):
            return None
        return self._memory(AdminJobs.unit_name(job_id))

    @classmethod
    def _automation_used(cls, run_id: str) -> int | None:
        """The runner carries the run's id as its last argument from its first moment on."""
        return cls._memory(AUTOMATION_SCOPE.format(run_id)) if cls._runner_lives(run_id) else None

    @staticmethod
    def _runner_lives(run_id: str) -> bool:
        if PROC.is_dir():
            wanted = run_id.encode()
            for entry in PROC.glob("[0-9]*/cmdline"):
                try:
                    arguments = entry.read_bytes().rstrip(b"\0").split(b"\0")
                except OSError:
                    continue
                if len(arguments) > 1 and arguments[-1] == wanted:
                    return True
            return False
        try:
            listed = subprocess.run(PS, capture_output=True, text=True, timeout=ASK_TIMEOUT_S)
        except (OSError, subprocess.SubprocessError):
            # Never on a primary, which runs Linux. Elsewhere a run that waits must not be taken for
            # one that runs: it would wait for itself.
            return False
        return any(line.split()[-1:] == [run_id] for line in listed.stdout.splitlines())

    @staticmethod
    def _memory(unit: str) -> int:
        try:
            shown = AdminJobs.systemctl(["show", "-p", "MemoryCurrent", "--value", unit]).stdout
        except (OSError, subprocess.SubprocessError):
            return 0
        return int(shown) if shown.strip().isdigit() else 0
