"""What one call of the provider re-check answered (spec §4.2)."""

from dataclasses import dataclass
from typing import Final

YES: Final[str] = "yes"
NO: Final[str] = "no"
UNKNOWN: Final[str] = "unknown"
GONE: Final[str] = "gone"


@dataclass(frozen=True)
class Probe:
    """One answer: `result`, a loggable `reason` code, and a rotated provider `refresh` token."""

    result: str
    reason: str = ""
    refresh: str = ""
