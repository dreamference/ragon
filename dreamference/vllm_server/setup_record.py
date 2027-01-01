"""Typed before-state for an allowlisted host setting."""

import re
from typing import Final, NotRequired, TypedDict

SetupValue = int | str | None

QUEUED: Final = "queued"
PENDING: Final = "pending"
VERIFIED: Final = "verified"
RESTORING: Final = "restoring"
RESTORED: Final = "restored"
PRESERVED: Final = "preserved"
_BOOT_ID: Final = re.compile(r"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}")


def valid_boot_id(value: object) -> bool:
    """Check the format of a Linux kernel boot identifier."""
    return isinstance(value, str) and _BOOT_ID.fullmatch(value) is not None


class SetupRecord(TypedDict):
    """The inverse and expected state of one allowlisted setting."""

    target: str
    before: SetupValue
    after: SetupValue
    status: str
    boot_id: NotRequired[str]
