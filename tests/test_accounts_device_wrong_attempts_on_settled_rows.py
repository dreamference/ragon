"""A wrong attempt on an approved or a denied AccountsDevice home row changes nothing (AUTH §5.5)."""

import pytest

from dreamference.accounts.accounts_device import (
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


def test_a_wrong_attempt_on_an_approved_row_changes_nothing(device):
    cancelled = []
    device.on_cancel = lambda: cancelled.append(1)
    entry = device.start_home("h1", "https://home.example")
    device.approve(entry.user_code, "u-1")
    device.wrong_attempt(entry)
    assert entry.wrong == 0 and not entry.denied and cancelled == []


def test_a_wrong_attempt_on_a_denied_row_changes_nothing(device):
    cancelled = []
    device.on_cancel = lambda: cancelled.append(1)
    entry = device.start_home("h1", "https://home.example")
    for _ in range(5):
        device.wrong_attempt(entry)
    assert entry.denied and entry.wrong == 5 and cancelled == [1]
    device.wrong_attempt(entry)
    assert entry.denied and entry.wrong == 5 and cancelled == [1]
