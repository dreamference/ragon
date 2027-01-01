"""A first sign-in at a primary whose own name for itself is not the address its computers use.

Kept apart from tests/test_first_sign_in_terminal.py, which the release check runs: there an expected
failure counts as one. The same switches arm it.
"""

from http import HTTPStatus

import pytest

from tests.test_accounts_signin_browser import drive
from tests.test_first_sign_in_terminal import (  # noqa: F401 - shared fixture
    computer,
    polls,
    pytestmark,
    running,
    shown_code,
    signed_in,
)


class CodeRefusedError(Exception):
    """The service approved the terminal's code and then refused to exchange it."""


@pytest.fixture
def renamed_primary(claim, tmp_path, monkeypatch):
    with running(claim, tmp_path, monkeypatch, name="box.local") as made:
        yield made


def exchanged(primary):
    """The requests for a session that came after the terminal was told of the approval."""
    told = [each for each in polls(primary) if each.status == HTTPStatus.OK]
    later = primary.asked[primary.asked.index(told[0]) :] if told else []
    return [each for each in later if each.path == "/oauth/token"]


@pytest.mark.xfail(
    strict=True,
    raises=CodeRefusedError,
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
        terminal.wait_for(lambda: exchanged(renamed_primary), "exchange of the approved code", 40)
        if exchanged(renamed_primary)[0].status != HTTPStatus.OK:
            raise CodeRefusedError
        assert set(signed_in(computer, terminal)) == {"session"}
