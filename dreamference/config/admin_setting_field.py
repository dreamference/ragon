"""One setting of an Admin settings form."""

from typing import Any, NamedTuple


class Field(NamedTuple):
    """One setting: its form name, where the file keeps it, its kind, default, help and restart note."""

    name: str
    key: str
    kind: str
    default: Any
    help: str
    restart: bool
    table: str | None = None
