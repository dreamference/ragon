"""What the node monitor judged of each paired node, for Admin's Nodes page (NODE_HEALTH N10).

The primary's monitor keeps one state per node in its own database (`health_state` in
`ragon-rs/node-monitor/src/store.rs`). This reads it and nothing else. A node without a fresh
judgement is `unknown`: a node that stopped reporting is never shown as fine.
"""

from __future__ import annotations

import json
import sqlite3
import time
from pathlib import Path
from typing import Final

from dreamference.node.node_monitor_status import NodeMonitorStatus

DATABASE: Final[str] = "monitor.sqlite"
# `FRESH_SECS` of `health_state.rs`: an older state is not told, because nobody is watching.
FRESH_SECONDS: Final[int] = 120
STATES: Final[tuple[str, ...]] = ("healthy", "degraded", "down", "unknown")
NO_JUDGEMENT: Final[str] = "No recent health report."
NO_JUDGEMENT_STEP: Final[str] = "Check that the node is on and that the node monitor runs."

Health = dict[str, str | bool]


class NodeHealthView:
    """Reads the monitor's judgement of the paired nodes."""

    @classmethod
    def read(cls, home: Path | None = None, now: float | None = None) -> dict[str, Health] | None:
        """The fresh state of each node that the monitor judged.

        Args:
            home: The home folder; defaults to `Path.home()`.
            now: The time in Unix seconds; defaults to `time.time()`.

        Returns:
            dict[str, Health] | None: By node id; None while `node_health` is switched off.
        """
        base = home or Path.home()
        if not NodeMonitorStatus._health_enabled(base):
            return None
        database = NodeMonitorStatus.state_dir(base) / DATABASE
        at = int(time.time() if now is None else now)
        try:
            connection = sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True, timeout=1)
            try:
                rows = connection.execute(
                    "SELECT node, doc FROM health_state WHERE abs(?1 - at) <= ?2",
                    (at, FRESH_SECONDS),
                ).fetchall()
            finally:
                connection.close()
        except sqlite3.Error:
            return {}
        return {str(node): seen for node, doc in rows if (seen := cls._state(doc)) is not None}

    @classmethod
    def unknown(cls) -> Health:
        """What a node without a fresh judgement is shown as."""
        return {
            "state": "unknown",
            "reason": NO_JUDGEMENT,
            "next": NO_JUDGEMENT_STEP,
            "stale": True,
        }

    @classmethod
    def _state(cls, document: object) -> Health | None:
        """One stored `NodeState`, or None for one that cannot be read."""
        try:
            found = json.loads(str(document))
            if found["health"] not in STATES:
                return None
            return {
                "state": found["health"],
                "reason": str(found["reason"]),
                "next": str(found["next_step"]),
                "stale": bool(found["stale"]),
            }
        except (ValueError, KeyError, TypeError):
            return None
