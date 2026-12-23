"""One agent run on the primary, waiting or running."""

from dataclasses import dataclass


@dataclass(frozen=True)
class AgentRun:
    """What the queue knows of a run; its prompt and its secrets never come here.

    Attributes:
        run_id: The run's own id, unique over all kinds.
        kind: What sort of run it is, for whoever starts it.
        memory_bytes: The memory limit it runs under.
        since: When it was asked for, wall clock; the order of the queue.
        started: When it was admitted, None while it waits.
    """

    run_id: str
    kind: str
    memory_bytes: int
    since: float
    started: float | None = None
