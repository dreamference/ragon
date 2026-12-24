"""What a self-test found out about a node."""

from dataclasses import dataclass
from typing import Final

# Why a node is held out. Admin translates the word; the sentence beside it has the facts.
VERSION: Final[str] = "version"
BUILD: Final[str] = "build"
MODEL: Final[str] = "model"
GENERATION: Final[str] = "generation"
SPEED: Final[str] = "speed"
# Why it could not be tested now. That is no verdict: the node stays as it is and is asked again.
UNREACHABLE: Final[str] = "unreachable"
LOADING: Final[str] = "loading"
HELD: Final[str] = "held"
BUSY: Final[str] = "busy"
CHANGED: Final[str] = "changed"


@dataclass(frozen=True)
class NodeVerdict:
    """One outcome: it passed, it failed, or it could not be tested.

    Attributes:
        problem: Why it failed.
        waiting: Why it could not be tested.
        detail: Either as a sentence.
        speed: Tokens per second of the short generation; None when none was measured.
    """

    problem: str = ""
    waiting: str = ""
    detail: str = ""
    speed: float | None = None
