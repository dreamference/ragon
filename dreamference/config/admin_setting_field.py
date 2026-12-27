"""One setting of an Admin settings form."""

from typing import Any, NamedTuple


class Field(NamedTuple):
    """One setting: its form name, where the file keeps it, its kind, default, help and restart note.

    A field with `refused` is one nothing reads any more: it is not offered, and setting it answers
    with that text. The catalogue keeps its name, so an older page gets the text and not
    "unknown setting".
    """

    name: str
    key: str
    kind: str
    default: Any
    help: str
    restart: bool
    table: str | None = None
    refused: str | None = None
