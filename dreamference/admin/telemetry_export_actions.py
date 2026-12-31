"""`telemetry.export.set`, `.off` and `.status` on a node whose services Python runs (Linux).

The exporter takes the batches of the telemetry store from the supervisor in Rust, on a Mac or a Windows
node (`ragon-rs/supervisor/src/telemetry.rs`). On a Linux node the node monitor keeps the store and
starts no exporter, so nothing is sent and the node takes no collector. The other nodes answer in
`ragon-rs/web/src/admin/telemetry_export.rs`.
"""

from __future__ import annotations

from collections.abc import Callable, Mapping
from typing import Any, Final

STATUS: Final[str] = "telemetry.export.status"
SET: Final[str] = "telemetry.export.set"
OFF: Final[str] = "telemetry.export.off"
NOT_HERE: Final[str] = "A Linux node does not send telemetry yet, so it has no collector."


class TelemetryExportActions:
    """The answers of a node without an exporter."""

    @classmethod
    def refuse(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """Refuses a change and names no input."""
        del inputs
        return {
            "ok": False,
            "summary": NOT_HERE,
            "fields": {},
            "log": [],
            "once": {},
            "refused": "platform",
        }

    @classmethod
    def status(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`telemetry.export.status`: off, and why."""
        del inputs
        fields = {"allowed": False, "why_not": NOT_HERE, "collector": None, "last": None}
        return {"ok": True, "summary": NOT_HERE, "fields": fields}

    @classmethod
    def runner_handlers(cls) -> dict[str, Callable[[Mapping[str, Any]], dict[str, Any]]]:
        """The runner's functions by action."""
        return {STATUS: cls.status, SET: cls.refuse, OFF: cls.refuse}
