"""Unit tests for enterprise sign-in rate limiting in EnterpriseRate."""

from dreamference.accounts.accounts_enterprise_limiter import (
    LIMIT_CALLBACK,
    LIMIT_HOME_TAKE,
    LIMIT_START,
    EnterpriseLimiter,
)
from dreamference.accounts.accounts_enterprise_rate import EnterpriseRate
from dreamference.accounts.accounts_limiter import (
    ENTERPRISE_PER_SOURCE,
    ENTERPRISE_WINDOW_S,
    RATE_LIMITED,
    AccountsLimiter,
)


class ManualClock:
    def __init__(self, start: float = 1_000.0) -> None:
        self.now = start

    def __call__(self) -> float:
        return self.now

    def advance(self, seconds: float) -> None:
        self.now += seconds


def _make_rate() -> tuple[EnterpriseRate, ManualClock, list[tuple[str, str, str, str]]]:
    clock = ManualClock()
    events: list[tuple[str, str, str, str]] = []

    def audit(event: str, username: str, client: str, result: str) -> None:
        events.append((event, username, client, result))

    limiter = AccountsLimiter(audit, clock=clock)
    return EnterpriseRate(limiter), clock, events


def test_admits_allowed_calls_up_to_limit_per_source() -> None:
    rate, _clock, events = _make_rate()
    assert isinstance(rate, EnterpriseLimiter)

    for _ in range(ENTERPRISE_PER_SOURCE):
        assert rate.admit(LIMIT_START, "source-a") == 0

    assert events == []
    assert rate.admit(LIMIT_START, "source-b") == 0
    assert rate.admit(LIMIT_CALLBACK, "source-b") == 0
    assert events == []


def test_start_and_callback_share_window_and_exhaust_together() -> None:
    rate, _clock, events = _make_rate()
    half = ENTERPRISE_PER_SOURCE // 2

    for _ in range(half):
        assert rate.admit(LIMIT_START, "source-a") == 0
    for _ in range(ENTERPRISE_PER_SOURCE - half):
        assert rate.admit(LIMIT_CALLBACK, "source-a") == 0
    assert events == []

    assert rate.admit(LIMIT_START, "source-a") == ENTERPRISE_WINDOW_S
    assert rate.admit(LIMIT_CALLBACK, "source-a") == ENTERPRISE_WINDOW_S
    assert events == [
        ("oidc", "-", "-", RATE_LIMITED),
        ("oidc", "-", "-", RATE_LIMITED),
    ]


def test_other_points_use_isolated_windows_without_spending_signin_budget() -> None:
    rate, _clock, events = _make_rate()

    for _ in range(ENTERPRISE_PER_SOURCE):
        assert rate.admit(LIMIT_HOME_TAKE, "source-a") == 0
    first_limiter = rate.others[LIMIT_HOME_TAKE]

    assert rate.admit(LIMIT_HOME_TAKE, "source-a") == ENTERPRISE_WINDOW_S
    assert rate.others[LIMIT_HOME_TAKE] is first_limiter
    assert len(events) == 1

    for _ in range(ENTERPRISE_PER_SOURCE):
        assert rate.admit(LIMIT_START, "source-a") == 0
    assert rate.admit("enterprise-poll-extra", "source-a") == 0
    assert len(events) == 1


def test_window_recovery_for_signin_and_auxiliary_points() -> None:
    rate, clock, events = _make_rate()

    assert rate.admit(LIMIT_START, "source-a") == 0
    assert rate.admit(LIMIT_HOME_TAKE, "source-a") == 0

    clock.advance(20.0)
    for _ in range(ENTERPRISE_PER_SOURCE - 1):
        assert rate.admit(LIMIT_CALLBACK, "source-a") == 0
        assert rate.admit(LIMIT_HOME_TAKE, "source-a") == 0

    assert rate.admit(LIMIT_START, "source-a") == ENTERPRISE_WINDOW_S - 20
    assert rate.admit(LIMIT_HOME_TAKE, "source-a") == ENTERPRISE_WINDOW_S - 20

    clock.advance(ENTERPRISE_WINDOW_S - 20 - 0.8)
    assert rate.admit(LIMIT_START, "source-a") == 1

    clock.advance(0.8)
    assert rate.admit(LIMIT_START, "source-a") == 0
    assert rate.admit(LIMIT_HOME_TAKE, "source-a") == 0
    assert rate.admit(LIMIT_CALLBACK, "source-a") == 20

    clock.advance(20.0)
    for _ in range(ENTERPRISE_PER_SOURCE - 1):
        assert rate.admit(LIMIT_START, "source-a") == 0
    assert len(events) == 4
