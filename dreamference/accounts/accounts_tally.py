"""One row of the limiter's tables (enterprise auth spec §6.1)."""

from collections import deque
from dataclasses import dataclass, field


@dataclass
class Tally:
    """What the limiter remembers about one source or one account."""

    # When the counted events of a sliding window happened.
    times: deque[float] = field(default_factory=deque)
    # Blocked or locked until then.
    until: float = 0.0
    # Consecutive wrong passwords of an account, and how often it has been locked.
    failures: int = 0
    level: int = 0
    # The account's operator-unlock count when the row was made.
    unlocked: int = 0
