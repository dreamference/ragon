"""What an automatic fallback to another engine would replace."""

from dataclasses import dataclass


@dataclass(frozen=True)
class LaunchOrigin:
    """The port generation and container an automatic fallback would replace."""

    generation: str
    container_id: str | None
    fatal_log: bool = False
    stopped_for_fallback: bool = False  # The controller already stopped this verified container.
