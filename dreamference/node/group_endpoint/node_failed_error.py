"""Why a node did not answer a forwarded request (specs/DREAMFERENCE_FRONTDOOR.md OP11 to OP13)."""

from typing import Final

UNREACHABLE: Final[str] = "unreachable"  # no connection
REFUSED: Final[str] = (
    "refused"  # one side refused the other's certificate, or the node said 401 or 403
)
LOST: Final[str] = (
    "lost"  # the connection ended before the answer did, or the node was declared dead
)
STALLED: Final[str] = "stalled"  # neither a mark nor a token in time
NODE_ERROR: Final[str] = "node-error"  # a status of 500 or more, or an answer that is not HTTP


class NodeFailedError(Exception):
    """A node failed one request.

    Attributes:
        kind: One of the constants above; the routing log writes it as it is.
    """

    def __init__(self, kind: str) -> None:
        """Keep the kind.

        Args:
            kind: One of the constants above.
        """
        super().__init__(kind)
        self.kind = kind
