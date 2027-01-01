"""Open faults that the live-node tests found. Kept apart: the release check counts an expected failure as one."""

from contextlib import ExitStack

import pytest
from ragon_stand_in import StandInModel

from tests.live_node import NEEDS_RAGON, LiveNode, NodeWithoutAccounts, short_folder

pytestmark = NEEDS_RAGON


@pytest.fixture
def stack():
    with ExitStack() as made:
        yield made


@pytest.mark.xfail(
    strict=True, raises=AssertionError, reason="bug #6964: unable to get local issuer certificate"
)
def test_another_account_of_the_primarys_machine_goes_on_when_the_primary_is_back(stack, claim):
    """A `ragon` started while the primary is away waits; the primary's return has to end the wait."""
    model = stack.enter_context(StandInModel())
    homes = short_folder(stack)
    primary = LiveNode(stack, homes / "primary", claim, model, users=["alice"])
    computer = primary.computer(homes / "another-account")
    computer.sign_in("alice")
    primary.stop()
    waiting = computer.start("exec", "--skip-git-repo-check", "asked before the return")
    stack.callback(waiting.stop)
    waiting.wait_for("Waiting for the model server")
    primary.start_accounts()
    primary.start_gate()
    assert waiting.ended(20), waiting.text()


@pytest.mark.xfail(
    strict=True, raises=AssertionError, reason="bug #6969: Not signed in. Run ragon login."
)
def test_the_status_of_a_node_without_accounts_does_not_ask_for_a_sign_in(stack, claim):
    """`ragon login` cannot sign anybody in there, so the status must not send a person to it."""
    model = stack.enter_context(StandInModel())
    computer = NodeWithoutAccounts(stack, short_folder(stack), claim, model).computer()
    computer.confirm()
    shown = computer.run("login", "status").stdout
    assert "Run ragon login" not in shown, shown
