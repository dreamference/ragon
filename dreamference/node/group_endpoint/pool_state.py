"""What the door knows of its nodes now, written for Admin's Nodes page (FRONTDOOR §2.6, R54).

The states live in the gate's process, which Admin's runner is not part of. So the gate writes them
every few seconds to `runtime/frontdoor-state.json`, in one rename and readable by its owner only:

    {"version": 1, "time": <seconds since 1970>, "primary": "<node id>",
     "nodes": {"<node id>": {"state", "reason", "version", "sessions", "seats", "error"}}}

`seats` is what the node offers, before Admin's cap, and null when it does not say. `error` is
`{"reason", "time"}` of the last failure, or null. Nothing a client or a node wrote is in it but
the node's version and its engine's state word. A file older than `FRESH_S` says nothing: the gate
stopped, or has no nodes.
"""

import contextlib
import json
import os
import time
from pathlib import Path
from typing import Any, Final

from dreamference.node.group_endpoint.routing_log import FILE_MODE, RUNTIME_DIR

STATE_FILE: Final[str] = "frontdoor-state.json"
VERSION: Final[int] = 1
FRESH_S: Final[float] = 15.0

Row = dict[str, Any]


def error_row(error: tuple[str, float] | None) -> Row | None:
    """Return a failure, a reason and its time, as the file has it."""
    return None if error is None else {"reason": error[0], "time": error[1]}


class PoolState:
    """The file with the states of the nodes, in the gate's state folder."""

    def __init__(self, state_dir: Path) -> None:
        """Set up; nothing is opened.

        Args:
            state_dir: The gate's state.
        """
        self.path = state_dir / RUNTIME_DIR / STATE_FILE

    def write(self, primary: str, nodes: dict[str, Row]) -> None:
        """Replace the file.

        Args:
            primary: The primary's id, which is in `nodes` too.
            nodes: The rows by node id.

        Raises:
            OSError: The disk did not take it; the old file stays.
        """
        found = {"version": VERSION, "time": time.time(), "primary": primary, "nodes": nodes}
        staging = self.path.with_name(f".{STATE_FILE}.tmp")
        flags = os.O_WRONLY | os.O_CREAT | os.O_TRUNC | getattr(os, "O_NOFOLLOW", 0)
        with os.fdopen(os.open(staging, flags, FILE_MODE), "w", encoding="utf-8") as stream:
            json.dump(found, stream)
        staging.replace(self.path)

    def read(self) -> dict[str, Any] | None:
        """Return what the file holds, however old it is; None when it cannot be used."""
        try:
            found = json.loads(self.path.read_text(encoding="utf-8"))
            usable = found["version"] == VERSION and isinstance(found["time"], int | float)
            usable = usable and isinstance(found["primary"], str)
            usable = usable and all(isinstance(row, dict) for row in found["nodes"].values())
        except (OSError, ValueError, KeyError, TypeError, AttributeError, RecursionError):
            return None
        return dict(found) if usable else None

    def errors(self) -> dict[str, tuple[str, float]]:
        """Return the last failure of each node that an earlier gate wrote."""
        found: dict[str, tuple[str, float]] = {}
        for name, row in (self.read() or {"nodes": {}})["nodes"].items():
            with contextlib.suppress(KeyError, TypeError, ValueError):
                found[name] = (str(row["error"]["reason"]), float(row["error"]["time"]))
        return found

    def fresh(self) -> dict[str, Any] | None:
        """Return what the file holds if a running gate wrote it just now, else None."""
        found = self.read()
        if found is None or abs(time.time() - found["time"]) > FRESH_S:
            return None
        return found
