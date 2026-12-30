"""Why a node did not answer a forwarded request (specs/DREAMFERENCE_FRONTDOOR.md OP11 to OP13)."""

from collections.abc import Sequence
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
NO_COUNT: Final[str] = (
    "no-count"  # a token count failed, as on a node without a tokenizer: no fault of the node
)


# A node's own answer: its status, the headers a client may see, and its body.
NodeAnswer = tuple[int, Sequence[tuple[str, str]], bytes]


class NodeFailedError(Exception):
    """A node failed one request.

    Attributes:
        kind: One of the constants above; the routing log writes it as it is.
        answer: What the node said, when it said why. The client gets it when no other node is left.
    """

    def __init__(self, kind: str, answer: NodeAnswer | None = None) -> None:
        """Keep the kind.

        Args:
            kind: One of the constants above.
            answer: The node's own answer, if it gave a whole one.
        """
        super().__init__(kind)
        self.kind = kind
        self.answer = answer
