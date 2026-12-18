"""Unit tests for dreamference.accounts.accounts_attach_route."""

from dataclasses import FrozenInstanceError

import pytest

from dreamference.accounts.accounts_attach_route import WAITING, AttachRoute


def test_waiting_constant() -> None:
    assert WAITING == "The primary is not answering; waiting for it. Press Ctrl+C to stop."


def test_attach_route_is_frozen_and_hashable() -> None:
    route = AttachRoute(kind="wait", message=WAITING)
    assert route == AttachRoute("wait", WAITING)
    assert hash(route) == hash(AttachRoute("wait", WAITING))

    with pytest.raises(FrozenInstanceError):
        route.kind = "primary"  # type: ignore[misc]
    with pytest.raises(FrozenInstanceError):
        route.message = ""  # type: ignore[misc]


@pytest.mark.parametrize(
    "explicit_address",
    [None, "", "https://secondary.example:8443"],
)
@pytest.mark.parametrize("cached_bearer", [False, True])
def test_decide_uses_primary_whenever_primary_is_up(
    explicit_address: str | None,
    cached_bearer: bool,
) -> None:
    result = AttachRoute.decide(explicit_address, primary_up=True, cached_bearer=cached_bearer)
    assert result == AttachRoute("primary", "")


@pytest.mark.parametrize("explicit_address", [None, ""])
@pytest.mark.parametrize("cached_bearer", [False, True])
def test_decide_waits_when_primary_down_without_explicit_address(
    explicit_address: str | None,
    cached_bearer: bool,
) -> None:
    result = AttachRoute.decide(explicit_address, primary_up=False, cached_bearer=cached_bearer)
    assert result == AttachRoute("wait", WAITING)


def test_decide_uses_secondary_when_primary_down_with_address_and_cached_bearer() -> None:
    result = AttachRoute.decide(
        explicit_address="https://secondary.example:8443",
        primary_up=False,
        cached_bearer=True,
    )
    assert result == AttachRoute("secondary", "")


def test_decide_refuses_when_primary_down_with_address_and_no_cached_bearer() -> None:
    result = AttachRoute.decide(
        explicit_address="https://secondary.example:8443",
        primary_up=False,
        cached_bearer=False,
    )
    assert result == AttachRoute("refuse", "authentication server unreachable")


def test_decide_treats_whitespace_address_as_explicit() -> None:
    assert AttachRoute.decide(" ", False, True) == AttachRoute("secondary", "")
    assert AttachRoute.decide(" ", False, False) == AttachRoute(
        "refuse", "authentication server unreachable"
    )


def test_decide_preserves_subclass_via_classmethod() -> None:
    class CustomAttachRoute(AttachRoute):
        pass

    result = CustomAttachRoute.decide(None, primary_up=True, cached_bearer=False)
    assert isinstance(result, CustomAttachRoute)
    assert result == CustomAttachRoute("primary", "")
