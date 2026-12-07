"""RS-9: what a client does when the primary is down (AUTH §7)."""

from dataclasses import dataclass
from typing import Final

WAITING: Final[str] = "The primary is not answering; waiting for it. Press Ctrl+C to stop."


@dataclass(frozen=True)
class AttachRoute:
    """RS-9: one client's choice when the primary is down. `kind` is wait, secondary or refuse."""

    kind: str
    message: str

    @classmethod
    def decide(
        cls, explicit_address: str | None, primary_up: bool, cached_bearer: bool
    ) -> "AttachRoute":
        """What a client does now."""
        if primary_up:
            return cls("primary", "")
        if not explicit_address:
            return cls("wait", WAITING)
        if cached_bearer:
            return cls("secondary", "")
        return cls("refuse", "authentication server unreachable")
