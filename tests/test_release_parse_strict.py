"""A paired member's advertised release is read as plain ASCII dotted digits, nothing `int()` forgives."""

import pytest

from dreamference.accounts.accounts_enterprise_preview import AccountsEnterprisePreview
from dreamference.accounts.accounts_key_set import AccountsKeySet

BAD = [
    "+0.9.11",
    "0.+9.11",
    "0.9.+11",
    "0.9.1_1",
    "0.9. 11",
    " 0.9.11",
    "0.9.\u0661\u0661",
    "0.9.\u00b2",
    "0.9.",
    ".9.11",
    "0..11",
    "0.9",
    "1",
    "1.0",
    "-",
    "0.9.11.x",
    "0.9.-11",
]
GOOD = ["0.9.11", "0.9.12", "0.10.0", "1.0.0", "0.9.11-rc.2", "0.9.11+build.5", "0.9.11.1"]


@pytest.mark.parametrize(
    "check", [AccountsKeySet.can_reread, AccountsEnterprisePreview.can_enforce]
)
def test_a_release_is_plain_ascii_dotted_digits(check):
    assert not any(check(text) for text in BAD)
    assert all(check(text) for text in GOOD)
    assert not check(None)
    assert not check("")


@pytest.mark.parametrize(
    "check", [AccountsKeySet.can_reread, AccountsEnterprisePreview.can_enforce]
)
def test_a_release_of_thousands_of_digits_is_refused_not_raised(check):
    assert check("0.9." + "1" * 5000) is False
    assert check("1" * 5000 + ".0.0") is False
