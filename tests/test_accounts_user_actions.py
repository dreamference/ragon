"""`/users reset|promote|demote|remove` against the real accounts service (tracker #3634).

The requests are the ones ``ragon-rs/src/auth/slash.rs`` forms (its own test pins them), sent over
HTTP to the service with its real store. Every outcome is read from the store or from a sign-in.
"""

import json
import threading
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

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
    body = {"username": name}
    if password is not None:
        body["password"] = password
    return send(stack, "POST", f"/ragon/v1/users/named/{action}", bearer, body)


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


# ----- names: a named action and the person's own removal never meet -----------------------------

ACTIONS = ("reset", "promote", "demote", "remove")
# Every one is a legal account name; as part of a URL each could be read as something else.
AWKWARD = ("me", "ME", "mel", "named", "remove", ".", "..", "...")


def alive(stack, name):
    return name in [user["username"] for user in stack["store"].list_users()]


@pytest.mark.parametrize("name", AWKWARD)
def test_removing_a_named_account_removes_that_one_and_never_the_admin(stack, name):
    stack["store"].create_user(name, OTHER)
    admin = token(stack)
    status, answer = act(stack, "remove", name, admin, "not-the-password")
    assert status == 403, answer
    assert alive(stack, name) and alive(stack, "alice")

    status, answer = act(stack, "remove", name, admin)

    assert status == 200, answer
    assert not alive(stack, name)
    assert alive(stack, "alice") and alive(stack, "bob")
    kept = stack["store"].db.execute("SELECT username FROM lifecycle_removed").fetchall()
    assert [row[0] for row in kept] == [name]


@pytest.mark.parametrize("name", AWKWARD)
def test_the_other_actions_reach_the_named_account_only(stack, name):
    stack["store"].create_user(name, OTHER)
    admin = token(stack)
    assert act(stack, "promote", name, admin)[0] == 200
    assert role(stack, name) == "admin"
    assert act(stack, "demote", name, admin)[0] == 200
    assert role(stack, name) == "user"
    assert act(stack, "reset", name, admin)[0] == 200
    assert stack["store"].user_by_name(name)["must_change"]
    assert not stack["store"].user_by_name("alice")["must_change"]
    assert role(stack, "alice") == "admin"


@pytest.mark.parametrize(
    "name", ["", " ", "bob ", " bob", "BOB", "a/b", "../bob", "bob/../me", "b b"]
)
@pytest.mark.parametrize("action", ACTIONS)
def test_a_name_that_is_nobodys_changes_nothing(stack, action, name):
    before = stack["store"].list_users()
    status, answer = act(stack, action, name, token(stack))
    assert status in (400, 404), answer
    assert stack["store"].list_users() == before


@pytest.mark.parametrize("body", [{}, {"username": None}, {"username": 7}, {"username": ["bob"]}])
def test_a_missing_name_is_refused(stack, body):
    status, answer = send(
        stack, "POST", "/ragon/v1/users/named/remove", token(stack), {**body, "password": ADMIN}
    )
    assert status == 400, answer
    assert alive(stack, "alice") and alive(stack, "bob")


@pytest.mark.parametrize("damage", ["{", "[" * 10_000 + "]" * 10_000], ids=["syntax", "nesting"])
def test_remove_succeeds_and_says_so_with_damaged_groups(stack, damage):
    groups = stack["path"] / GROUPS_FILE
    groups.write_text(damage, encoding="utf-8")
    status, answer = act(stack, "remove", "bob", token(stack))
    assert status == 200, answer
    assert "groups.json" in answer["message"]
    assert "later account called bob" in answer["message"]
    assert not alive(stack, "bob")
    assert groups.read_text(encoding="utf-8") == damage


@pytest.mark.parametrize("failure", ["lookup", "replacement"])
def test_remove_succeeds_and_says_so_when_groups_cleanup_fails(stack, monkeypatch, failure):
    groups = stack["path"] / GROUPS_FILE
    AccountsGroups(groups).set_group("research", ["bob"])
    before = groups.read_bytes()
    real_stat = Path.stat

    def refused(self, **options):
        if self == groups:
            raise PermissionError(13, "Permission denied", str(self))
        return real_stat(self, **options)

    real_replace = Path.replace

    def missing_temp(self, target):
        if target == groups:
            raise FileNotFoundError(2, "No such file or directory", str(self))
        return real_replace(self, target)

    if failure == "lookup":
        monkeypatch.setattr(Path, "stat", refused)
    else:
        monkeypatch.setattr(Path, "replace", missing_temp)
    status, answer = act(stack, "remove", "bob", token(stack))
    assert status == 200, answer
    assert "groups.json" in answer["message"]
    assert "later account called bob" in answer["message"]
    assert not alive(stack, "bob")
    assert groups.read_bytes() == before


def test_an_admin_called_me_is_an_account_like_any_other(stack):
    store = stack["store"]
    store.create_user("me", OTHER)
    store.set_role("me", "admin")
    mine = token(stack, "me", OTHER)
    # Not under one's own name either: that is /delete-account.
    assert act(stack, "remove", "me", mine, OTHER)[0] == 409
    assert alive(stack, "me")
    # Another person's removal leaves the caller, and the own removal takes the caller alone.
    assert act(stack, "remove", "bob", mine, OTHER)[0] == 200
    assert send(stack, "DELETE", "/ragon/v1/users/me", mine)[0] == 200
    assert not alive(stack, "me")
    assert alive(stack, "alice")


def test_the_last_admins_own_removal_is_refused_beside_an_account_called_me(stack):
    stack["store"].create_user("me", OTHER)
    status, answer = send(stack, "DELETE", "/ragon/v1/users/me", token(stack))
    assert status == 409, answer
    assert alive(stack, "alice") and alive(stack, "me")


@pytest.mark.parametrize("name", ["bob", "mel", "named"])
def test_no_url_holds_a_name(stack, name):
    if name != "bob":
        stack["store"].create_user(name, OTHER)
    admin = token(stack)
    body = {"password": ADMIN}
    before = stack["store"].list_users()
    assert send(stack, "DELETE", f"/ragon/v1/users/{name}", admin, body)[0] == 404
    for action in ACTIONS:
        assert send(stack, "POST", f"/ragon/v1/users/{name}/{action}", admin, body)[0] in (400, 404)
    assert stack["store"].list_users() == before


def test_a_named_action_takes_only_post(stack):
    body = {"username": "bob", "password": ADMIN}
    for method in ("DELETE", "PUT"):
        assert send(stack, method, "/ragon/v1/users/named/remove", token(stack), body)[0] in (
            405,
            501,
        )
    assert send(stack, "POST", "/ragon/v1/users/named", token(stack), body)[0] == 404
    assert alive(stack, "bob")


# ----- the password: byte for byte ----------------------------------------------------------------


@pytest.mark.parametrize(
    "password",
    [
        " leading-blank-password",
        "trailing-blank-password ",
        "  two  inner  and  outer  ",
        "\ttabs-at-both-ends\t",
        "pässwörd-with-ünicode \u00a0",
        '"quotes" stay in the password',
    ],
)
def test_the_password_is_compared_byte_for_byte(stack, password):
    stack["store"].set_password("alice", password)
    admin = token(stack, "alice", password)
    if password.strip() != password:
        assert act(stack, "promote", "bob", admin, password.strip())[0] == 403
        assert role(stack, "bob") == "user"
    status, answer = act(stack, "promote", "bob", admin, password)
    assert status == 200, answer
    assert role(stack, "bob") == "admin"


# ----- the caller's own keys ----------------------------------------------------------------------


@pytest.mark.parametrize(("name", "sent"), [(".", "~1"), ("..", "~2"), ("...", "...")])
def test_a_key_named_only_dots_is_revoked_by_a_name_no_url_folds(stack, name, sent):
    mine = token(stack, "bob", OTHER)
    stack["store"].mint_key("bob", name)
    status, answer = send(stack, "DELETE", f"/ragon/v1/users/me/keys/{sent}", mine)
    assert status == 200, answer
    assert send(stack, "GET", "/ragon/v1/users/me/keys", mine)[1]["keys"] == []
    assert alive(stack, "bob")
