"""Step-up in the accounts service (ADMIN_UI §3.5, §10; T7).

The password typed again, the empty password rule, the lock after five failures, and the grant
rules of the A14 review follow-ups 1 and 5.
"""

import json
import secrets
import urllib.parse

import pytest
from test_accounts_store import blank_password, empty_password_account

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
from dreamference.accounts.accounts_step_up import LOCK_S

ADMIN_PW = "admin-pass-1"
STEP = "/ragon/v1/users/me/step-up"


@pytest.fixture
def lines():
    return []


@pytest.fixture
def store(tmp_path, lines):
    return AccountsStore(
        tmp_path / "state" / "accounts.db", primary_name="box", audit_sink=lines.append
    )


@pytest.fixture
def clock():
    return [1_000_000.0]


@pytest.fixture
def oauth(store, tmp_path, lines, clock):
    signer = AccountsJwt(
        tmp_path / "state" / "key.pem", AccountsService.issuer("box"), "node-1", "box"
    )
    service = AccountsOauth(store, signer, log=lines.append)
    service.step_up.clock = lambda: clock[0]
    return service


def token_for(oauth, name, password, client="ragon-web"):
    body = urllib.parse.urlencode(
        {"grant_type": "password", "username": name, "password": password, "client_id": client}
    ).encode()
    status, _, answer = oauth.handle(
        "POST", "/oauth/token", {"content-type": "application/x-www-form-urlencoded"}, body
    )
    return status, answer


def step(oauth, token, password):
    headers = {"authorization": f"Bearer {token}", "content-type": "application/json"}
    status, _, body = oauth.handle(
        "POST", STEP, headers, json.dumps({"password": password}).encode()
    )
    return status, body


@pytest.fixture
def admin(oauth, store):
    store.create_user("t-admin", ADMIN_PW)
    status, answer = token_for(oauth, "t-admin", ADMIN_PW)
    assert status == 200
    return answer["access_token"]


def test_the_right_password_passes_and_a_wrong_one_is_refused(oauth, admin):
    assert step(oauth, admin, ADMIN_PW) == (200, {"ok": True})
    status, body = step(oauth, admin, "nope")
    assert status == 403 and body["error"]["code"] == "invalid_password"
    assert step(oauth, admin, "")[0] == 403


def test_five_wrong_passwords_lock_step_up_for_ten_minutes(oauth, admin, clock, lines):
    for _ in range(5):
        assert step(oauth, admin, "nope")[0] == 403
    status, body = step(oauth, admin, ADMIN_PW)
    assert status == 429 and body["error"]["code"] == "step_up_locked"
    assert any("event=stepup" in line and "result=locked" in line for line in lines)
    clock[0] += LOCK_S - 1
    assert step(oauth, admin, ADMIN_PW)[0] == 429
    clock[0] += 2
    assert step(oauth, admin, ADMIN_PW) == (200, {"ok": True})


def test_failures_older_than_ten_minutes_do_not_count(oauth, admin, clock):
    for _ in range(4):
        step(oauth, admin, "nope")
    clock[0] += 11 * 60
    for _ in range(4):
        assert step(oauth, admin, "nope")[0] == 403
    assert step(oauth, admin, ADMIN_PW)[0] == 200


def test_a_success_clears_the_count(oauth, admin):
    for _ in range(4):
        step(oauth, admin, "nope")
    assert step(oauth, admin, ADMIN_PW)[0] == 200
    for _ in range(4):
        assert step(oauth, admin, "nope")[0] == 403


def test_an_account_with_no_password_proves_nothing_even_when_empty_is_typed(oauth, store, admin):
    me = {"authorization": f"Bearer {admin}"}
    assert oauth.handle("GET", "/ragon/v1/users/me", me, b"")[2]["has_password"] is True
    blank_password(store, "t-admin")  # a session opened earlier outlives the change
    assert oauth.handle("GET", "/ragon/v1/users/me", me, b"")[2]["has_password"] is False
    for typed in ("", "x", ADMIN_PW):
        status, body = step(oauth, admin, typed)
        assert status == 403 and body["error"]["code"] == "no_password"


def test_only_a_signed_in_admin_session_may_ask(oauth, store, admin):
    store.create_user("t-plain", "plain-pass-1")
    status, answer = token_for(oauth, "t-plain", "plain-pass-1", client="ragon")
    assert status == 200
    assert step(oauth, answer["access_token"], "plain-pass-1")[0] == 403
    assert step(oauth, "garbage", ADMIN_PW)[0] == 401


def test_an_empty_password_account_must_set_a_new_one_on_every_client(oauth, store):
    empty_password_account(store, "t-first")  # the first account is the admin
    empty_password_account(store, "t-plain")
    for name in ("t-first", "t-plain"):
        for client in ("ragon", "ragon-web"):
            status, answer = token_for(oauth, name, "", client=client)
            assert (status, answer["error"]) == (400, "password_change_required")
    chosen = secrets.token_urlsafe(18)
    assert token_for(oauth, "t-first", chosen, client="ragon")[0] == 400
    body = urllib.parse.urlencode(
        {
            "grant_type": "password",
            "username": "t-first",
            "password": "",
            "client_id": "ragon-web",
            "new_password": chosen,
        }
    ).encode()
    headers = {"content-type": "application/x-www-form-urlencoded"}
    assert oauth.handle("POST", "/oauth/token", headers, body)[0] == 200
    assert token_for(oauth, "t-first", chosen, client="ragon")[0] == 200
    assert token_for(oauth, "t-first", "", client="ragon")[0] == 400


@pytest.mark.parametrize("client", ["Ragon-Web", " ragon-web", "RAGON-WEB ", "ragon-web\t"])
def test_a_lookalike_of_the_reserved_client_is_refused_everywhere(oauth, admin, client):
    assert token_for(oauth, "t-admin", ADMIN_PW, client=client)[0] == 400
    for path in ("/oauth/device/code", "/api/accounts/deviceauth/usercode"):
        body = json.dumps({"client_id": client}).encode()
        status, _, answer = oauth.handle("POST", path, {"content-type": "application/json"}, body)
        assert status == 400 and answer["error"] == "unauthorized_client"


def test_the_first_account_cannot_be_made_with_an_empty_password(oauth):
    fields = {
        "grant_type": "password",
        "username": "t-first",
        "password": "",
        "client_id": "ragon-web",
        "create": "true",
    }
    body = urllib.parse.urlencode(fields).encode()
    headers = {"content-type": "application/x-www-form-urlencoded", "x-ragon-local": "1"}
    status, _, answer = oauth.handle("POST", "/oauth/token", headers, body)
    assert (status, answer["error"]) == (400, "invalid_request")
    assert "empty" in answer["error_description"]
