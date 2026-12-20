"""Pairing codes burn after repeated wrong redemptions (spec §6.1)."""

import time

import pytest

from dreamference.accounts import AccountsBindings, AccountsError, AccountsStore
from dreamference.accounts.accounts_limiter import ATTEMPTS_PER_REQUEST


@pytest.fixture
def bindings(tmp_path):
    store = AccountsStore(tmp_path / "a.db", primary_name="box", audit_sink=lambda _l: None)
    store.create_user("alice", "pw-alice-1")
    return AccountsBindings(store)


def code_for_alice(bindings):
    user = bindings.store.user_by_name("alice")
    return bindings.create_code(user["user_id"], "telegram")["code"]


def test_the_limit_of_wrong_redemptions_burns_the_live_code(bindings):
    code = code_for_alice(bindings)
    for _ in range(ATTEMPTS_PER_REQUEST):
        with pytest.raises(AccountsError):
            bindings.redeem(code, "matrix", "1")  # right code, wrong chat kind
    with pytest.raises(AccountsError):
        bindings.redeem(code, "telegram", "1")  # the right call is now too late
    row = bindings.store.db.execute("SELECT consumed FROM pairing_codes").fetchone()
    assert row["consumed"] == 1


def test_one_fewer_wrong_redemption_leaves_the_code_usable(bindings):
    code = code_for_alice(bindings)
    for _ in range(ATTEMPTS_PER_REQUEST - 1):
        with pytest.raises(AccountsError):
            bindings.redeem(code, "matrix", "1")
    assert bindings.redeem(code, "telegram", "1")["chat_kind"] == "telegram"


def test_wrong_redemptions_of_an_unknown_or_expired_code_keep_no_count(bindings):
    for _ in range(ATTEMPTS_PER_REQUEST + 2):
        with pytest.raises(AccountsError):
            bindings.redeem("NOSUCHCODE", "telegram", "1")
    assert bindings.wrong == {}
    code = code_for_alice(bindings)
    with bindings.store.db:
        bindings.store.db.execute("UPDATE pairing_codes SET expires = ?", (time.time() - 1,))
    with pytest.raises(AccountsError):
        bindings.redeem(code, "telegram", "1")
    assert bindings.wrong == {}


def test_a_typed_code_with_dashes_and_lower_case_still_counts_against_the_code(bindings):
    code = code_for_alice(bindings)
    typed = f"{code[:3].lower()}-{code[3:]}"
    for _ in range(ATTEMPTS_PER_REQUEST):
        with pytest.raises(AccountsError):
            bindings.redeem(typed, "matrix", "1")
    row = bindings.store.db.execute("SELECT consumed FROM pairing_codes").fetchone()
    assert row["consumed"] == 1
