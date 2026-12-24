"""The waits and the reserved seats of the placement policy (specs/DREAMFERENCE_FRONTDOOR.md §2.4.1)."""

from dataclasses import dataclass


@dataclass(frozen=True)
class PlacementLimits:
    """The parameters of §2.4.1 in seconds and seats; the defaults are the spec's.

    Attributes:
        home_wait_s: ``W_home``, the longest wait for a busy home.
        interactive_wait_s: ``W_queue`` of an interactive request.
        background_wait_s: ``W_queue`` of a background request.
        promote_after_s: ``W_up``, the wait after which background counts as interactive.
        reserved_seats: ``S``, seats of a node that background work leaves free.
        reserve_from_seats: The smallest cap at which seats are reserved.
    """

    home_wait_s: float = 5.0
    interactive_wait_s: float = 120.0
    background_wait_s: float = 1800.0
    promote_after_s: float = 60.0
    reserved_seats: int = 1
    reserve_from_seats: int = 3
