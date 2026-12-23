"""The limiter's hook into enterprise sign-in (spec §6.1): starts and callbacks, per source."""

from dreamference.accounts.accounts_enterprise_limiter import (
    LIMIT_CALLBACK,
    LIMIT_START,
    EnterpriseLimiter,
)
from dreamference.accounts.accounts_limiter import AccountsLimiter


class EnterpriseRate(EnterpriseLimiter):
    """Counts every start and callback in the accounts service's own limiter."""

    def __init__(self, limiter: AccountsLimiter) -> None:
        """Counts starts and callbacks in `limiter`, which the other sign-in limits share."""
        self.limiter = limiter
        self.others: dict[str, AccountsLimiter] = {}

    def admit(self, point: str, source: str) -> int:
        """Seconds to wait before `source` may try `point` again.

        Starts and callbacks share the window of spec §6.1. Any other point (polling, say) has
        a window of its own of the same size, so that it cannot use up the sign-in starts.
        """
        if point in (LIMIT_START, LIMIT_CALLBACK):
            return self.limiter.enterprise_wait(source)
        own = self.others.get(point)
        if own is None:
            made = AccountsLimiter(self.limiter.audit, clock=self.limiter.clock)
            own = self.others.setdefault(point, made)
        return own.enterprise_wait(source)
