"""The report a node sends the primary."""

from dataclasses import dataclass, field
from typing import Any, Final

REMOVED: Final[str] = "[removed]"


@dataclass
class Outcome:
    """The report a node sends the primary."""

    status: str
    turns: list[dict[str, str]] = field(default_factory=list)
    diff: str = ""
    error: str | None = None

    def without(self, secret: str) -> "Outcome":
        """The same outcome with every mention of a secret the task could read taken out."""

        def clean(text: str) -> str:
            return text.replace(secret, REMOVED)

        turns = [{key: clean(value) for key, value in turn.items()} for turn in self.turns]
        error = None if self.error is None else clean(self.error)
        return Outcome(self.status, turns, clean(self.diff), error)

    def document(self) -> dict[str, Any]:
        """The report body."""
        return {"status": self.status, "turns": self.turns, "diff": self.diff, "error": self.error}
