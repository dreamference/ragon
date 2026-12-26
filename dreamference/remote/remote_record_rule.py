"""One field of a saved record of remote access: what it may hold, and whether it may be missing."""

from collections.abc import Callable
from dataclasses import dataclass


@dataclass(frozen=True)
class RemoteRecordRule:
    """The rule of one field; `RemoteRecordSchema` holds them by name."""

    accepts: Callable[[object], bool]
    needed: bool = False


__all__ = ["RemoteRecordRule"]
