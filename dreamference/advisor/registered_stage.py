"""What the command line of the registered Windows stage says it runs."""

from pathlib import Path
from typing import NamedTuple


class RegisteredStage(NamedTuple):
    """The half, the peer's name as setup was given it, the model folder and the stage program."""

    half: int
    peer: str
    model: Path
    program: Path

    def __str__(self) -> str:
        """The half and the peer, for a message."""
        return f"half {self.half}, peer {self.peer}"
