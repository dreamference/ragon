"""One agent run on the primary, waiting or running."""

from dataclasses import dataclass, field


@dataclass(frozen=True)
class AgentRun:
    """What the queue knows of a run; its prompt and its secrets never come here.

    Attributes:
        run_id: The run's own id, unique over all kinds.
        kind: What sort of run it is, for whoever starts it.
        memory_bytes: The memory limit it runs under.
        since: When it was asked for, wall clock; never the order of the queue, a clock can be set back.
        asked: When its starter last asked for it, wall clock; the queue sets it.
    """

    run_id: str
    kind: str
    memory_bytes: int
    since: float
    asked: float = field(default=0.0, compare=False)
