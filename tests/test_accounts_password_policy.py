"""The local password policy (specs/DREAMFERENCE_ENTERPRISE_AUTH.md §6.3); passwords made per run."""

import json
import secrets

import pytest
from test_accounts_enterprise_links import Primary, run
from test_accounts_store import empty_password_account

from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_password_policy import common_passwords
from dreamference.accounts.accounts_step_up import MUST_CHANGE, AccountsStepUp
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.accounts.invites import AccountsInvites

GOOD = "pw-" + secrets.token_urlsafe(16)


def make(tmp_path, mode: str = "off") -> tuple[AccountsStore, AccountsEnterpriseStore]:
    store = AccountsStore(tmp_path / "accounts.db", primary_name="puffin-main-box")
    state = AccountsEnterpriseStore(store)
    state.set_state("mode", mode)
    return store, state


@pytest.mark.parametrize("mode", ["optional", "required"])
@pytest.mark.parametrize(
    ("bad", "word"),
    [
        ("", "empty"),
        ("short-one", "at least 12"),
        ("Dana-The-Admin", "username"),
        ("PUFFIN-MAIN-BOX", "node's name"),
        ("Password1234", "common"),
        ("1q2w3e4r5t6y", "common"),
    ],
)
def test_each_rule_refuses_a_new_password_while_company_sign_in_is_on(tmp_path, mode, bad, word):
    store, _state = make(tmp_path, mode)
    with pytest.raises(AccountsError, match=word):
        store.create_user("dana-the-admin", bad)
    store.create_user("dana-the-admin", GOOD)
    with pytest.raises(AccountsError, match=word):
        store.set_password("dana-the-admin", bad)


def test_off_keeps_todays_rules_and_the_empty_password(tmp_path):
    store, _state = make(tmp_path)
    empty_password_account(store, "eve")
    assert store.verify_password("eve", "") is None
    signed = store.verify_password("eve", "", may_set=True)
    assert signed is not None and signed["must_change"]
    store.set_password("eve", "x")
    store.set_password("eve", "password")
    assert store.verify_password("eve", "password") is not None


def test_no_composition_rules_and_a_passphrase_passes(tmp_path):
    store, _state = make(tmp_path, "optional")
    store.create_user("ann", "alllowercasewordsonly")
    store.set_password("ann", "twelve chars!")


def test_the_bundled_list_is_offline_and_complete():
    words = common_passwords()
    assert 95_000 < len(words) <= 100_000
    assert {"password", "123456", "qwerty"} <= words


def test_an_empty_password_never_signs_in_with_the_policy_on_or_off(tmp_path):
    store, state = make(tmp_path)
    store.create_user("root", GOOD)
    empty_password_account(store, "eve")
    assert store.verify_password("eve", "") is None
    key_user = store.user_by_name("eve")

    state.set_state("mode", "optional")
    assert store.verify_password("eve", "") is None
    assert store.verify_password("eve", "", may_set=True)["must_change"]
    assert store.user_by_name("eve")["username"] == key_user["username"]
    state.set_state("mode", "off")
    assert store.verify_password("eve", "") is None


def test_a_below_policy_password_keeps_working_and_is_flagged_and_a_change_clears_it(tmp_path):
    store, state = make(tmp_path)
    store.create_user("root", GOOD)
    store.create_user("ann", "short")
    state.set_state("mode", "optional")

    user = store.verify_password("ann", "short")
    assert user is not None and not user["must_change"]
    assert store.policy.report()["below_policy"] == {"count": 1, "usernames": ["ann"]}
    with pytest.raises(AccountsError):
        store.set_password("ann", "short-again")
    store.set_password("ann", GOOD)
    assert store.policy.report()["below_policy"]["count"] == 0


def test_a_local_admin_below_policy_must_change_before_the_next_session(tmp_path):
    store, state = make(tmp_path)
    store.create_user("root", "weak")
    state.set_state("mode", "optional")

    user = store.verify_password("root", "weak")
    assert user is not None and user["must_change"]
    assert store.policy.report()["below_policy_admins"]["usernames"] == ["root"]
    with pytest.raises(AccountsError):
        store.set_password("root", "weak")
    store.set_password("root", GOOD)
    again = store.verify_password("root", GOOD)
    assert again is not None and not again["must_change"]


def test_invite_redemption_and_reset_completion_apply_the_policy(tmp_path):
    store, _state = make(tmp_path, "optional")
    store.create_user("root", GOOD)
    invites = AccountsInvites(store)
    made = invites.issue("root", "user")
    with pytest.raises(AccountsError, match="at least 12"):
        invites.redeem(made["code"], "ann", "her-own")
    assert invites.redeem(made["code"], "ann", GOOD)["username"] == "ann"

    started = invites.reset("root", "ann", hand_over=True, step_up=True)
    secret = started["once"].split("=", 1)[1]
    with pytest.raises(AccountsError, match="at least 12"):
        invites.redeem_reset(secret, "fresh")
    assert invites.redeem_reset(secret, GOOD) == {"username": "ann"}


def test_an_admin_set_temporary_password_meets_the_policy(tmp_path):
    store, _state = make(tmp_path, "optional")
    store.create_user("root", GOOD)
    store.create_user("eve", GOOD)
    once = store.reset_password("eve")
    assert store.policy.problem(once, "eve") is None
    assert store.policy.report()["below_policy"]["count"] == 0


def test_linking_needs_a_password_that_meets_the_policy(tmp_path):
    primary = Primary(tmp_path / "accounts.db")
    primary.state.set_state("mode", "off")
    primary.store.create_user("weakling", "short")
    primary.state.set_state("mode", "optional")
    tokens = primary.session("weakling", "short")  # a below-policy password still signs in
    status, refusal = primary.start_link(tokens, "short")
    assert (status, refusal["error"]) == (403, "below-policy")
    primary.store.set_password("weakling", "a-much-better-passphrase")
    better = "a-much-better-passphrase"
    status, started = primary.start_link(primary.session("weakling", better), better)
    assert status == 200, started


def test_the_report_names_empty_and_below_policy_accounts_and_never_a_password(tmp_path, capsys):
    primary = Primary(tmp_path / "accounts.db")
    store = primary.store
    state = primary.state
    state.set_state("mode", "off")
    empty_password_account(store, "eve")
    store.create_user("ann", "tiny")
    store.create_user("bob", GOOD)
    store.create_user("svc", GOOD, service=True)
    state.set_state("mode", "optional")
    store.verify_password("ann", "tiny")

    report = store.policy.report()
    assert report["active"]
    assert report["empty"] == {"count": 1, "usernames": ["eve"]}
    assert report["below_policy"] == {"count": 1, "usernames": ["ann"]}
    assert report["unchecked"] == 1  # bob: made before it turned on, not seen since

    assert run(primary, "password-policy") == 0
    out = capsys.readouterr().out
    assert "1 empty password" in out and "eve" in out and "ann" in out
    assert "tiny" not in out and GOOD not in out


def token_grant(primary: Primary, name: str, password: str, **extra: str) -> tuple[int, dict]:
    status, _headers, body = primary.oauth.token(
        {"content-type": "application/json"},
        json.dumps(
            {
                "grant_type": "password",
                "username": name,
                "password": password,
                "client_id": "ragon",
                **extra,
            }
        ).encode(),
    )
    return status, body


def test_a_below_policy_admin_changes_the_password_inside_the_sign_in(tmp_path):
    primary = Primary(tmp_path / "accounts.db")
    primary.state.set_state("mode", "off")
    primary.store.create_user("boss", "weak")
    primary.store.set_role("boss", "admin")
    primary.state.set_state("mode", "optional")

    status, body = token_grant(primary, "boss", "weak")
    assert (status, body["error"]) == (400, "password_change_required")
    status, body = token_grant(primary, "boss", "weak", new_password="weak-again")
    assert status == 400
    status, body = token_grant(primary, "boss", "weak", new_password=GOOD)
    assert status == 200, body
    assert token_grant(primary, "boss", GOOD)[0] == 200


def test_a_company_linked_admin_owing_a_change_gets_no_session(tmp_path):
    primary = Primary(tmp_path / "accounts.db")
    tokens = primary.session("root")
    status, started = primary.start_link(tokens)
    assert status == 200, started
    assert primary.linking(started)["ok"]
    primary.store.require_new_password("root")

    again, _answer = primary.sign_in()
    status, body = primary.post("handoff", handle=again["handle"])
    assert (status, body["error"]) == (400, "password_change_required")


def test_the_second_step_refuses_an_admins_below_policy_password_and_flags_it(tmp_path):
    store, state = make(tmp_path)
    store.create_user("boss", "weak")
    state.set_state("mode", "optional")
    assert store.verify_password("boss", "weak") is not None
    store.db.execute("DELETE FROM password_checks")
    store.db.execute("UPDATE users SET must_change = 0")
    store.db.commit()

    step_up = AccountsStepUp(store)
    assert step_up.check("boss", "weak") == MUST_CHANGE
    assert store.user_by_name("boss")["must_change"]
    assert store.policy.report()["below_policy_admins"]["usernames"] == ["boss"]


def test_promotion_to_admin_needs_a_password_that_meets_the_policy(tmp_path):
    store, state = make(tmp_path)
    store.create_user("root", GOOD)
    empty_password_account(store, "eve")
    store.create_user("ann", "tiny")
    store.create_user("bob", GOOD)
    state.set_state("mode", "optional")
    store.verify_password("ann", "tiny")
    for name in ("eve", "ann"):
        with pytest.raises(AccountsError, match="before becoming an admin"):
            store.set_role(name, "admin")
    store.set_role("bob", "admin")
    state.set_state("mode", "off")
    store.set_role("eve", "admin")


def test_a_password_set_while_off_drops_the_earlier_verdict(tmp_path):
    store, state = make(tmp_path, "optional")
    store.create_user("root", GOOD)
    store.create_user("ann", GOOD)
    assert store.policy.report()["unchecked"] == 0
    state.set_state("mode", "off")
    store.set_password("ann", "short")
    state.set_state("mode", "optional")
    assert store.policy.report()["unchecked"] == 1
