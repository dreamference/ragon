"""Placement for the group endpoint (SINGLE_ENDPOINT §2.1 to §2.3, §3.2).

``place(request, nodes, table)`` is a pure decision: the caller supplies the
facts (node load views, the sticky table as ``key -> node id``, the clock as
seconds waited) and gets a :class:`Decision` back. Nothing here touches the
machine, so the same inputs always give the same answer.

A node is a mapping shaped like ``load_snapshot`` output plus ``node_id``:
``state``, ``sessions_total``, ``sessions_busy`` (the larger of the polled and the
primary's own in-flight count), ``lru_age_s``, ``ttft_ms_p50``, ``models``,
``adapters``, ``max_context``, ``hold`` (``None`` or a hold mapping). A request is
a mapping with ``key``, ``model``, optional ``adapter``, ``prompt_tokens``,
``output_tokens``, ``interactive`` (default True), ``waited_s`` and
``holder_wait_s`` (seconds already spent waiting on the holder).
"""

from __future__ import annotations

import math
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from typing import Any, Final

Node = Mapping[str, Any]
Request = Mapping[str, Any]

BUSY_HOLDER_WAIT_S: Final[float] = 5.0
STATE_OK: Final[str] = "ok"
BATCH_PROMOTION_S: Final[float] = 60.0
RESERVE_MIN_SESSIONS: Final[int] = 3

STICKY: Final[str] = "sticky"
NEW: Final[str] = "new"
MOVED: Final[str] = "moved"
WAIT: Final[str] = "wait"
QUEUE: Final[str] = "queue"
REFUSE: Final[str] = "refuse"


@dataclass(frozen=True)
class Decision:
    """The outcome: ``action`` is one of the module constants, ``node_id`` may be None."""

    action: str
    node_id: str | None = None
    reason: str = ""
    wait_s: float = 0.0


def free_sessions(node: Node) -> int:
    """Sessions not in use, never negative."""
    return max(0, int(node.get("sessions_total") or 0) - int(node.get("sessions_busy") or 0))


def usable(node: Node) -> bool:
    """True when the node is healthy and not held or draining."""
    return node.get("state") == STATE_OK and not node.get("hold")


def serves(node: Node, request: Request) -> bool:
    """True when the node's models, adapters and context fit the request (§3.2)."""
    if request["model"] not in (node.get("models") or ()):
        return False
    adapter = request.get("adapter")
    if adapter is not None and adapter not in (node.get("adapters") or ()):
        return False
    need = int(request.get("prompt_tokens") or 0) + int(request.get("output_tokens") or 0)
    return int(node.get("max_context") or 0) >= need


def is_interactive(request: Request) -> bool:
    """A batch request that has waited 60 s counts as interactive (§2.3)."""
    return bool(request.get("interactive", True)) or (
        float(request.get("waited_s") or 0) >= BATCH_PROMOTION_S
    )


def can_take(node: Node, request: Request) -> bool:
    """True when the node has a seat for this request now.

    On a node with three or more sessions one seat is reserved for typing:
    batch cannot take the last free one.
    """
    if not usable(node):
        return False
    needed = 1
    if not is_interactive(request) and int(node.get("sessions_total") or 0) >= RESERVE_MIN_SESSIONS:
        needed = 2
    return free_sessions(node) >= needed


def _score(node: Node) -> tuple[float, float, float, str]:
    """Sort key, smaller is better: free sessions, then lru age, then ttft, then id."""
    lru = node.get("lru_age_s")
    ttft = node.get("ttft_ms_p50")
    return (
        -free_sessions(node),
        -(math.inf if lru is None else float(lru)),
        math.inf if ttft is None else float(ttft),
        str(node["node_id"]),
    )


def best_node(nodes: Sequence[Node], request: Request) -> Node | None:
    """The best node that can take the request now, or None."""
    candidates = [n for n in nodes if serves(n, request) and can_take(n, request)]
    return min(candidates, key=_score) if candidates else None


def _refusal(nodes: Sequence[Node], request: Request) -> Decision | None:
    """A refusal when no node could ever serve the request, else None."""
    if any(serves(n, request) for n in nodes):
        return None
    adapter = request.get("adapter")
    if any(
        request["model"] in (n.get("models") or ())
        and (adapter is None or adapter in (n.get("adapters") or ()))
        for n in nodes
    ):
        return Decision(REFUSE, None, "context_length_exceeded")
    return Decision(REFUSE, None, "model_not_found")


def place(request: Request, nodes: Sequence[Node], table: Mapping[str, str]) -> Decision:
    """Choose a node for the request (§2.1)."""
    refused = _refusal(nodes, request)
    if refused is not None:
        return refused
    holder_id = table.get(request["key"])
    holder = next((n for n in nodes if n["node_id"] == holder_id), None) if holder_id else None
    if holder is not None and serves(holder, request) and usable(holder):
        if can_take(holder, request):
            return Decision(STICKY, str(holder["node_id"]), "holder")
        remaining = BUSY_HOLDER_WAIT_S - float(request.get("holder_wait_s") or 0)
        if remaining > 0:
            return Decision(WAIT, str(holder["node_id"]), "holder_busy", remaining)
    chosen = best_node(nodes, request)
    if chosen is None:
        return Decision(QUEUE, None, "no_seat")
    if holder_id:
        return Decision(MOVED, str(chosen["node_id"]), "holder_unavailable")
    return Decision(NEW, str(chosen["node_id"]), "best_score")
