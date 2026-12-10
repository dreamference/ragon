"""What the Admin mode's Night Shift page does to the queue (ADMIN_UI §7.9, RQ-21.1, RQ-21.2).

Three things the launcher's `/night` commands do not offer: put the waiting tasks in a new order,
read one task's report, and take or drop a finished task's result. Every change goes through
`NightShiftQueue.update`, so it holds the task's lock like the runner and the launcher do.
"""

import re
import subprocess
from collections.abc import Callable
from pathlib import Path
from typing import Any, Final

from dreamference.night_shift.night_shift_automations import NightShiftAutomations
from dreamference.night_shift.night_shift_queue import (
    FINAL_STATUSES,
    RUNNABLE_STATUSES,
    NightShiftQueue,
)
from dreamference.night_shift.night_shift_runner import NightShiftRunner

# A decision about a finished task's result.
DROPPED: Final[str] = "dropped"
DECISIONS: Final[tuple] = ("taken", DROPPED)

# Task ids are generated, never typed; a value outside this shape never names a file.
TASK_ID: Final[re.Pattern] = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$")
BRANCH: Final[re.Pattern] = re.compile(r"^night/[A-Za-z0-9][A-Za-z0-9_-]{0,63}(-a\d+)?$")
REPORT: Final[re.Pattern] = re.compile(r"^\d{4}-\d{2}-\d{2}(-\d+)?\.md$")


class NightShiftAdmin:
    """Reorder the queue, read reports, take or drop a result."""

    @classmethod
    def queue(cls, night_dir: Path) -> list[str]:
        """Lists the waiting task ids in the order a run takes them.

        Args:
            night_dir: The queue directory.

        Returns:
            list[str]: Ids of queued and interrupted tasks, ranked ones first.
        """
        return [task["id"] for task in cls.ordered(NightShiftQueue.tasks(night_dir))]

    @classmethod
    def ordered(cls, tasks: list[dict[str, Any]]) -> list[dict[str, Any]]:
        """Returns the runnable tasks in the order a run starts them (`NightShiftRunner.round_robin`).

        Args:
            tasks: Task records, oldest first.

        Returns:
            list[dict[str, Any]]: The runnable tasks in run order.
        """
        waiting = [task for task in tasks if task.get("status") in RUNNABLE_STATUSES]
        waiting.sort(
            key=lambda task: (not isinstance(task.get("rank"), int), task.get("rank") or 0)
        )
        return NightShiftRunner.round_robin(waiting)

    @classmethod
    def reorder(cls, night_dir: Path, task_ids: list[str]) -> list[str]:
        """Sets the run order of the waiting tasks.

        Args:
            night_dir: The queue directory.
            task_ids: Every waiting task id, once, in the wanted order.

        Returns:
            list[str]: The new order.

        Raises:
            ValueError: If the list is not exactly the waiting tasks.
        """
        waiting = set(cls.queue(night_dir))
        if len(set(task_ids)) != len(task_ids) or set(task_ids) != waiting:
            raise ValueError("The order must name every waiting task once.")
        for rank, task_id in enumerate(task_ids):
            NightShiftQueue.update(night_dir, task_id, cls._ranker(rank))
        return list(task_ids)

    @staticmethod
    def _ranker(rank: int) -> Callable[[dict[str, Any]], None]:
        """Returns the edit that stores `rank` on a task record."""

        def change(record: dict[str, Any]) -> None:
            record["rank"] = rank

        return change

    @classmethod
    def reports(cls, night_dir: Path) -> list[str]:
        """Lists the report file names, newest first.

        Args:
            night_dir: The queue directory.

        Returns:
            list[str]: File names such as `2026-12-03.md`.
        """
        folder = night_dir / "reports"
        if not folder.is_dir():
            return []
        return sorted((p.name for p in folder.glob("*.md") if REPORT.match(p.name)), reverse=True)

    @classmethod
    def read_report(cls, night_dir: Path, name: str) -> str:
        """Reads one report.

        Args:
            night_dir: The queue directory.
            name: A name from `reports`.

        Returns:
            str: The report text.

        Raises:
            FileNotFoundError: If the name is not a listed report.
        """
        if not REPORT.match(name) or not (night_dir / "reports" / name).is_file():
            raise FileNotFoundError(name)
        return (night_dir / "reports" / name).read_text()

    @classmethod
    def decide(cls, night_dir: Path, task_id: str, decision: str) -> dict[str, Any]:
        """Takes or drops a finished task's result.

        Taking keeps the task's branch for the owner to merge; dropping deletes the branch. Nothing
        is merged or pushed either way.

        Args:
            night_dir: The queue directory.
            task_id: A finished task.
            decision: `taken` or `dropped`.

        Returns:
            dict[str, Any]: The task id, the decision and whether a branch was deleted.

        Raises:
            ValueError: If the decision is unknown, the task is not finished, or it was decided.
            FileNotFoundError: If there is no such task.
        """
        if decision not in DECISIONS or not TASK_ID.match(task_id):
            raise ValueError("Unknown decision or task.")

        def change(record: dict[str, Any]) -> dict[str, Any]:
            if record.get("status") not in FINAL_STATUSES:
                raise ValueError("Only a finished task can be taken or dropped.")
            if record.get("decision"):
                raise ValueError("This result was already decided.")
            deleted = decision == DROPPED and cls._delete_branch(record)
            record["decision"] = decision
            return {"task": task_id, "decision": decision, "branchDeleted": deleted}

        out = NightShiftQueue.update(night_dir, task_id, change)
        if decision == DROPPED:
            NightShiftAutomations.drop_task_branch_in_run(
                NightShiftAutomations.codex_home(night_dir), task_id
            )
        return out

    @classmethod
    def _delete_branch(cls, record: dict[str, Any]) -> bool:
        """Deletes the task's `night/<id>` branch in its repository.

        Returns:
            bool: True if deleted, False if the task has no branch or it is already gone.

        Raises:
            ValueError: If the branch is not a Night Shift branch or git could not delete it, so
                the drop is not recorded.
        """
        branch, repo = record.get("branch"), record.get("repo")
        if not branch:
            return False
        if not repo or not BRANCH.match(branch):
            raise ValueError("Only a Night Shift branch can be dropped.")
        base = ["git", "-C", str(repo)]
        known = subprocess.run(
            [*base, "rev-parse", "--verify", "--quiet", f"refs/heads/{branch}"],
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )
        if known.returncode != 0:
            return False
        done = subprocess.run(
            [*base, "branch", "-D", "--", branch],
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )
        if done.returncode != 0:
            raise ValueError("The branch could not be deleted.")
        return True
