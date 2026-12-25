"""`/users reset|promote|demote|remove` against the real accounts service (tracker #3634).

The requests are the ones ``ragon-rs/src/auth/slash.rs`` forms (its own test pins them), sent over
HTTP to the service with its real store. Every outcome is read from the store or from a sign-in.
"""

import json
import threading
import urllib.error
import urllib.parse
import urllib.request

import pytest

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
from dreamference.accounts.accounts_bindings import AccountsBindings
from dreamference.accounts.groups import GROUPS_FILE, AccountsGroups

ADMIN = "first-password-long-enough"
OTHER = "second-password-long-enough"


@pytest.fixture
def stack(tmp_path):
    store = AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=lambda _l: None)
    signer = AccountsJwt(tmp_path / "key.pem", AccountsService.issuer("box"), "node-1", "box")
    store.create_user("alice", ADMIN)
    store.create_user("bob", OTHER)
    oauth = AccountsOauth(store, signer, log=lambda _l: None)
    service = AccountsService.server(oauth, port=0)
    threading.Thread(target=service.serve_forever, daemon=True).start()
    yield {
        "store": store,
        "path": tmp_path,
        "url": f"http://127.0.0.1:{service.server_address[1]}",
    }
    service.shutdown()


def send(stack, method, path, bearer=None, body=None, form=None):
    data = None
    headers = {}
    if body is not None:
        data = json.dumps(body).encode()
        headers["Content-Type"] = "application/json"
    if form is not None:
        data = urllib.parse.urlencode(form).encode()
        headers["Content-Type"] = "application/x-www-form-urlencoded"
    if bearer:
        headers["Authorization"] = f"Bearer {bearer}"
    request = urllib.request.Request(stack["url"] + path, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            return response.status, json.load(response)
    except urllib.error.HTTPError as error:
        return error.code, json.load(error)


def sign_in(stack, name, password):
    form = {"grant_type": "password", "username": name, "password": password, "client_id": "ragon"}
    return send(stack, "POST", "/oauth/token", form=form)


def token(stack, name="alice", password=ADMIN):
    status, answer = sign_in(stack, name, password)
    assert status == 200, answer
    return answer["access_token"]


def act(stack, action, name, bearer, password=ADMIN):
    body = {} if password is None else {"password": password}
    if action == "remove":
        return send(stack, "DELETE", f"/ragon/v1/users/{name}", bearer, body)
    return send(stack, "POST", f"/ragon/v1/users/{name}/{action}", bearer, body)


def role(stack, name):
    return stack["store"].user_by_name(name)["role"]


def test_promote_and_demote(stack):
    admin = token(stack)
    assert act(stack, "promote", "bob", admin)[0] == 200
    assert role(stack, "bob") == "admin"
    assert act(stack, "demote", "bob", admin)[0] == 200
    assert role(stack, "bob") == "user"


def test_the_last_admin_cannot_be_demoted_or_removed(stack):
    admin = token(stack)
    for action in ("demote", "remove"):
        status, answer = act(stack, action, "alice", admin)
        assert status == 409, answer
    assert role(stack, "alice") == "admin"


def test_reset_answers_a_one_time_password_that_must_be_changed(stack):
    admin = token(stack)
    theirs = sign_in(stack, "bob", OTHER)[1]
    status, answer = act(stack, "reset", "bob", admin)
    assert status == 200, answer
    once = answer["one_time_password"]
    assert sign_in(stack, "bob", OTHER)[0] != 200
    assert stack["store"].verify_password("bob", once) is not None
    assert stack["store"].user_by_name("bob")["must_change"]
    assert send(stack, "GET", "/ragon/v1/users/me", theirs["access_token"])[0] == 401


def test_reset_is_refused_for_a_person_with_a_bound_chat(stack):
    store = stack["store"]
    AccountsBindings(store).bind(store.user_by_name("bob"), "signal", "+10000000000")
    status, answer = act(stack, "reset", "bob", token(stack))
    assert status == 409, answer
    assert sign_in(stack, "bob", OTHER)[0] == 200


def test_remove_keeps_the_account_thirty_days_and_drops_it_from_groups(stack):
    groups = AccountsGroups(stack["path"] / GROUPS_FILE)
    groups.set_group("crew", ["bob"])
    status, answer = act(stack, "remove", "bob", token(stack))
    assert status == 200, answer
    assert sign_in(stack, "bob", OTHER)[0] != 200
    assert groups.group_of("bob") is None
    kept = stack["store"].db.execute("SELECT username FROM lifecycle_removed").fetchall()
    assert [row[0] for row in kept] == ["bob"]


@pytest.mark.parametrize("action", ["reset", "promote", "demote", "remove"])
def test_every_action_needs_an_admin_who_types_the_password_again(stack, action):
    admin = token(stack)
    user = token(stack, "bob", OTHER)
    assert act(stack, action, "bob", None)[0] == 401
    assert act(stack, action, "alice", user, OTHER)[0] == 403
    key = stack["store"].mint_key("alice", "script")
    assert act(stack, action, "bob", key)[0] == 403
    for typed in (None, "not-the-password"):
        status, answer = act(stack, action, "bob", admin, typed)
        assert status in (400, 403), answer
    assert role(stack, "bob") == "user"
    assert sign_in(stack, "bob", OTHER)[0] == 200


def test_five_wrong_passwords_lock_the_step_up(stack):
    admin = token(stack)
    for _ in range(5):
        act(stack, "promote", "bob", admin, "not-the-password")
    assert act(stack, "promote", "bob", admin)[0] == 429
    assert role(stack, "bob") == "user"


def test_an_unknown_name_and_a_service_account_are_refused(stack):
    stack["store"].create_user("node-box", "", service=True)
    admin = token(stack)
    for name in ("nobody", "node-box"):
        assert act(stack, "promote", name, admin)[0] == 404
