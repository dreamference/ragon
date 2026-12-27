"""How a forwarded request ended: named values, which the routing log writes as they are."""

from dataclasses import dataclass, field
from typing import Final

FINISHED: Final[str] = "finished"  # the node's answer reached the client whole
CLIENT_GONE: Final[str] = (
    "client-gone"  # the client left; the node was told by the closed connection
)
CUT: Final[str] = "cut"  # the node failed after the first byte: the client got the error of OP12
FAILED: Final[str] = "failed"  # no node answered: the client got a clear error
REFUSED: Final[str] = "refused"  # no node had the request: the client got the primary's error
NO_LINK: Final[str] = "no-link"  # the primary's own certificate is missing or unusable
UNFINISHED: Final[str] = "unfinished"  # the gate stopped or failed while it had the request


@dataclass
class ForwardResult:
    """What became of one request.

    Attributes:
        node_id: The node that had the request last.
        outcome: One of the constants above.
        status: The HTTP status the client got, 0 when it got none.
        failures: Each node that failed the request, with the kind of `NodeFailedError`.
        code: The error code of a request that no node had, else empty.
        retries: How often it was sent to another node.
    """

    node_id: str
    outcome: str = CLIENT_GONE
    status: int = 0
    failures: list[tuple[str, str]] = field(default_factory=list)
    code: str = ""
    retries: int = 0

    @property
    def counts(self) -> bool:
        """Whether its answer is charged: nobody pays for a failed one, nor for a place in the queue."""
        return bool(self.node_id) and self.outcome in (FINISHED, CLIENT_GONE)
