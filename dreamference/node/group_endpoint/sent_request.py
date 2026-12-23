"""A request the placement policy sends to a node (specs/DREAMFERENCE_FRONTDOOR.md §2.4.2)."""

from dataclasses import dataclass


@dataclass(frozen=True)
class SentRequest:
    """One request to forward now.

    Attributes:
        request_id: The request, as `Placement.arrive` numbered it.
        node_id: The node to forward it to.
        reason: ``HOME``, ``PARENT``, ``LEAST_LOADED`` or ``PRIMARY``, the constants of ``placement``.
    """

    request_id: int
    node_id: str
    reason: str
