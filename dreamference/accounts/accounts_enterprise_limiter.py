"""Where the rate limits plug into enterprise sign-in (spec §6.1). This default admits."""

from typing import Final

LIMIT_START: Final[str] = "enterprise-start"
LIMIT_CALLBACK: Final[str] = "enterprise-callback"
# A home's five-second polling has a point of its own, so it never spends the start budget.
LIMIT_HOME_TAKE: Final[str] = "enterprise-home-take"


class EnterpriseLimiter:
    """Asked before a start or a callback does anything. This default admits every call."""

    def admit(self, point: str, source: str) -> int:
        """Seconds to wait before `source` may try `point` again; 0 admits the call."""
        del point, source
        return 0
