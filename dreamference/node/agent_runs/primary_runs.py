"""The one queue of agent runs of this machine, as every starter and Night Shift opens it."""

import time
from collections.abc import Callable, Sequence
from pathlib import Path
from typing import Final

from dreamference.admin.jobs import AdminJobs
from dreamference.config.admin_settings import AdminSettings
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.node.agent_runs.live_runs import LiveRuns
from dreamference.node.agent_runs.night_runs import NightRuns
from dreamference.node.agent_runs.run_memory import RunMemory
from dreamference.node.agent_runs.run_queue import AgentRunQueue

FOLDER: Final[str] = "agent-runs"
# What one run may take: `MemoryMax` of the admin job unit and of an automation's scope.
RUN_MEMORY: Final[int] = 8 * 1024**3


class PrimaryRuns:
    """Opens the queue; a test replaces what it reads of the machine here."""

    available: Callable[[], int | None] = staticmethod(RunMemory.available)
    others: Callable[[], Sequence[tuple[int, int]]] = staticmethod(NightRuns.places)
    clock: Callable[[], float] = staticmethod(time.time)

    @staticmethod
    def folder() -> Path:
        """The folder of its state, the same for every process of the Ragon user."""
        return AdminJobs.state_dir() / FOLDER

    @staticmethod
    def limit() -> int | None:
        """Admin's `maxAgentRuns` as it holds now."""
        value = AdminSettings.value("server", "maxAgentRuns", ConfigPathResolver.user_path())
        return None if value is None else int(value)

    @classmethod
    def queue(cls, live: LiveRuns | None = None) -> AgentRunQueue:
        """Open the queue for one pass.

        Args:
            live: The look at the running runs, when the starter notes its launches in it.
        """
        live = live or LiveRuns()
        return AgentRunQueue(
            cls.folder(),
            limit=cls.limit,
            used=live.used,
            launched=live.begun,
            available=lambda: cls.available(),
            others=lambda: cls.others(),
            clock=lambda: cls.clock(),
        )
