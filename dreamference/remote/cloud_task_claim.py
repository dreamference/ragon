"""One task this machine has claimed and not finished (tracker #1337)."""

from dataclasses import dataclass


@dataclass(frozen=True)
class Claim:
    """What is needed to clear up after a task's worker and to close the primary's record of it."""

    task_id: str
    job_id: str  # of its unit (`AdminJobs`)
    secret: str  # the task's report is signed with it
    runtime: str  # the container runtime it was claimed with; empty where a task needs none
