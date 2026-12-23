"""One experimental switch of the Labs registry."""

from typing import NamedTuple


class LabsSwitch(NamedTuple):
    """One experimental switch: its key, what it does and how to go back."""

    name: str
    effect: str
    rollback: str
    table: str = "labs"
    default: bool = False
