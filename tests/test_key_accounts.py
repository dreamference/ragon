"""The accounts of a node that may have this machine's key: event x state (#1756)."""

import pytest

from dreamference.node.key_accounts import CONFIRMED, SENT, TAKEN_BACK, KeyAccounts

EARLIER = {"node": "n", "user": "owner", "membership": "earlier"}
ENTRIES = {
    "not listed": {**EARLIER, "user": "first"},
    SENT: {**EARLIER, "unconfirmed": True},
    CONFIRMED: EARLIER,
    TAKEN_BACK: {**EARLIER, "unconfirmed": True, "unpair_confirmed": True},
    "unpaired": {**EARLIER, "unpair_confirmed": True},
    "wiped": {**EARLIER, "wipe_confirmed": True},
    "noted": {**EARLIER, "user": "first", "other_accounts": {"owner": "earlier"}},
    "leaving": {**EARLIER, "open": ["row", "node"]},
    "has left": {**EARLIER, "open": ["pin"]},
}
ATTEMPT = {"node": "n", "user": "owner", "membership": "attempt"}
# The state of `owner` before, after its key is about to be sent, when that attempt then certainly
# left none, and when the node said instead that the key is gone.
TABLE = [
    ("not listed", None, SENT, None, None),
    (SENT, SENT, SENT, SENT, TAKEN_BACK),
    (CONFIRMED, CONFIRMED, CONFIRMED, CONFIRMED, TAKEN_BACK),
    (TAKEN_BACK, TAKEN_BACK, SENT, TAKEN_BACK, TAKEN_BACK),
    ("unpaired", TAKEN_BACK, CONFIRMED, TAKEN_BACK, TAKEN_BACK),
    ("wiped", TAKEN_BACK, CONFIRMED, TAKEN_BACK, TAKEN_BACK),
    ("noted", SENT, SENT, SENT, None),
    ("leaving", CONFIRMED, CONFIRMED, CONFIRMED, CONFIRMED),  # its step is struck out for that
    ("has left", TAKEN_BACK, SENT, TAKEN_BACK, TAKEN_BACK),
]


@pytest.mark.parametrize(("name", "before", "sent", "not_taken", "taken_back"), TABLE)
def test_each_event_leaves_the_state_of_the_table(name, before, sent, not_taken, taken_back):
    entry = ENTRIES[name]
    after = KeyAccounts.sent(entry, ATTEMPT)
    ends = {
        "sent": after,
        "not taken": KeyAccounts.not_taken(after, ATTEMPT, entry),
        "taken back": KeyAccounts.taken_back(after, {**ATTEMPT, "membership": "earlier"}),
    }
    assert KeyAccounts.state(entry, "owner") == before
    assert {event: KeyAccounts.state(end, "owner") for event, end in ends.items()} == {
        "sent": sent,
        "not taken": not_taken,
        "taken back": taken_back,
    }
    for end in (entry, *ends.values()):
        listed = KeyAccounts.state(end, "owner") in (SENT, CONFIRMED)
        assert ("owner" in KeyAccounts.may_have(end)) is listed, "the entry stays for it"


def test_an_event_of_one_account_changes_no_other():
    entry = {**ENTRIES[SENT], "other_accounts": {"guest": "g"}}
    ended = KeyAccounts.taken_back(entry, entry)
    assert KeyAccounts.may_have(ended) == {"guest": "g"}
    assert KeyAccounts.may_have(KeyAccounts.taken_back(entry, {**entry, "user": "guest"})) == {
        "owner": "earlier"
    }
    assert KeyAccounts.may_have(KeyAccounts.given_up(ended)) == {}


def test_an_attempt_that_was_refused_ends_only_its_own_record():
    own = {**ATTEMPT, "unconfirmed": True}
    assert KeyAccounts.may_have(KeyAccounts.not_taken(own, own, None)) == {}
    assert KeyAccounts.not_taken(ENTRIES[SENT], ATTEMPT, None) == ENTRIES[SENT]


def test_a_key_that_came_with_another_wipe_token_is_not_the_one_that_is_gone():
    entry = {**EARLIER, "wipe_token": "new"}
    assert KeyAccounts.taken_back(entry, {**EARLIER, "wipe_token": "old"}) == entry


def test_a_key_sent_again_after_the_node_left_needs_its_host_key():
    assert KeyAccounts.sent({**EARLIER, "open": ["row"]}, ATTEMPT)["open"] == ["row", "pin"]
