"""Invites and reset links (admin UI spec T21, RQ-27.1, RQ-27.2).

Single use, expiry, role, step-up, no secret in any answer or audit line, the bound-chat reset and the hand-over.
"""

import pytest

from dreamference.accounts import AccountsStore
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_store import NO_PASSWORD_HASH
from dreamference.accounts.groups import GROUPS_FILE, AccountsGroups
from dreamference.accounts.invites import AccountsInvites


class Clock:
    def __init__(self) -> None:
        self.now = 1_000_000.0

    def __call__(self) -> float:
        return self.now


def _setup(tmp_path):
    lines: list[str] = []
    sent: list[tuple[str, str, str]] = []
    store = AccountsStore(tmp_path / "a.db", audit_sink=lines.append)
    store.create_user("root", "pw")
    clock = Clock()
    inv = AccountsInvites(store, sender=lambda k, i, t: sent.append((k, i, t)), clock=clock)
    return store, inv, lines, sent, clock


def test_invite_is_single_use_and_the_person_sets_the_password(tmp_path):
    store, inv, lines, _sent, _clock = _setup(tmp_path)
    made = inv.issue("root", "user")
    assert made["link"].startswith("/invite#token=") and len(made["code"]) == 9
    user = inv.redeem(made["link"].split("=", 1)[1], "ann", "her-own")
    assert user["role"] == "user"
    assert store.verify_password("ann", "her-own") is not None
    with pytest.raises(AccountsError):
        inv.redeem(made["code"], "bob", "x")
    assert any("invite-issue" in line for line in lines) and any(
        "invite-use" in line for line in lines
    )
    assert not any(
        made["code"].replace("-", "") in line or made["link"][14:] in line for line in lines
    )


def test_short_code_works_typed_loosely_and_expiry_refuses(tmp_path):
    _store, inv, _l, _s, clock = _setup(tmp_path)
    made = inv.issue("root", expires=120)
    clock.now += 121
    with pytest.raises(AccountsError):
        inv.redeem(made["code"], "ann", "x")
    made = inv.issue("root")
    assert inv.redeem(made["code"].lower().replace("-", " "), "ann", "x")["username"] == "ann"


def test_expiry_bounds_and_the_open_list_and_revoke(tmp_path):
    _store, inv, _l, _s, _c = _setup(tmp_path)
    for bad in (0, 59, 31 * 24 * 3600):
        with pytest.raises(AccountsError):
            inv.issue("root", expires=bad)
    made = inv.issue("root", note="for ann")
    assert [i["invite_id"] for i in inv.open_invites()] == [made["invite_id"]]
    assert "link" not in inv.open_invites()[0]
    assert inv.revoke(made["invite_id"], "root") is True
    assert inv.revoke(made["invite_id"], "root") is False
    with pytest.raises(AccountsError):
        inv.redeem(made["code"], "ann", "x")


def test_admin_role_needs_step_up_and_is_carried(tmp_path):
    store, inv, _l, _s, _c = _setup(tmp_path)
    with pytest.raises(AccountsError):
        inv.issue("root", "admin")
    with pytest.raises(AccountsError):
        inv.issue("root", "owner")
    made = inv.issue("root", "admin", step_up=True)
    assert inv.redeem(made["code"], "adm2", "x")["role"] == "admin"
    assert store.user_by_name("adm2")["role"] == "admin"


def test_a_taken_name_leaves_the_invite_open(tmp_path):
    _store, inv, _l, _s, _c = _setup(tmp_path)
    made = inv.issue("root")
    with pytest.raises(AccountsError):
        inv.redeem(made["code"], "root", "x")
    assert inv.redeem(made["code"], "ann", "x")["username"] == "ann"


def _bound_person(store, inv):
    store.create_user("ann", "old")
    user = store.user_by_name("ann")
    inv.bindings.bind(user, "signal", "+100")
    return inv.bindings.list(user["user_id"])[0]["id"]


def test_reset_goes_only_to_the_bound_chat_and_the_answer_holds_no_link(tmp_path):
    store, inv, lines, sent, _c = _setup(tmp_path)
    chat = _bound_person(store, inv)
    token = store.issue_refresh_token("ann", "c", "m")
    with pytest.raises(AccountsError):
        inv.reset("root", "ann", channel=chat)  # no step-up
    answer = inv.reset("root", "ann", channel=chat, step_up=True, base_url="http://n")
    assert answer == {"sent": "sent to signal", "once": ""}
    assert len(sent) == 1 and sent[0][:2] == ("signal", "+100")
    link = sent[0][2].split("http://n", 1)[1]
    assert not any(link[14:] in line for line in lines)
    assert not store.refresh_token_valid(token)
    assert inv.take_notices(store.user_by_name("ann")["user_id"])
    assert inv.redeem_reset(link.split("=", 1)[1], "fresh")["username"] == "ann"
    assert store.verify_password("ann", "fresh") is not None
    with pytest.raises(AccountsError):
        inv.redeem_reset(link.split("=", 1)[1], "again")
    assert any("reset-issue" in x for x in lines) and any("reset-use" in x for x in lines)
    assert len(inv.take_notices(store.user_by_name("ann")["user_id"])) == 1


def test_reset_of_an_account_with_no_password_is_refused_before_anything_changes(tmp_path):
    store, inv, _l, sent, _c = _setup(tmp_path)
    chat = _bound_person(store, inv)
    token = store.issue_refresh_token("ann", "c", "m")
    store.db.execute(
        "UPDATE users SET password_hash = ? WHERE username = 'ann'", (NO_PASSWORD_HASH,)
    )
    store.db.commit()

    with pytest.raises(AccountsError, match="temp-password"):
        inv.reset("root", "ann", channel=chat, step_up=True)

    assert not sent and store.refresh_token_valid(token)


def test_reset_refuses_a_chat_that_is_not_the_persons_and_failed_sends(tmp_path):
    store, inv, _l, _s, _c = _setup(tmp_path)
    _bound_person(store, inv)
    with pytest.raises(AccountsError):
        inv.reset("root", "ann", channel="nope", step_up=True)
    with pytest.raises(AccountsError):
        inv.reset("root", "ann", step_up=True)
    chat = inv.bindings.list(store.user_by_name("ann")["user_id"])[0]["id"]
    with pytest.raises(AccountsError):
        inv.reset("root", "ann", channel=chat, hand_over=True, step_up=True)

    def boom(*_a):
        raise OSError("down")

    inv.sender = boom
    with pytest.raises(AccountsError):
        inv.reset("root", "ann", channel=chat, step_up=True)
    assert inv.take_notices(store.user_by_name("ann")["user_id"]) == []


def test_hand_over_only_without_a_bound_chat_with_audit_and_notice(tmp_path):
    store, inv, lines, _s, _c = _setup(tmp_path)
    store.create_user("bob", "old")
    answer = inv.reset("root", "bob", hand_over=True, step_up=True)
    assert answer["once"].startswith("/invite#token=")
    assert answer["page"] == "Give this link to bob only; using it yourself is recorded."
    inv.redeem_reset(answer["once"].split("=", 1)[1], "new")
    assert [x for x in lines if "reset-issue" in x and "by=root" in x]
    assert [x for x in lines if "reset-use" in x and "by=root" in x and "hand-over" in x]
    notes = inv.take_notices(store.user_by_name("bob")["user_id"])
    assert len(notes) == 2 and "hand-over" in notes[1]
    # a chat bound later still leaves the notice for a person who has not signed in: refused now
    _bound_person_two = inv.bindings.bind(store.user_by_name("bob"), "signal", "+200")
    with pytest.raises(AccountsError):
        inv.reset("root", "bob", hand_over=True, step_up=True)


def test_a_user_invite_on_a_store_without_an_admin_makes_no_account(tmp_path):
    lines: list[str] = []
    store = AccountsStore(tmp_path / "z.db", audit_sink=lines.append)
    inv = AccountsInvites(store, sender=lambda k, i, t: None, clock=Clock())
    made = inv.issue("setup", "user")
    with pytest.raises(AccountsError):
        inv.redeem(made["code"], "eve", "pw")
    with pytest.raises(AccountsError):
        store.user_by_name("eve")
    first = inv.issue("setup", "admin", step_up=True)
    assert inv.redeem(first["code"], "root", "pw")["role"] == "admin"
    with pytest.raises(AccountsError):
        inv.redeem(first["code"], "mallory", "pw")
    assert inv.redeem(made["code"], "ann", "pw")["role"] == "user"
    with pytest.raises(AccountsError):
        inv.redeem(made["code"], "bob", "pw")


def test_the_invite_puts_the_new_account_into_its_group(tmp_path):
    _store, inv, _l, _s, _c = _setup(tmp_path)
    groups = AccountsGroups(tmp_path / GROUPS_FILE)
    groups.set_group("research", ["root"], sessions=2)
    made = inv.issue("root", group="research")
    inv.redeem(made["code"], "ann", "her-own")
    assert groups.group_of("ann") == "research"
    assert groups.list_groups()["research"] == {
        "members": ["ann", "root"],
        "sessions": 2,
        "tokensPerDay": None,
    }


def test_an_invite_whose_group_is_gone_gives_no_group_and_tells_the_admin(tmp_path):
    _store, inv, lines, _s, _c = _setup(tmp_path)
    groups = AccountsGroups(tmp_path / GROUPS_FILE)
    groups.set_group("research", [])
    made = inv.issue("root", group="research")
    groups.remove_group("research")
    assert inv.redeem(made["code"], "ann", "her-own")["username"] == "ann"
    assert groups.group_of("ann") is None and groups.list_groups() == {}
    told = [line for line in lines if "invite-group-not-applied:group=research" in line]
    assert len(told) == 1 and "user=ann" in told[0] and "by=root" in told[0]


@pytest.mark.parametrize("hand_over", [False, True])
def test_a_reset_with_no_chat_sender_gives_the_admin_the_link_to_hand_over(tmp_path, hand_over):
    store, inv, lines, _sent, _c = _setup(tmp_path)
    chat = _bound_person(store, inv)
    inv.sender = None
    token = store.issue_refresh_token("ann", "c", "m")
    target = {"hand_over": True} if hand_over else {"channel": chat}
    answer = inv.reset("root", "ann", step_up=True, **target)
    assert answer["once"].startswith("/invite#token=")
    assert "nothing was sent" in answer["page"]
    assert "Give this link to ann only" in answer["page"]
    assert not store.refresh_token_valid(token)
    secret = answer["once"].split("=", 1)[1]
    assert not any(secret in line for line in lines)
    assert inv.redeem_reset(secret, "fresh")["username"] == "ann"
    assert [x for x in lines if "reset-use" in x and "hand-over" in x]


def test_a_reset_with_no_chat_sender_still_refuses_a_chat_that_is_not_the_persons(tmp_path):
    store, inv, _l, _s, _c = _setup(tmp_path)
    _bound_person(store, inv)
    inv.sender = None
    with pytest.raises(AccountsError):
        inv.reset("root", "ann", channel="nope", step_up=True)
