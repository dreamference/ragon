"""What a node tells its primary about itself (specs/DREAMFERENCE_FRONTDOOR.md R66, R67)."""

import json
from dataclasses import dataclass
from typing import Any, Final, Self

from dreamference.node.group_endpoint.node_report_error import NOT_A_REPORT, NodeReportError

READY: Final[str] = "ok"


def _count(value: Any) -> int | None:  # noqa: ANN401 - a field of the node's JSON
    return None if value is None else int(value)


@dataclass(frozen=True)
class NodeReport:
    """One report. A None means that the node does not know.

    Attributes:
        state: ``ok``, ``loading`` (never served since its gate started) or ``unhealthy`` (it
            does not answer, or does not tell its load).
        hold: What keeps the node from taking requests: ``{"kind", "until"}``, or None. The kinds
            are ``operator`` (maintenance), ``bench``, ``night`` and ``gpu-lock``.
        node_id: The node's id.
        version: The version of Ragon that runs there.
        build: The model it serves: repository and revision.
        running: Requests its engine runs now, of every client; None when it did not say, never 0.
        queued: Requests that wait in its engine; None as for ``running``.
        cap: How many it runs at once.
        max_length: The longest request in tokens.
        marks_every_s: The longest its engine lets a streamed answer be silent, from the request to
            the end, before it sends a progress mark; None when it does not promise that.
        dropped: The keys of the histories it dropped since the last report the primary read;
            None when it dropped all of them.
        seen: What to acknowledge with the next question. Empty when the node said nothing about
            its histories, and then ``dropped`` is empty too.
        thinking_keys: The ids of the group's signing keys it holds (RAGON_CLAUDE_API CL-27); None
            when it takes none: its Messages API is off, or it is an older release.
    """

    state: str
    hold: dict[str, Any] | None
    node_id: str | None
    version: str | None
    build: str | None
    running: int | None
    queued: int | None
    cap: int | None
    max_length: int | None
    marks_every_s: float | None
    dropped: frozenset[str] | None
    seen: str
    thinking_keys: tuple[str, ...] | None = None

    @classmethod
    def parse(cls, body: bytes) -> Self:
        """Read a node's answer.

        Raises:
            NodeReportError: It is not a report.
        """
        try:
            found = json.loads(body)
            histories = found["histories"]
            dropped: frozenset[str] | None = frozenset()
            seen = ""
            if histories is not None:
                seen = f"{histories['epoch']} {int(histories['last'])}"
                named = frozenset(str(key) for key in histories["dropped"])
                dropped = None if histories["all"] else named
            held = found.get("thinking_keys")
            return cls(
                state=str(found["state"]),
                hold=found["hold"],
                node_id=found["node_id"],
                version=found["version"],
                build=found["build"],
                running=_count(found["sessions_busy"]),
                queued=_count(found["queue"]),
                cap=found["sessions_total"],
                max_length=found["max_context"],
                marks_every_s=found["marks_every_s"],
                dropped=dropped,
                seen=seen,
                thinking_keys=None if held is None else tuple(str(name) for name in held),
            )
        except (ValueError, KeyError, TypeError, RecursionError) as error:
            raise NodeReportError(NOT_A_REPORT) from error
