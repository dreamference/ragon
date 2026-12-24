"""What the placement policy answers to an event (specs/DREAMFERENCE_FRONTDOOR.md §2.4.3)."""

from dataclasses import dataclass

from dreamference.node.group_endpoint.sent_request import SentRequest


@dataclass(frozen=True)
class PlacementStep:
    """What an event led to.

    Attributes:
        sent: The requests to forward now, in the order they were chosen.
        expired: The requests whose longest wait ended; they left the queue and get an error.
    """

    sent: tuple[SentRequest, ...] = ()
    expired: tuple[int, ...] = ()
