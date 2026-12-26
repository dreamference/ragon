"""Typed before-state for an allowlisted host setting."""

from typing import Final, TypedDict

SetupValue = int | str | None

QUEUED: Final = "queued"
PENDING: Final = "pending"
VERIFIED: Final = "verified"
RESTORING: Final = "restoring"
RESTORED: Final = "restored"
PRESERVED: Final = "preserved"


class SetupRecord(TypedDict):
    """The inverse and expected state of one allowlisted setting."""

    target: str
    before: SetupValue
    after: SetupValue
    status: str
