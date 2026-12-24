"""A place among the primary's agent runs for one automation, asked for by the scheduler.

The scheduler (`ragon-rs/automations-sched`) starts the runner itself, as its own child, so the
launch crosses two processes: this one holds the queue's lock, says `start`, and waits until the
scheduler answers `started` or `failed`. One line each way. A scheduler that dies in between leaves
the run waiting; a runner it did start is seen by its arguments at the next look.
"""

from collections.abc import Callable
from queue import Empty, SimpleQueue
from threading import Thread
from time import time
from typing import Final, TextIO

from dreamference.node.agent_runs.agent_run import AgentRun
from dreamference.node.agent_runs.live_runs import AUTOMATION
from dreamference.node.agent_runs.primary_runs import RUN_MEMORY, PrimaryRuns

START: Final[str] = "start"
WAIT: Final[str] = "wait"
STARTED: Final[str] = "started"
FAILED: Final[str] = "failed"
ANSWER_WITHIN_S: Final[float] = 20.0


class AutomationPlace:
    """The helper command `ragon-admin node agent-run --start=<run id>`, or `--leave=<run id>`.

    The id stays inside one argument: a process whose last argument is the id is the runner.
    """

    @classmethod
    def ask(cls, run_id: str, answers: TextIO, say: Callable[[str], None]) -> int:
        """Let the run start now, or keep its place in the queue and say `wait`.

        Args:
            run_id: The automation run's id, the last argument of its runner.
            answers: Where the scheduler's answer comes from.
            say: Sends the scheduler one word at once.

        Returns:
            int: 0 when it was answered as asked, 1 when the scheduler gave no answer.
        """
        asked: list[str] = []

        def launch(_run: AgentRun) -> bool:
            say(START)
            asked.append(cls._answer(answers))
            if asked[-1] not in (STARTED, FAILED):
                raise EOFError("the scheduler went away")
            return asked[-1] == STARTED

        queue = PrimaryRuns.queue()
        try:
            if queue.add(AgentRun(run_id, AUTOMATION, RUN_MEMORY, time())):
                queue.start(launch, mine=lambda run: run.run_id == run_id)
        except EOFError:
            return 1
        if not asked:
            say(WAIT)
        return 0

    @staticmethod
    def leave(run_id: str) -> int:
        """Take a run out that will not start: it was skipped, paused or deleted."""
        PrimaryRuns.queue().remove(run_id)
        return 0

    @staticmethod
    def _answer(answers: TextIO) -> str:
        """The scheduler's word; empty when it closed the pipe or said nothing in time."""
        said: SimpleQueue[str] = SimpleQueue()
        Thread(target=lambda: said.put(answers.readline()), daemon=True).start()
        try:
            return said.get(timeout=ANSWER_WITHIN_S).strip()
        except Empty:
            return ""
