"""AccountsDevice home rows and wrong-attempt handling, below the HTTP routes (AUTH §5.5)."""

import pytest

from dreamference.accounts.accounts_device import (
    ATTEMPTS_PER_REQUEST,
    HOME_LIFETIME_S,
    AccountsDevice,
)


class Clock:
    def __init__(self):
        self.now = 1000.0

    def __call__(self):
        return self.now


@pytest.fixture
def clock():
    return Clock()


@pytest.fixture
def device(clock):
    return AccountsDevice("https://box.local:3100", "https://box.local:3100/device", clock, None)


def test_a_home_row_lives_five_minutes_and_is_taken_once_by_its_handle_and_origin(device, clock):
    entry = device.start_home("h1", "https://home.example")
    assert entry.expires_at == clock.now + HOME_LIFETIME_S
    assert device.take_home("h1", "https://home.example") == ("authorization_pending", None)
    assert device.approve(entry.user_code, "u-1")
    word, row = device.take_home("h1", "https://home.example")
    assert word == "ok" and row is not None and row.user == "u-1"
    assert device.take_home("h1", "https://home.example") == ("expired_token", None)


def test_a_second_start_with_the_same_handle_drops_the_first_code(device):
    first = device.start_home("h1", "https://home.example")
    second = device.start_home("h1", "https://home.example")
    assert not device.approve(first.user_code, "u-1")
    assert device.approve(second.user_code, "u-1")


def test_a_wrong_origin_is_invalid_grant_and_leaves_the_row_for_the_real_home(device):
    entry = device.start_home("h1", "https://home.example")
    assert device.take_home("h1", "https://evil.example") == ("invalid_grant", None)
    assert device.approve(entry.user_code, "u-1")
    assert device.take_home("h1", "https://home.example")[0] == "ok"


def test_an_approval_cancelled_since_mints_nothing_and_the_row_is_gone(device):
    entry = device.start_home("h1", "https://home.example")
    device.approve(entry.user_code, "u-1")
    seen = []
    device.cancelled = lambda user, approved_at: seen.append((user, approved_at)) or True
    assert device.take_home("h1", "https://home.example") == ("invalid_grant", None)
    assert seen == [("u-1", entry.approved_at)]
    device.cancelled = lambda _u, _a: False
    assert device.take_home("h1", "https://home.example") == ("expired_token", None)


def test_an_expired_home_row_is_removed_on_take(device, clock):
    device.start_home("h1", "https://home.example")
    clock.now += HOME_LIFETIME_S + 1
    assert device.take_home("h1", "https://home.example") == ("expired_token", None)
    assert device.entries == {}


def test_an_empty_handle_never_matches_a_row_of_another_shape(device):
    device.start("codex-client", "standard")
    assert device.take_home("", "") == ("expired_token", None)


def test_the_fifth_wrong_attempt_denies_the_row_and_tells_the_cancel_hook(device):
    cancelled = []
    device.on_cancel = lambda: cancelled.append(1)
    entry = device.start_home("h1", "https://home.example")
    for _ in range(ATTEMPTS_PER_REQUEST - 1):
        device.wrong_attempt(entry)
    assert not entry.denied and cancelled == []
    device.wrong_attempt(entry)
    assert entry.denied and cancelled == [1]
    assert device.take_home("h1", "https://home.example") == ("access_denied", None)


def test_a_wrong_attempt_on_an_approved_or_denied_row_changes_nothing(device):
    entry = device.start_home("h1", "https://home.example")
    device.approve(entry.user_code, "u-1")
    device.wrong_attempt(entry)
    assert entry.wrong == 0 and not entry.denied


def test_codes_display_in_two_groups_and_normalize_back():
    assert AccountsDevice.display_code("ABCDEFGH") == "ABCD-EFGH"
    assert AccountsDevice.normalize(" abcd-efgh ") == "ABCDEFGH"
