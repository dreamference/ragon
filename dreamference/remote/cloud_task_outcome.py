"""The report a node sends the primary."""

from dataclasses import dataclass, field
from typing import Any


@dataclass
class Outcome:
    """The report a node sends the primary."""

    status: str
    turns: list[dict[str, str]] = field(default_factory=list)
    diff: str = ""
    error: str | None = None

    def document(self) -> dict[str, Any]:
        """The report body."""
        return {"status": self.status, "turns": self.turns, "diff": self.diff, "error": self.error}
