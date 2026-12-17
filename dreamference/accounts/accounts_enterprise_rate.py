"""The limiter's hook into enterprise sign-in (spec §6.1): starts and callbacks, per source."""

from dreamference.accounts.accounts_enterprise_limiter import EnterpriseLimiter
from dreamference.accounts.accounts_limiter import AccountsLimiter


class EnterpriseRate(EnterpriseLimiter):
    """Counts every start and callback in the accounts service's own limiter."""

    def __init__(self, limiter: AccountsLimiter) -> None:
        """Counts in `limiter`, which the service's other sign-in limits share."""
        self.limiter = limiter

    def admit(self, point: str, source: str) -> int:
        """Seconds to wait before `source` may try again; both points share one window."""
        del point
        return self.limiter.enterprise_wait(source)
