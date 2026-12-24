"""The Night Shift tasks that run now: they keep their own lanes and count toward the cap here."""

import subprocess
from typing import Final

from dreamference.night_shift.night_shift_host import NightShiftHost
from dreamference.night_shift.night_shift_queue import NightShiftQueue
from dreamference.night_shift.night_shift_settings import NightShiftSettings

RUNNING: Final[str] = "running"
# `NightShiftTaskRun.unit_prefix` and the number of the step, with the attempt between them.
SCOPES: Final[tuple[str, ...]] = ("ragon-night-{}-[0-9]*.scope", "ragon-night-{}-a[0-9]*.scope")
SHOW_TIMEOUT_S: Final[float] = 10.0


class NightRuns:
    """What Night Shift holds of this machine."""

    @classmethod
    def places(cls) -> list[tuple[int, int]]:
        """The memory limit and the present use of each running task; none outside a night run.

        Raises:
            OSError: When a task cannot be read now: more may run than are known.
        """
        folder = NightShiftQueue.night_dir()
        if not NightShiftQueue.runner_active(folder):
            return []
        limit = NightShiftHost.parse_size(NightShiftSettings().task_memory)
        return [
            (limit, cls._used(str(task.get("id"))))
            for task in NightShiftQueue.every_task(folder)
            if task.get("status") == RUNNING
        ]

    @staticmethod
    def _used(task_id: str) -> int:
        """The memory of the task's scope in bytes, 0 between two of its steps or when unknown."""
        scopes = [scope.format(task_id) for scope in SCOPES]
        command = ["systemctl", "--user", "show", *scopes, "-p", "MemoryCurrent"]
        try:
            shown = subprocess.run(
                [*command, "--value"], capture_output=True, text=True, timeout=SHOW_TIMEOUT_S
            ).stdout.split()
        except (OSError, subprocess.SubprocessError):
            return 0
        return sum(int(value) for value in shown if value.isdigit())
