"""One model request as the placement policy sees it (specs/DREAMFERENCE_FRONTDOOR.md §2.4.1)."""

from dataclasses import dataclass, field
from typing import Final

from dreamference.node.group_endpoint.conversation_start import ConversationStart

INTERACTIVE: Final[str] = "interactive"
BACKGROUND: Final[str] = "background"


@dataclass(eq=False)
class PlacementRequest:
    """One model request, from its arrival until it ends.

    Attributes:
        request_id: The arrival number, which is also ``a(r)``: a retry keeps it.
        user: The user it belongs to.
        session: The history key, which the session table goes by, or None.
        klass: ``INTERACTIVE`` or ``BACKGROUND``.
        length: Its length in tokens.
        failed: ``F(r)``, the nodes that already failed it.
        home_until: When its wait for a busy home ends; None until it first finds its home full.
        waited_s: Time spent in the queue before the present stay; running time does not count.
        queued_since: Start of the present stay, moved back by ``waited_s``.
        group: The session group, which only the user cap counts, or None. A sub-agent has its
            own history key and its parent's group.
        waited_out: Its longest wait is over already: it is sent at once or it expires at once, also
            when it comes back after a node failed it.
        start: The start of its conversation, for a request without a history key, or None. The user
            cap does not count it.
        parent: The history key of the session its session was forked from, or None.
        moves_home: Whether the node it is sent to becomes the home of its history. A token count
            runs no model, so it leaves the home where it is.
    """

    request_id: int
    user: str
    session: str | None
    klass: str
    length: int
    failed: set[str] = field(default_factory=set)
    home_until: float | None = None
    waited_s: float = 0.0
    queued_since: float = 0.0
    group: str | None = None
    waited_out: bool = False
    start: ConversationStart | None = None
    parent: str | None = None
    moves_home: bool = True
