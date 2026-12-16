"""Refresh-token rotation on use (enterprise sign-in spec 6.2)."""

import json
import urllib.parse

import pytest

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
from dreamference.accounts.refresh_rotation import GRACE_S

PASSWORD = "rotation-pass-1"


class Clock:
    def __init__(self):
        self.now = 1_000_000.0

    def __call__(self):
        return self.now


@pytest.fixture
def lines():
    return []


@pytest.fixture
def clock():
    return Clock()


@pytest.fixture
def store(tmp_path, lines):
    return AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=lines.append)


@pytest.fixture
def oauth(store, tmp_path, lines, clock):
    signer = AccountsJwt(tmp_path / "key.pem", AccountsService.issuer("box"), "node-1", "box")
    handler = AccountsOauth(store, signer, log=lines.append)
    handler.rotation.clock = clock
    store.create_user("t-rot", PASSWORD)
    return handler


def sign_in(oauth):
    fields = {"grant_type": "password", "username": "t-rot", "password": PASSWORD, "client_id": "c"}
    body = urllib.parse.urlencode(fields).encode()
    status, _, answer = oauth.handle(
        "POST", "/oauth/token", {"content-type": "application/x-www-form-urlencoded"}, body
    )
    assert status == 200
    return answer["refresh_token"]


def refresh(oauth, token):
    fields = {"grant_type": "refresh_token", "refresh_token": token}
    status, _, answer = oauth.handle(
        "POST", "/oauth/token", {"content-type": "application/json"}, json.dumps(fields).encode()
    )
    return status, answer


def strict_session(oauth):
    """A session whose client stores successors: its second refresh carries the first successor."""
    first = sign_in(oauth)
    status, answer = refresh(oauth, first)
    assert status == 200
    status, answer = refresh(oauth, answer["refresh_token"])
    assert status == 200
    return first, answer["refresh_token"]


def test_every_refresh_answers_a_new_token_and_retires_the_presented_one(oauth, clock):
    first, current = strict_session(oauth)
    assert current != first
    status, answer = refresh(oauth, current)
    assert status == 200 and answer["refresh_token"] not in (first, current)
    # The session id (the company-session note keys on it) does not change.
    assert (
        oauth.store.sessions(oauth.store.verify_password("t-rot", PASSWORD)["user_id"])[0]["id"]
        == 1
    )


def test_tokens_are_stored_hashed_only(oauth, store):
    _, current = strict_session(oauth)
    dump = json.dumps(
        [list(map(str, r)) for r in store.db.execute("SELECT * FROM tokens").fetchall()]
    )
    dump += json.dumps(
        [list(map(str, r)) for r in store.db.execute("SELECT * FROM token_retired").fetchall()]
    )
    assert current not in dump


def test_a_concurrent_refresh_inside_the_grace_gets_the_same_successor(oauth, clock):
    _, current = strict_session(oauth)
    one = refresh(oauth, current)[1]["refresh_token"]
    clock.now += GRACE_S - 1
    status, two = refresh(oauth, current)
    assert status == 200 and two["refresh_token"] == one
    # The successor is the live token.
    assert refresh(oauth, one)[0] == 200


def test_a_used_token_after_the_grace_revokes_the_session(oauth, clock, lines, store):
    _, current = strict_session(oauth)
    successor = refresh(oauth, current)[1]["refresh_token"]
    clock.now += GRACE_S + 1
    status, answer = refresh(oauth, current)
    assert (status, answer["error"]) == (400, "invalid_grant")
    assert any("event=refresh-reuse" in line for line in lines)
    assert refresh(oauth, successor)[0] == 400
    assert store.db.execute("SELECT COUNT(*) FROM tokens WHERE revoked IS NULL").fetchone()[0] == 0


def test_the_grace_without_the_remembered_successor_refuses_but_keeps_the_session(oauth, clock):
    _, current = strict_session(oauth)
    successor = refresh(oauth, current)[1]["refresh_token"]
    oauth.rotation.recent.clear()  # a restart inside the window
    assert refresh(oauth, current)[0] == 400
    assert refresh(oauth, successor)[0] == 200


def test_a_legacy_session_keeps_a_reusable_token(oauth, store):
    first = sign_in(oauth)
    for _ in range(3):  # an old client never stores the successor
        status, answer = refresh(oauth, first)
        assert status == 200 and answer["refresh_token"]
    assert [row["machine"] for row in oauth.rotation.legacy_sessions()] != []
    assert store.refresh_token_valid(first)


def test_a_session_created_before_the_upgrade_is_legacy(tmp_path, lines, clock):
    store = AccountsStore(tmp_path / "old.db", primary_name="box", audit_sink=lines.append)
    store.create_user("t-rot", PASSWORD)
    token, _ = store.open_session("t-rot", "c", "m")
    signer = AccountsJwt(tmp_path / "key.pem", AccountsService.issuer("box"), "node-1", "box")
    oauth = AccountsOauth(store, signer, log=lines.append)
    assert refresh(oauth, token)[0] == 200
    assert refresh(oauth, token)[0] == 200
    assert len(oauth.rotation.legacy_sessions()) == 1


def test_legacy_sessions_are_counted_and_can_be_ended(oauth, store):
    first = sign_in(oauth)
    strict_session(oauth)
    assert len(oauth.rotation.legacy_sessions()) == 1
    assert oauth.rotation.end_legacy_sessions() == 1
    assert refresh(oauth, first)[0] == 400
    assert oauth.rotation.legacy_sessions() == []


def test_the_admin_command_lists_and_ends_legacy_sessions(oauth, store, capsys):
    import argparse

    from dreamference.accounts.accounts_admin import AccountsAdmin

    sign_in(oauth)
    AccountsAdmin._do_legacy_sessions(argparse.Namespace(end=False), store)
    assert capsys.readouterr().out.startswith("1 legacy sessions")
    AccountsAdmin._do_legacy_sessions(argparse.Namespace(end=True), store)
    assert "Ended 1" in capsys.readouterr().out


def revoke(oauth, token):
    fields = {"token": token, "token_type_hint": "refresh_token"}
    status, _, _ = oauth.handle(
        "POST", "/oauth/revoke", {"content-type": "application/json"}, json.dumps(fields).encode()
    )
    assert status == 200


def test_a_replayed_first_token_cannot_lock_out_the_client_that_stores_successors(oauth, clock):
    first = sign_in(oauth)
    legit = refresh(oauth, first)[1]["refresh_token"]
    clock.now += 600
    assert refresh(oauth, first)[0] == 200  # a thief with the first token, still legacy
    status, answer = refresh(oauth, legit)
    assert status == 200 and answer["refresh_token"]
    # The session is strict now: the thief's replay of the first token is a reuse.
    clock.now += GRACE_S + 1
    assert refresh(oauth, first)[0] == 400
    assert refresh(oauth, answer["refresh_token"])[0] == 400


@pytest.mark.parametrize("which", ["offered", "retired", "current"])
def test_logout_revokes_the_session_whichever_token_the_client_holds(oauth, store, which):
    first = sign_in(oauth)
    offered = refresh(oauth, first)[1]["refresh_token"]
    if which == "offered":
        held = offered  # a client that stored the successor but never used it
    else:
        current = refresh(oauth, offered)[1]["refresh_token"]
        held = offered if which == "retired" else current
    revoke(oauth, held)
    assert store.db.execute("SELECT COUNT(*) FROM tokens WHERE revoked IS NULL").fetchone()[0] == 0
    assert refresh(oauth, first)[0] == 400
