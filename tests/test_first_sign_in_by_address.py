"""A first sign-in at a primary whose own name for itself is not the address its computers use.

Kept apart from tests/test_first_sign_in_terminal.py, which the release check runs: there an expected
failure counts as one. The same switches arm it.
"""

import pytest

from tests.test_accounts_signin_browser import drive
from tests.test_first_sign_in_terminal import (  # noqa: F401 - shared fixture
    computer,
    pytestmark,
    running,
    shown_code,
    signed_in,
)


@pytest.fixture
def renamed_primary(claim, tmp_path, monkeypatch):
    with running(claim, tmp_path, monkeypatch, name="box.local") as made:
        yield made


@pytest.mark.xfail(
    strict=True,
    raises=AssertionError,
    reason="bug #6951: the code is bound to the primary's own name, not to the address in use",
)
def test_a_one_time_code_signs_in_at_a_primary_reached_by_another_address(
    renamed_primary,
    computer,  # noqa: F811 - shared fixture
):
    """As by its address on a VPN: the primary's own name for itself is another one."""
    computer = computer(renamed_primary)
    with computer.terminal() as terminal:
        code = shown_code(computer, terminal)
        drive(renamed_primary.web, "device-approve", USER_CODE=code)
        assert set(signed_in(computer, terminal)) == {"session"}
