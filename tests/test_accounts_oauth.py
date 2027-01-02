"""The primary's OAuth and account routes (AUTH §5.1-§5.4, §5.6, §9, §10), as Codex calls them."""

import base64
import hashlib
import http.client
import ipaddress
import json
import secrets
import threading
import urllib.parse

import pytest
from test_accounts_store import empty_password_account

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore
from dreamference.accounts.accounts_jwt import ACCESS_LIFETIME_S
from dreamference.accounts.groups import GROUPS_FILE, AccountsGroups

# Codex's own client id and the claim it reads its account from (login/src/token_data.rs).
CODEX_CLIENT: str = "app_EMoamEEZ73f0CkXaXp7hrann"
CODEX_AUTH_CLAIM: str = "https://api.openai.com/auth"
ALICE_PW: str = "alice-pass-1"
BOB_PW: str = "bob-pass-2"


@pytest.fixture
def lines():
    return []


@pytest.fixture
def store(tmp_path, lines):
    return AccountsStore(
        tmp_path / "state" / "accounts.db", primary_name="box", audit_sink=lines.append
    )


@pytest.fixture
def oauth(store, tmp_path, lines):
    key = tmp_path / "state" / "signing-key.pem"
    signer = AccountsJwt(key, AccountsService.issuer("box"), "node-1", "box")
    return AccountsOauth(store, signer, log=lines.append)


@pytest.fixture
def users(store):
    store.create_user("t-alice", ALICE_PW)
    store.create_user("t-bob", BOB_PW)
    empty_password_account(store, "t-empty")


def post_form(oauth, path, fields):
    body = urllib.parse.urlencode(fields).encode()
    return oauth.handle("POST", path, {"content-type": "application/x-www-form-urlencoded"}, body)


def post_json(oauth, path, fields, token=None):
    headers = {"content-type": "application/json"}
    if token:
        headers["authorization"] = f"Bearer {token}"
    return oauth.handle("POST", path, headers, json.dumps(fields).encode())


def call(oauth, method, path, token=None, fields=None):
    headers = {"authorization": f"Bearer {token}"} if token else {}
    body = b""
    if fields is not None:
        headers["content-type"] = "application/json"
        body = json.dumps(fields).encode()
    return oauth.handle(method, path, headers, body)


def sign_in(oauth, username, password, **extra):
    fields = {
        "grant_type": "password",
        "username": username,
        "password": password,
        "client_id": CODEX_CLIENT,
        **extra,
    }
    status, _, body = post_form(oauth, "/oauth/token", fields)
    assert status == 200, body
    return body


def codex_claims(token):
    """Decodes the payload as Codex's `parse_chatgpt_jwt_claims` does: base64url, no padding."""
    payload = token.split(".")[1]
    assert "=" not in payload
    return json.loads(base64.urlsafe_b64decode(payload + "=" * (-len(payload) % 4)))


def test_the_password_grant_answers_a_token_set_codex_can_read(oauth, users, store):
    tokens = sign_in(oauth, "t-alice", ALICE_PW, machine="laptop")
    assert set(tokens) == {"id_token", "access_token", "refresh_token", "expires_in", "token_type"}
    assert tokens["expires_in"] == ACCESS_LIFETIME_S == 3600 and tokens["token_type"] == "Bearer"
    assert tokens["id_token"] == tokens["access_token"] and "." not in tokens["refresh_token"]
    claims = codex_claims(tokens["id_token"])
    alice = store.verify_password("t-alice", ALICE_PW)
    # IdClaims: email, the auth claim (AuthClaims) and exp (StandardJwtClaims).
    assert claims["email"] == "t-alice"
    auth = claims[CODEX_AUTH_CLAIM]
    assert auth["chatgpt_plan_type"] == "admin"
    assert auth["chatgpt_user_id"] == auth["user_id"] == auth["chatgpt_account_id"]
    assert auth["user_id"] == alice["user_id"] == claims["sub"]
    assert isinstance(claims["exp"], int) and claims["exp"] - claims["iat"] == 3600
    assert claims["aud"] == CODEX_CLIENT and claims["iss"] == "https://box.local:8000"
    assert claims["https://ragon.dev/auth"]["machine"] == "laptop"
    assert claims["https://ragon.dev/auth"]["org"] == "node-1"
    assert (
        codex_claims(sign_in(oauth, "t-bob", BOB_PW)["id_token"])[CODEX_AUTH_CLAIM][
            "chatgpt_plan_type"
        ]
        == "user"
    )


def test_an_empty_password_account_must_set_a_new_one_at_its_next_password_grant(oauth, users):
    grant = {"grant_type": "password", "username": "t-empty", "password": "", "client_id": "c"}
    status, _, body = post_json(oauth, "/oauth/token", grant)
    assert (status, body["error"]) == (400, "password_change_required")
    assert "access_token" not in body
    chosen = secrets.token_urlsafe(18)
    status, _, body = post_json(oauth, "/oauth/token", {**grant, "new_password": ""})
    assert (status, body["error"]) == (400, "invalid_request")
    status, _, body = post_json(oauth, "/oauth/token", {**grant, "new_password": chosen})
    assert status == 200 and codex_claims(body["access_token"])["email"] == "t-empty"
    assert sign_in(oauth, "t-empty", chosen)["refresh_token"]
    status, _, body = post_json(oauth, "/oauth/token", grant)
    assert (status, body["error"]) == (400, "invalid_grant")


def test_refresh_with_codex_json_body_offers_a_successor_and_keeps_the_first_valid(oauth, users):
    first = sign_in(oauth, "t-alice", ALICE_PW)
    status, _, body = post_json(
        oauth,
        "/oauth/token",
        {
            "client_id": CODEX_CLIENT,
            "grant_type": "refresh_token",
            "refresh_token": first["refresh_token"],
        },
    )
    assert status == 200
    assert body["refresh_token"] and body["refresh_token"] != first["refresh_token"]
    assert codex_claims(body["id_token"])[CODEX_AUTH_CLAIM]["chatgpt_plan_type"] == "admin"
    assert codex_claims(body["access_token"])["aud"] == CODEX_CLIENT
    # Codex treats a 400 invalid_grant as permanent: a revoked token answers exactly that.
    assert call(oauth, "DELETE", "/ragon/v1/users/me/sessions", body["access_token"])[0] == 200
    status, _, body = post_json(
        oauth,
        "/oauth/token",
        {"grant_type": "refresh_token", "refresh_token": first["refresh_token"]},
    )
    assert (status, body["error"]) == (400, "invalid_grant")


@pytest.mark.parametrize(
    ("fields", "code"),
    [
        (
            {"grant_type": "password", "username": "t-alice", "password": "nope", "client_id": "c"},
            "invalid_grant",
        ),
        (
            {"grant_type": "password", "username": "nobody", "password": "", "client_id": "c"},
            "invalid_grant",
        ),
        ({"grant_type": "password", "username": "t-alice", "client_id": "c"}, "invalid_request"),
        (
            {"grant_type": "password", "username": "t-alice", "password": ALICE_PW},
            "invalid_request",
        ),
        ({"grant_type": "refresh_token"}, "invalid_request"),
        ({"grant_type": "refresh_token", "refresh_token": "made-up"}, "invalid_grant"),
        ({"grant_type": "client_credentials"}, "unsupported_grant_type"),
        ({"grant_type": "authorization_code", "code": "x"}, "invalid_request"),
        ({}, "invalid_request"),
    ],
)
def test_token_errors_use_rfc_6749_codes(oauth, users, fields, code):
    status, _, body = post_form(oauth, "/oauth/token", fields)
    assert status == 400 and body["error"] == code and set(body) == {"error", "error_description"}


def test_a_wrong_password_and_an_unknown_user_answer_the_same(oauth, users):
    wrong = post_form(
        oauth,
        "/oauth/token",
        {"grant_type": "password", "username": "t-alice", "password": "x", "client_id": "c"},
    )
    unknown = post_form(
        oauth,
        "/oauth/token",
        {"grant_type": "password", "username": "nobody", "password": "x", "client_id": "c"},
    )
    assert wrong == unknown


def test_an_unreadable_body_is_invalid_request(oauth):
    status, _, body = oauth.handle(
        "POST", "/oauth/token", {"content-type": "application/json"}, b"[1, 2"
    )
    assert (status, body["error"]) == (400, "invalid_request")
    status, _, body = oauth.handle("POST", "/oauth/token", {}, b"\xff\xfe")
    assert (status, body["error"]) == (400, "invalid_request")


def test_a_service_account_cannot_take_the_password_grant(oauth, store):
    store.create_user("t-alice", ALICE_PW)
    store.ensure_service_account("abcdef01-0000-0000-0000-000000000000")
    status, _, body = post_form(
        oauth,
        "/oauth/token",
        {
            "grant_type": "password",
            "username": "ragon-node-abcdef01",
            "password": "",
            "client_id": "c",
        },
    )
    assert (status, body["error"]) == (400, "invalid_grant")


def test_a_must_change_account_signs_in_only_with_a_new_password(oauth, users, store):
    one_time = store.reset_password("t-bob")
    fields = {"grant_type": "password", "username": "t-bob", "password": one_time, "client_id": "c"}
    status, _, body = post_form(oauth, "/oauth/token", fields)
    assert (status, body["error"]) == (400, "password_change_required")
    tokens = sign_in(oauth, "t-bob", one_time, new_password="bob-new-3")
    assert tokens["access_token"]
    assert store.verify_password("t-bob", "bob-new-3")["must_change"] is False


def test_the_create_flag_and_the_users_route_make_an_account(oauth, users, store):
    tokens = sign_in(oauth, "t-carol", "c-pw", create="true")
    assert codex_claims(tokens["id_token"])[CODEX_AUTH_CLAIM]["chatgpt_plan_type"] == "user"
    status, _, body = post_form(
        oauth,
        "/oauth/token",
        {
            "grant_type": "password",
            "username": "t-carol",
            "password": "c-pw",
            "client_id": "c",
            "create": "1",
        },
    )
    assert (status, body["error"]) == (400, "invalid_request")  # already exists
    status, _, body = post_json(
        oauth, "/ragon/v1/users", {"username": "t-dave", "password": "d", "machine": "desk"}
    )
    assert status == 200 and codex_claims(body["id_token"])["email"] == "t-dave"
    assert codex_claims(body["id_token"])["aud"] == "ragon"
    status, _, body = post_json(oauth, "/ragon/v1/users", {"username": "t-dave", "password": ""})
    assert (status, body["error"]["code"]) == (400, "invalid_request")
    status, _, body = post_json(oauth, "/ragon/v1/users", {"username": "x"})
    assert (status, body["error"]["type"]) == (400, "invalid_request_error")
    assert store.verify_password("t-dave", "d") is not None


def test_revoke_takes_codex_body_for_a_refresh_or_an_access_token(oauth, users):
    first = sign_in(oauth, "t-alice", ALICE_PW)
    second = sign_in(oauth, "t-alice", ALICE_PW)
    status, _, body = post_json(
        oauth,
        "/oauth/revoke",
        {
            "token": first["refresh_token"],
            "token_type_hint": "refresh_token",
            "client_id": CODEX_CLIENT,
        },
    )
    assert (status, body) == (200, {})
    assert call(oauth, "GET", "/ragon/v1/users/me", first["access_token"])[0] == 401
    assert call(oauth, "GET", "/ragon/v1/users/me", second["access_token"])[0] == 200
    # An access token ends its whole session, refresh token included.
    status, _, _ = post_json(
        oauth, "/oauth/revoke", {"token": second["access_token"], "token_type_hint": "access_token"}
    )
    assert status == 200
    refresh = post_json(
        oauth,
        "/oauth/token",
        {"grant_type": "refresh_token", "refresh_token": second["refresh_token"]},
    )
    assert refresh[2]["error"] == "invalid_grant"
    # RFC 7009: an unknown token is still a 200; a missing one is invalid_request.
    assert post_form(oauth, "/oauth/revoke", {"token": "unknown"})[:2] == (200, {})
    status, _, body = post_form(oauth, "/oauth/revoke", {})
    assert (status, body["error"]) == (400, "invalid_request")


def test_jwks_and_discovery(oauth):
    status, _, jwks = call(oauth, "GET", "/.well-known/jwks.json")
    assert status == 200 and jwks == oauth.signer.jwks()
    status, _, discovery = call(oauth, "GET", "/.well-known/openid-configuration")
    assert status == 200 and discovery["issuer"] == "https://box.local:8000"
    assert discovery["jwks_uri"] == "https://box.local:8000/.well-known/jwks.json"
    assert discovery["token_endpoint"].endswith("/oauth/token")
    assert discovery["revocation_endpoint"].endswith("/oauth/revoke")
    assert {"password", "refresh_token"} <= set(discovery["grant_types_supported"])
    status, headers, _ = call(oauth, "POST", "/.well-known/jwks.json")
    assert status == 405 and headers["Allow"] == "GET"
    assert call(oauth, "GET", "/oauth/token")[0] == 405
    assert call(oauth, "GET", "/ragon/v1/nothing")[2]["error"]["code"] == "unknown_url"


def test_me_profile_userinfo_and_an_api_key(oauth, users, store):
    tokens = sign_in(oauth, "t-alice", ALICE_PW)
    status, _, me = call(oauth, "GET", "/ragon/v1/users/me", tokens["access_token"])
    assert status == 200
    assert (me["username"], me["role"], me["email"]) == ("t-alice", "admin", "t-alice@box.local")
    assert me["must_change"] is False and me["primary_name"] == "box"
    status, _, info = call(oauth, "GET", "/oauth/userinfo", tokens["access_token"])
    assert status == 200 and info["sub"] == me["user_id"] and info["email"] == "t-alice"
    key = store.mint_key("t-bob")
    status, _, me = oauth.handle("GET", "/ragon/v1/users/me", {"api-key": key}, b"")
    assert status == 200 and me["username"] == "t-bob"


def test_userinfo_can_return_the_callers_current_placement_group(oauth, users, store):
    group_path = store.path.with_name(GROUPS_FILE)
    groups = AccountsGroups(group_path)
    alice, bob = (store.user_by_name(name)["user_id"] for name in ("t-alice", "t-bob"))
    groups.set_group("render", [alice])
    session = sign_in(oauth, "t-alice", ALICE_PW)["access_token"]
    key = store.mint_key("t-bob")
    path = "/oauth/userinfo?include=placement_group"

    assert "placement_group" not in call(oauth, "GET", "/oauth/userinfo", session)[2]
    assert call(oauth, "GET", path, session)[2]["placement_group"] == "render"
    assert call(oauth, "GET", path, key)[2]["placement_group"] is None

    groups.set_group("render", [bob])
    assert call(oauth, "GET", path, session)[2]["placement_group"] is None
    assert call(oauth, "GET", path, key)[2]["placement_group"] == "render"

    group_path.write_text("{", encoding="utf-8")
    status, _, info = call(oauth, "GET", path, key)
    assert status == 200 and "placement_group" not in info


@pytest.mark.parametrize(
    "headers",
    [
        {},
        {"authorization": "Bearer nope"},
        {"authorization": "Basic abc"},
        {"api-key": "sk-ragon-x"},
    ],
)
def test_a_missing_or_bad_credential_is_the_section_10_401(oauth, users, headers):
    status, out_headers, body = oauth.handle("GET", "/ragon/v1/users/me", headers, b"")
    assert status == 401 and out_headers["WWW-Authenticate"] == 'Bearer realm="ragon"'
    assert body == {
        "error": {
            "message": "Incorrect API key provided.",
            "type": "invalid_request_error",
            "param": None,
            "code": "invalid_api_key",
        }
    }


@pytest.mark.parametrize(
    "path",
    [
        "/oauth/token?password=x",
        "/oauth/token?refresh_token=x",
        "/ragon/v1/users/me?access_token=x",
        "/oauth/revoke?token=x",
        "/ragon/v1/users/me?api-key=sk-ragon-x",
    ],
)
def test_a_credential_in_the_url_is_refused(oauth, users, path):
    status, headers, body = oauth.handle("POST", path, {}, b"")
    assert status == 401 and "WWW-Authenticate" in headers
    assert body["error"]["code"] == "invalid_api_key"


def test_password_change(oauth, users, store):
    token = sign_in(oauth, "t-alice", ALICE_PW)["access_token"]
    path = "/ragon/v1/users/me/password"
    status, _, body = call(oauth, "POST", path, token, {"current": "wrong", "new": "n"})
    assert (status, body["error"]["code"]) == (403, "invalid_password")
    assert call(oauth, "POST", path, token, {"current": ALICE_PW})[0] == 400
    assert call(oauth, "GET", path, token)[0] == 405
    status, _, body = call(oauth, "POST", path, token, {"current": ALICE_PW, "new": ""})
    assert (status, body["error"]["code"]) == (400, "invalid_request")
    status, _, body = call(oauth, "POST", path, token, {"current": ALICE_PW, "new": "n"})
    assert (status, body) == (200, {"changed": True})
    assert store.verify_password("t-alice", "n") is not None
    assert store.verify_password("t-alice", ALICE_PW) is None


def test_sessions_list_and_delete_one_or_all(oauth, users):
    first = sign_in(oauth, "t-alice", ALICE_PW, machine="laptop")
    second = sign_in(oauth, "t-alice", ALICE_PW, machine="desk")
    bob = sign_in(oauth, "t-bob", BOB_PW)
    status, _, body = call(oauth, "GET", "/ragon/v1/users/me/sessions", second["access_token"])
    assert status == 200
    sessions = {s["machine"]: s for s in body["sessions"]}
    assert set(sessions) == {"laptop", "desk"}
    assert sessions["desk"]["current"] and not sessions["laptop"]["current"]
    assert sessions["desk"]["client_id"] == CODEX_CLIENT
    assert all("refresh" not in json.dumps(s) for s in body["sessions"])
    laptop = sessions["laptop"]["id"]
    path = f"/ragon/v1/users/me/sessions/{laptop}"
    assert call(oauth, "DELETE", path, second["access_token"]) == (200, {}, {"revoked": 1})
    assert call(oauth, "DELETE", path, second["access_token"])[2]["error"]["code"] == (
        "session_not_found"
    )
    assert call(oauth, "GET", path, second["access_token"])[0] == 405
    assert call(oauth, "GET", "/ragon/v1/users/me", first["access_token"])[0] == 401
    # Bob cannot end Alice's session, and `--all` ends only the caller's own.
    bob_path = f"/ragon/v1/users/me/sessions/{sessions['desk']['id']}"
    assert call(oauth, "DELETE", bob_path, bob["access_token"])[0] == 404
    status, _, body = call(oauth, "DELETE", "/ragon/v1/users/me/sessions", second["access_token"])
    assert (status, body) == (200, {"revoked": 1})
    assert call(oauth, "GET", "/ragon/v1/users/me", second["access_token"])[0] == 401
    assert call(oauth, "GET", "/ragon/v1/users/me", bob["access_token"])[0] == 200


KEYS: str = "/ragon/v1/users/me/keys"


def test_own_api_keys_list_mint_and_revoke_with_a_token_or_a_key(oauth, users, lines):
    """`/apikey` and the Account page: GET lists, POST mints once, DELETE revokes at once."""
    token = sign_in(oauth, "t-alice", ALICE_PW)["access_token"]
    assert call(oauth, "GET", KEYS, token) == (200, {}, {"keys": []})
    status, _, minted = call(oauth, "POST", KEYS, token, {})
    assert status == 200 and minted["name"] == "default"
    assert minted["key"].startswith("sk-ragon-")
    # The page sends an empty name for the default; a key may mint and list too.
    as_key = {"api-key": minted["key"], "content-type": "application/json"}
    status, _, ci = oauth.handle("POST", KEYS, as_key, json.dumps({"name": "ci"}).encode())
    assert status == 200 and ci["name"] == "ci"
    assert call(oauth, "POST", KEYS, token, {"name": ""})[2]["error"]["code"] == "key_exists"
    status, _, listed = call(oauth, "GET", KEYS, token)
    assert status == 200 and [k["name"] for k in listed["keys"]] == ["default", "ci"]
    assert all(set(k) == {"name", "created", "last_use"} for k in listed["keys"])
    assert minted["key"] not in json.dumps(listed) and ci["key"] not in json.dumps(listed)
    for bad in ("a b", "../x", "x" * 65, 7):
        assert call(oauth, "POST", KEYS, token, {"name": bad})[0] == 400
    assert call(oauth, "PUT", KEYS, token)[0] == 405
    assert call(oauth, "GET", KEYS + "/ci", token)[0] == 405
    assert call(oauth, "DELETE", KEYS + "/ci", token) == (200, {}, {"revoked": 1})
    ci_bearer = {"authorization": f"Bearer {ci['key']}"}
    assert oauth.handle("GET", "/ragon/v1/users/me", ci_bearer, b"")[0] == 401
    assert oauth.handle("GET", "/oauth/userinfo", ci_bearer, b"")[0] == 401
    assert call(oauth, "DELETE", KEYS + "/ci", token)[2]["error"]["code"] == "key_not_found"
    assert [k["name"] for k in call(oauth, "GET", KEYS, token)[2]["keys"]] == ["default"]
    assert call(oauth, "GET", KEYS)[0] == 401
    # Rotation, as the page does it: revoke "default", mint a new one under the same name.
    assert call(oauth, "DELETE", KEYS + "/default", token)[0] == 200
    status, _, rotated = call(oauth, "POST", KEYS, token, {})
    assert status == 200 and rotated["name"] == "default" and rotated["key"] != minted["key"]
    assert oauth.handle("GET", "/ragon/v1/users/me", {"api-key": minted["key"]}, b"")[0] == 401
    assert oauth.handle("GET", "/ragon/v1/users/me", {"api-key": rotated["key"]}, b"")[0] == 200
    assert "user=t-alice event=key client=ragon result=ok" in lines
    assert "user=t-alice event=revoke client=ragon result=ok" in lines


def test_a_user_sees_and_revokes_only_their_own_keys(oauth, users, store):
    alice = sign_in(oauth, "t-alice", ALICE_PW)["access_token"]
    bob = sign_in(oauth, "t-bob", BOB_PW)["access_token"]
    alice_key = call(oauth, "POST", KEYS, alice, {"name": "shared"})[2]["key"]
    assert call(oauth, "GET", KEYS, bob) == (200, {}, {"keys": []})
    assert call(oauth, "DELETE", KEYS + "/shared", bob)[0] == 404
    assert oauth.handle("GET", "/ragon/v1/users/me", {"api-key": alice_key}, b"")[0] == 200
    # Bob's own key of the same name is his: revoking it leaves Alice's alone.
    assert call(oauth, "POST", KEYS, bob, {"name": "shared"})[0] == 200
    assert call(oauth, "DELETE", KEYS + "/shared", bob)[0] == 200
    assert oauth.handle("GET", "/ragon/v1/users/me", {"api-key": alice_key}, b"")[0] == 200
    # A name the admin command minted with other characters is revoked through its escape.
    store.mint_key("t-alice", "old key")
    assert call(oauth, "DELETE", KEYS + "/old%20key", alice) == (200, {}, {"revoked": 1})


def test_a_service_account_cannot_mint_itself_a_key(oauth, store):
    service = store.ensure_service_account("0123abcd")
    key = store.mint_key(service["username"], "node")
    headers = {"api-key": key, "content-type": "application/json"}
    status, _, body = oauth.handle("POST", KEYS, headers, b"{}")
    assert status == 403 and body["error"]["code"] == "forbidden"
    assert [k["name"] for k in store.keys(service["user_id"])] == ["node"]


def test_delete_account_and_the_last_admin(oauth, users, store):
    alice = sign_in(oauth, "t-alice", ALICE_PW)["access_token"]
    bob = sign_in(oauth, "t-bob", BOB_PW)
    status, _, body = call(oauth, "DELETE", "/ragon/v1/users/me", alice)
    assert (status, body["error"]["code"]) == (409, "last_admin")
    assert call(oauth, "PUT", "/ragon/v1/users/me", alice)[0] == 405
    status, _, answer = call(oauth, "DELETE", "/ragon/v1/users/me", bob["access_token"])
    assert status == 200 and answer["deleted"] and not answer["erasurePending"]
    assert "database only" in answer["message"]
    assert store.db.execute("SELECT 1 FROM users WHERE username = ?", ("t-bob",)).fetchone() is None
    assert call(oauth, "GET", "/ragon/v1/users/me", bob["access_token"])[0] == 401
    refresh = post_json(
        oauth,
        "/oauth/token",
        {"grant_type": "refresh_token", "refresh_token": bob["refresh_token"]},
    )
    assert refresh[2]["error"] == "invalid_grant"
    assert store.verify_password("t-bob", BOB_PW) is None


def test_no_secret_reaches_an_answer_or_a_log_line(tmp_path, capsys):
    """The log scan: every answer, audit line and service log line of a session's life."""
    audit: list[str] = []
    store = AccountsStore(
        tmp_path / "s" / "accounts.db", primary_name="box", audit_sink=audit.append
    )
    oauth = AccountsService.build(store)
    oauth.log = AccountsService.log
    httpd = AccountsService.server(oauth, port=0)
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()
    port = httpd.server_address[1]

    def request(method, path, fields=None, token=None, form=False):
        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
        headers = {"X-Ragon-Local": "1"}  # as the gate marks a caller on the node (§8.6)
        body = None
        if fields is not None:
            body = urllib.parse.urlencode(fields) if form else json.dumps(fields)
            headers["Content-Type"] = (
                "application/x-www-form-urlencoded" if form else "application/json"
            )
        if token:
            headers["Authorization"] = f"Bearer {token}"
        connection.request(method, path, body=body, headers=headers)
        response = connection.getresponse()
        text = response.read().decode()
        connection.close()
        return response.status, text

    answers: list[str] = []
    secrets = ["alice-secret-pw", "wrong-secret-pw", "new-secret-pw", "bob-secret-pw"]
    try:
        grant = {"grant_type": "password", "client_id": CODEX_CLIENT}
        status, text = request(
            "POST",
            "/oauth/token",
            {**grant, "username": "t-alice", "password": secrets[0], "create": "1"},
            form=True,
        )
        assert status == 200
        tokens = json.loads(text)
        secrets += [tokens["refresh_token"], tokens["access_token"]]
        for attempt in (
            ("POST", "/oauth/token", {**grant, "username": "t-alice", "password": secrets[1]}),
            ("POST", "/oauth/token", {**grant, "username": "nobody", "password": secrets[1]}),
            ("POST", "/oauth/token", {"grant_type": "refresh_token", "refresh_token": secrets[1]}),
            ("POST", f"/oauth/token?password={secrets[1]}", None),
            ("POST", f"/ragon/v1/users/me?access_token={tokens['access_token']}", None),
            ("POST", "/ragon/v1/users", {"username": "t-alice", "password": secrets[3]}),
            ("POST", "/oauth/revoke", {"token": secrets[1]}),
        ):
            answers.append(request(*attempt)[1])
        token = tokens["access_token"]
        answers.append(request("GET", "/ragon/v1/users/me", token=token)[1])
        answers.append(request("GET", "/ragon/v1/users/me/sessions", token=token)[1])
        answers.append(
            request(
                "POST",
                "/ragon/v1/users/me/password",
                {"current": secrets[1], "new": secrets[2]},
                token,
            )[1]
        )
        answers.append(
            request(
                "POST",
                "/ragon/v1/users/me/password",
                {"current": secrets[0], "new": secrets[2]},
                token,
            )[1]
        )
        answers.append(request("POST", "/oauth/revoke", {"token": tokens["refresh_token"]})[1])
        answers.append(request("GET", "/ragon/v1/users/me", token=token)[1])
        answers.append(
            request(
                "POST",
                "/oauth/token",
                {"grant_type": "refresh_token", "refresh_token": tokens["refresh_token"]},
            )[1]
        )
    finally:
        httpd.shutdown()
        httpd.server_close()
    log = capsys.readouterr().err
    assert "POST /oauth/token 400" in log and "GET /ragon/v1/users/me 401" in log
    assert "POST /oauth/token 401" in log  # the query was dropped from the log line
    journal = "\n".join(audit)
    assert "event=signin" in journal and "event=revoke" in journal
    for secret in secrets:
        for name, text in (("answer", "\n".join(answers)), ("log", log), ("audit", journal)):
            assert secret not in text, f"a secret reached the {name}"
    assert "$argon2" not in "\n".join(answers) + log + journal


def test_the_service_answers_a_fixed_500_and_bounds_the_body(tmp_path, capsys):
    store = AccountsStore(tmp_path / "s" / "accounts.db", primary_name="box", audit_sink=[].append)
    oauth = AccountsService.build(store)

    def boom(*_args):
        raise RuntimeError("secret detail sk-ragon-abc")

    oauth.handle = boom
    httpd = AccountsService.server(oauth, port=0)
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()
    port = httpd.server_address[1]
    try:
        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
        connection.request("GET", "/.well-known/jwks.json")
        response = connection.getresponse()
        text = response.read().decode()
        assert response.status == 500 and response.getheader("Cache-Control") == "no-store"
        assert json.loads(text)["error"]["code"] == "server_error"
        assert "secret detail" not in text
        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
        connection.putrequest("POST", "/oauth/token")
        connection.putheader("Content-Length", str(10**7))
        connection.endheaders()
        response = connection.getresponse()
        assert response.status == 413
        response.read()
    finally:
        httpd.shutdown()
        httpd.server_close()
    err = capsys.readouterr().err
    assert "internal error: RuntimeError" in err and "secret detail" not in err


def test_the_service_listens_on_loopback_with_its_key_beside_the_store(tmp_path):
    assert AccountsService.issuer("box") == "https://box.local:8000"
    oauth = AccountsService.build(
        AccountsStore(tmp_path / "s" / "accounts.db", primary_name="box", audit_sink=[].append)
    )
    assert oauth.signer.key_path == tmp_path / "s" / "signing-key.pem"
    httpd = AccountsService.server(oauth, port=0)
    try:
        assert httpd.server_address[0] == "127.0.0.1"
    finally:
        httpd.server_close()


# ----- the first account (AUTH §8.6) --------------------------------------------------------

LOCAL = {"x-ragon-local": "1"}


def post_json_from(oauth, path, fields, extra):
    headers = {"content-type": "application/json", **extra}
    return oauth.handle("POST", path, headers, json.dumps(fields).encode())


def test_the_setup_route_says_whether_the_first_account_is_still_to_make(oauth, store):
    status, _, body = oauth.handle("GET", "/ragon/v1/setup", {}, b"")
    assert (status, body) == (
        200,
        {
            "setup": True,
            "local": False,
            "node": "box",
            "company": False,
            "accounts": True,
            "password_login": True,
            "create_account": False,
        },
    )
    local_setup = oauth.handle("GET", "/ragon/v1/setup", LOCAL, b"")[2]
    assert local_setup["local"] is True
    assert local_setup["create_account"] is True
    store.ensure_service_account("node-1")  # `node migrate` alone leaves the first account to make
    assert oauth.handle("GET", "/ragon/v1/setup", {}, b"")[2]["setup"] is True
    store.create_user("t-alice", ALICE_PW)
    ready = oauth.handle("GET", "/ragon/v1/setup", {}, b"")[2]
    assert ready["setup"] is False
    assert ready["create_account"] is True


def test_the_first_account_is_refused_from_another_machine_with_a_plain_message(oauth, store):
    status, _, body = post_json(
        oauth, "/ragon/v1/users", {"username": "t-jane", "password": "m-pw"}
    )
    assert status == 403
    message = body["error"]["message"]
    assert body["error"]["code"] == "first_account_on_node"
    assert "box has no accounts yet" in message and "run ragon in a terminal there" in message
    status, _, body = post_form(
        oauth,
        "/oauth/token",
        {
            "grant_type": "password",
            "username": "t-jane",
            "password": "m-pw",
            "client_id": CODEX_CLIENT,
            "create": "1",
        },
    )
    assert (status, body["error"]) == (403, "first_account_on_node")
    assert "m-pw" not in json.dumps(body)
    assert store.list_users() == []
    # a forged marker in the query or the body does nothing: only the gate's header counts
    assert (
        post_json(
            oauth, "/ragon/v1/users", {"username": "t-m", "password": "", "x-ragon-local": "1"}
        )[0]
        == 403
    )


def test_the_first_account_made_on_the_node_makes_it_the_primary_once(store, tmp_path, lines):
    firsts = []
    signer = AccountsJwt(
        tmp_path / "state" / "signing-key.pem", AccountsService.issuer("box"), "node-1", "box"
    )
    oauth = AccountsOauth(store, signer, log=lines.append, on_first=lambda: firsts.append(1))
    status, _, body = post_json_from(
        oauth, "/ragon/v1/users", {"username": "t-alice", "password": ALICE_PW}, LOCAL
    )
    assert status == 200 and body["access_token"]
    assert store.list_users()[0]["role"] == "admin"
    assert firsts == [1]
    # later accounts come from anywhere (the login screen of any machine) and run nothing more
    status, _, _ = post_form(
        oauth,
        "/oauth/token",
        {
            "grant_type": "password",
            "username": "t-bob",
            "password": BOB_PW,
            "client_id": CODEX_CLIENT,
            "create": "1",
        },
    )
    assert status == 200
    assert firsts == [1]
    assert oauth.handle("GET", "/ragon/v1/setup", {}, b"")[2]["setup"] is False


def test_the_create_grant_from_the_node_makes_the_first_account(store, tmp_path, lines):
    firsts = []
    signer = AccountsJwt(
        tmp_path / "state" / "signing-key.pem", AccountsService.issuer("box"), "node-1", "box"
    )
    oauth = AccountsOauth(store, signer, log=lines.append, on_first=lambda: firsts.append(1))
    fields = {
        "grant_type": "password",
        "username": "t-alice",
        "password": "a",
        "client_id": CODEX_CLIENT,
        "create": "true",
    }
    status, _, body = oauth.handle(
        "POST",
        "/oauth/token",
        {"content-type": "application/json", **LOCAL},
        json.dumps(fields).encode(),
    )
    assert status == 200 and body["refresh_token"]
    assert firsts == [1]


def test_a_failing_primary_step_keeps_the_account_and_logs_no_secret(store, tmp_path, lines):
    def broken():
        raise RuntimeError("no advertisement")

    signer = AccountsJwt(
        tmp_path / "state" / "signing-key.pem", AccountsService.issuer("box"), "node-1", "box"
    )
    oauth = AccountsOauth(store, signer, log=lines.append, on_first=broken)
    status, _, _ = post_json_from(
        oauth, "/ragon/v1/users", {"username": "t-alice", "password": ALICE_PW}, LOCAL
    )
    assert status == 200
    assert [user["username"] for user in store.list_users()] == ["t-alice"]
    assert any("could not make this node the primary" in line for line in lines)
    assert not any(ALICE_PW in line for line in lines)


def test_the_service_makes_the_node_the_primary_at_its_first_account(
    store, tmp_path, monkeypatch, lines
):
    from dreamference.accounts import accounts_service
    from dreamference.accounts.accounts_migrate import AccountsMigrate

    calls = []
    monkeypatch.setattr(accounts_service.NodeIdentity, "read", classmethod(lambda cls: "node-1"))
    monkeypatch.setattr(
        AccountsMigrate,
        "migrate",
        classmethod(lambda cls, s, own, others: calls.append((s, own, others))),
    )
    oauth = AccountsService.build(store, tmp_path / "state" / "signing-key.pem")
    assert (
        post_json_from(
            oauth, "/ragon/v1/users", {"username": "t-alice", "password": ALICE_PW}, LOCAL
        )[0]
        == 200
    )
    assert calls == [(store, "node-1", [])]


def test_the_first_account_through_the_service_registers_the_node_as_primary(
    store, tmp_path, monkeypatch
):
    from dreamference.accounts import accounts_service
    from dreamference.node.node_settings import NodeSettings

    monkeypatch.setattr(
        accounts_service.NodeIdentity, "read", classmethod(lambda cls: "0123abcd-node")
    )
    assert not NodeSettings.auth_primary()
    oauth = AccountsService.build(store, tmp_path / "state" / "signing-key.pem")
    assert (
        post_json_from(oauth, "/ragon/v1/users", {"username": "t-alice", "password": "a"}, LOCAL)[0]
        == 200
    )
    assert NodeSettings.auth_primary()
    services = [user["username"] for user in store.list_users() if user["service"]]
    assert services == ["ragon-node-0123abcd"]


def test_right_after_the_first_account_its_user_can_pair_a_phone(store, tmp_path, monkeypatch):
    """AUTH §14.1: old pairings are dropped at the upgrade, so pairing again works at once."""
    from dreamference.accounts import accounts_service

    monkeypatch.setattr(
        accounts_service.NodeIdentity, "read", classmethod(lambda cls: "0123abcd-node")
    )
    oauth = AccountsService.build(store, tmp_path / "state" / "signing-key.pem")
    made = post_json_from(oauth, "/ragon/v1/users", {"username": "t-alice", "password": "a"}, LOCAL)
    assert made[0] == 200
    signed_in = made[2]["access_token"]
    assert call(oauth, "GET", "/ragon/v1/bindings", signed_in)[2] == {"bindings": []}
    status, _, code = post_json(oauth, "/ragon/v1/bindings", {"chat_kind": "telegram"}, signed_in)
    assert status == 200 and len(code["code"]) == 6
    bridge = store.mint_key("ragon-node-0123abcd", "bridge")
    fields = {"code": code["code"], "chat_kind": "telegram", "chat_identity": "42"}
    assert post_json(oauth, "/ragon/v1/bindings/redeem", fields, bridge)[0] == 200
    bound = call(oauth, "GET", "/ragon/v1/bindings", signed_in)[2]["bindings"]
    assert [binding["chat_kind"] for binding in bound] == ["telegram"]


# -- the Forgejo client of a node (§14): registration, sign-in and the code grant

NODE: str = "abcdef01-2345-4678-9abc-def012345678"
CALLBACK: str = "http://box.local:3100/forge/user/oauth2/ragon/callback"
FORGE_SECRET: str = "forge-secret-1"


def forge_record(uris=(CALLBACK,), secret=FORGE_SECRET):
    return {
        "node_id": NODE,
        "secret_hash": hashlib.sha256(secret.encode()).hexdigest(),
        "redirect_uris": list(uris),
    }


@pytest.fixture
def node_key(store):
    store.ensure_service_account(NODE)
    return store.mint_key(store.service_name(NODE))


@pytest.fixture
def admin_token(oauth, users):
    return sign_in(oauth, "t-alice", ALICE_PW)["access_token"]


def test_an_admin_registers_a_nodes_forgejo_client_once(oauth, store, admin_token, lines):
    status, _, body = post_json(oauth, "/ragon/v1/nodes/forgejo", forge_record(), admin_token)
    assert (status, body) == (200, {"client_id": f"forgejo-{NODE}", "changed": True})
    assert store.forgejo_client(f"forgejo-{NODE}").allows(CALLBACK)
    assert any("forgejo_client" in line for line in lines)
    again = post_json(oauth, "/ragon/v1/nodes/forgejo", forge_record(), admin_token)
    assert again[2]["changed"] is False
    assert FORGE_SECRET not in json.dumps(lines)


def test_only_an_admin_registers_a_forgejo_client(oauth, store, node_key, admin_token):
    # A service key is not enough: anyone on the LAN can get one for a fresh node id (§14.2).
    assert post_json(oauth, "/ragon/v1/nodes/forgejo", forge_record(), node_key)[0] == 403
    stranger = "12345678-0000-4000-8000-000000000000"
    store.ensure_service_account(stranger)
    stranger_key = store.mint_key(store.service_name(stranger))
    record = forge_record() | {"node_id": stranger}
    assert post_json(oauth, "/ragon/v1/nodes/forgejo", record, stranger_key)[0] == 403
    assert store.forgejo_client(f"forgejo-{stranger}") is None
    bob = sign_in(oauth, "t-bob", BOB_PW)["access_token"]
    assert post_json(oauth, "/ragon/v1/nodes/forgejo", forge_record(), bob)[0] == 403
    assert post_json(oauth, "/ragon/v1/nodes/forgejo", forge_record())[0] == 401
    assert post_json(oauth, "/ragon/v1/nodes/forgejo", forge_record(), admin_token)[0] == 200


@pytest.mark.parametrize(
    "change",
    [
        {"secret_hash": "not-a-hash"},
        {"redirect_uris": []},
        {"redirect_uris": ["javascript:alert(1)"]},
        {"redirect_uris": [CALLBACK, CALLBACK]},
        {"redirect_uris": ["https://attacker.example/cb"]},
        {"redirect_uris": ["https://attacker.example/forge/user/oauth2/ragon/callback"]},
        {"redirect_uris": ["http://box.local:3100/forge/user/oauth2/other/callback"]},
        {"redirect_uris": ["http://box.local:3100/user/oauth2/ragon/callback"]},
        {"redirect_uris": ["http://box.local:8000/forge/user/oauth2/ragon/callback"]},
        {"redirect_uris": ["http://box.local/forge/user/oauth2/ragon/callback"]},
        {"redirect_uris": ["http://evil@box.local:3100/forge/user/oauth2/ragon/callback"]},
        {"redirect_uris": ["http://box.evil.local:3100/forge/user/oauth2/ragon/callback"]},
        {"redirect_uris": ["http://box.local:3100/forge/user/oauth2/ragon/callback?x=1"]},
        {"redirect_uris": ["http://box.local:3100/forge/user/oauth2/ragon/callback#x"]},
        {"redirect_uris": [CALLBACK + "\n"]},
        {"redirect_uris": ["ftp://box.local:3100/forge/user/oauth2/ragon/callback"]},
        {"redirect_uris": [CALLBACK.replace("http:", "https:", 1)[:-1]]},
        {"node_id": "../etc"},
    ],
)
def test_a_bad_forgejo_record_is_refused(oauth, store, admin_token, change):
    status, _, _ = post_json(oauth, "/ragon/v1/nodes/forgejo", forge_record() | change, admin_token)
    assert status == 400
    assert store.forgejo_client(f"forgejo-{NODE}") is None


def test_the_callback_over_https_is_accepted(oauth, store, admin_token):
    https = CALLBACK.replace("http:", "https:", 1)
    record = forge_record(uris=(https,))
    assert post_json(oauth, "/ragon/v1/nodes/forgejo", record, admin_token)[0] == 200
    assert store.forgejo_client(f"forgejo-{NODE}").allows(https)


def test_discovery_names_what_forgejo_needs(oauth):
    discovery = call(oauth, "GET", "/.well-known/openid-configuration")[2]
    assert discovery["authorization_endpoint"] == "https://box.local:3100/oauth/authorize"
    assert "client_secret_basic" in discovery["token_endpoint_auth_methods_supported"]
    assert "authorization_code" in discovery["grant_types_supported"]


def test_the_authorize_url_sends_the_browser_to_the_sign_in_page(oauth):
    query = "client_id=forgejo-x&state=s1"
    status, headers, _ = oauth.handle("GET", f"/oauth/authorize?{query}", {}, b"")
    assert status == 302
    assert headers["Location"] == f"https://box.local:3100/oauth/authorize?{query}"


def test_authorize_info_identifies_only_verified_registered_clients(oauth, admin_token):
    callback = "https://node-alpha.local:3100/forge/user/oauth2/ragon/callback"
    status, _, reg = post_json(
        oauth,
        "/ragon/v1/nodes/forgejo",
        {
            "node_id": NODE,
            "secret_hash": "a" * 64,
            "redirect_uris": [callback],
        },
        admin_token,
    )
    assert status == 200
    client_id = reg["client_id"]

    query = urllib.parse.urlencode({"client_id": client_id, "redirect_uri": callback})
    status, _, info = oauth.handle("GET", f"/oauth/authorize/info?{query}", {}, b"")
    assert status == 200
    assert info == {
        "verified": True,
        "application": "Forgejo",
        "host": "node-alpha.local",
    }

    bad_uri = urllib.parse.urlencode(
        {"client_id": client_id, "redirect_uri": "https://evil.invalid/cb"}
    )
    assert oauth.handle("GET", f"/oauth/authorize/info?{bad_uri}", {}, b"")[2] == {
        "verified": False
    }

    bad_client = urllib.parse.urlencode({"client_id": "Spoofed App", "redirect_uri": callback})
    assert oauth.handle("GET", f"/oauth/authorize/info?{bad_client}", {}, b"")[2] == {
        "verified": False
    }


@pytest.fixture
def forge_client(oauth, admin_token):
    assert post_json(oauth, "/ragon/v1/nodes/forgejo", forge_record(), admin_token)[0] == 200
    return f"forgejo-{NODE}"


def approve(oauth, token, **fields):
    base = {"client_id": f"forgejo-{NODE}", "redirect_uri": CALLBACK, "response_type": "code"}
    return post_json(oauth, "/oauth/authorize/approve", base | fields, token)


def code_of(redirect_to):
    query = urllib.parse.parse_qs(urllib.parse.urlsplit(redirect_to).query)
    return query["code"][0], query.get("state", [None])[0]


def basic(client_id, secret):
    pair = f"{urllib.parse.quote_plus(client_id)}:{urllib.parse.quote_plus(secret)}"
    return "Basic " + base64.b64encode(pair.encode()).decode()


def test_forgejo_signs_a_person_in_with_basic_client_auth(oauth, users, forge_client):
    alice = sign_in(oauth, "t-alice", ALICE_PW)["access_token"]
    status, _, body = approve(oauth, alice, state="st-1")
    assert status == 200 and body["redirect_to"].startswith(CALLBACK + "?")
    code, state = code_of(body["redirect_to"])
    assert state == "st-1"
    form = urllib.parse.urlencode(
        {"grant_type": "authorization_code", "code": code, "redirect_uri": CALLBACK}
    ).encode()
    headers = {
        "content-type": "application/x-www-form-urlencoded",
        "authorization": basic(forge_client, FORGE_SECRET),
    }
    status, _, tokens = oauth.handle("POST", "/oauth/token", headers, form)
    assert status == 200, tokens
    claims = codex_claims(tokens["id_token"])
    assert (claims["email"], claims["nickname"]) == ("t-alice@box.local", "t-alice")
    info = call(oauth, "GET", "/oauth/userinfo", tokens["access_token"])[2]
    assert (info["email"], info["nickname"]) == ("t-alice@box.local", "t-alice")
    status, _, again = oauth.handle("POST", "/oauth/token", headers, form)
    assert (status, again["error"]) == (400, "invalid_grant")


def test_the_forgejo_secret_is_needed_even_with_pkce(oauth, users, forge_client):
    alice = sign_in(oauth, "t-alice", ALICE_PW)["access_token"]
    verifier = "v" * 50
    challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest())
    challenge = challenge.decode().rstrip("=")
    body = approve(oauth, alice, code_challenge=challenge, code_challenge_method="S256")[2]
    code, _ = code_of(body["redirect_to"])
    fields = {
        "grant_type": "authorization_code",
        "code": code,
        "redirect_uri": CALLBACK,
        "client_id": forge_client,
        "code_verifier": verifier,
        "client_secret": "wrong",
    }
    status, _, answer = post_form(oauth, "/oauth/token", fields)
    assert (status, answer["error"]) == (400, "invalid_grant")


def test_approval_needs_a_person_a_known_client_and_its_callback(oauth, users, store, forge_client):
    alice = sign_in(oauth, "t-alice", ALICE_PW)["access_token"]
    assert approve(oauth, None)[0] == 401
    assert approve(oauth, store.mint_key("t-alice"))[0] == 401
    assert approve(oauth, alice, client_id="forgejo-other")[2]["error"] == "invalid_client"
    assert approve(oauth, alice, redirect_uri="http://evil/cb")[2]["error"] == "invalid_client"
    assert approve(oauth, alice, response_type="token")[0] == 400
    assert approve(oauth, alice, code_challenge="x", code_challenge_method="plain")[0] == 400


def test_a_signed_in_person_approves_a_device_code(oauth, users):
    entry = post_form(oauth, "/oauth/device/code", {"client_id": CODEX_CLIENT})[2]
    alice = sign_in(oauth, "t-alice", ALICE_PW)["access_token"]
    status, _, body = post_json(
        oauth, "/oauth/device/approve", {"user_code": entry["user_code"]}, alice
    )
    assert (status, body) == (200, {"approved": True})
    status, _, _ = post_json(oauth, "/oauth/device/approve", {"user_code": "ZZZZ-ZZZZ"}, alice)
    assert status == 400
    assert post_json(oauth, "/oauth/device/approve", {"user_code": "x"})[0] == 401


def refresh_as(oauth, token, client):
    return post_json(
        oauth,
        "/oauth/token",
        {"client_id": client, "grant_type": "refresh_token", "refresh_token": token},
    )


def test_a_refresh_naming_ragon_web_is_refused_from_another_clients_session(oauth, users):
    first = sign_in(oauth, "t-alice", ALICE_PW, client_id="ragon-cli")
    status, _, body = refresh_as(oauth, first["refresh_token"], "ragon-web")
    assert (status, body["error"]) == (400, "invalid_grant")
    # Only that request is refused: the session still refreshes under its own client.
    assert refresh_as(oauth, first["refresh_token"], "ragon-cli")[0] == 200


def test_a_ragon_web_session_still_refreshes_as_ragon_web(oauth, users):
    first = sign_in(oauth, "t-alice", ALICE_PW, client_id="ragon-web")
    status, _, body = refresh_as(oauth, first["refresh_token"], "ragon-web")
    assert status == 200
    assert codex_claims(body["access_token"])["aud"] == "ragon-web"


def test_codex_client_ids_still_refresh(oauth, users):
    first = sign_in(oauth, "t-alice", ALICE_PW)
    assert refresh_as(oauth, first["refresh_token"], CODEX_CLIENT)[0] == 200
    assert refresh_as(oauth, first["refresh_token"], "codex_app_server")[0] == 200


def test_the_device_flow_refuses_the_ragon_web_client(oauth, users):
    for path, post in (
        ("/api/accounts/deviceauth/usercode", post_json),
        ("/oauth/device/code", post_form),
    ):
        status, _, body = post(oauth, path, {"client_id": "ragon-web"})
        assert (status, body["error"]) == (400, "unauthorized_client")
    status, _, body = post_form(
        oauth,
        "/oauth/token",
        {
            "grant_type": "urn:ietf:params:oauth:grant-type:device_code",
            "device_code": "x",
            "client_id": "ragon-web",
        },
    )
    assert (status, body["error"]) == (400, "unauthorized_client")


def test_admin_keys_are_scoped_expire_and_release_their_names(
    oauth, users, store, lines, monkeypatch
):
    me = "/ragon/v1/users/me"
    endpoint = "/internal/admin/keys"
    identity = "/internal/admin/identity"
    session = sign_in(oauth, "t-alice", ALICE_PW)["access_token"]
    member = store.mint_key("t-bob", "ci")
    node = store.ensure_service_account("00000000")
    service = store.mint_key(node["username"], "ci")
    ordinary = store.mint_key("t-alice", "laptop")

    status, headers, body = call(oauth, "POST", endpoint, session, {"name": "ci", "life": 60})
    assert status == 200 and headers["Cache-Control"] == "no-store"
    scoped = body["key"]
    digest = hashlib.sha256(scoped.encode()).hexdigest()
    assert call(oauth, "GET", me, scoped)[0] == 401
    assert call(oauth, "DELETE", endpoint, scoped, {"hash": digest})[0] == 401
    assert call(oauth, "GET", identity, scoped)[2]["admin_key"] is True
    assert call(oauth, "GET", endpoint, session)[2] == {"hashes": [digest]}
    assert digest not in store.export_json()
    assert call(oauth, "POST", endpoint, session, {"name": "ci", "life": 60})[0] == 409
    assert call(oauth, "POST", endpoint, session, {"name": "laptop", "life": 60})[0] == 409
    assert (
        call(oauth, "POST", endpoint, session, {"name": "long", "life": 90 * 86400 + 1})[0] == 400
    )
    assert call(oauth, "POST", endpoint, member, {"name": "ci", "life": 60})[0] == 403
    assert (
        call(
            oauth,
            "DELETE",
            endpoint,
            session,
            {"hash": hashlib.sha256(ordinary.encode()).hexdigest()},
        )[0]
        == 404
    )

    expires = store.db.execute("SELECT expires FROM admin_key_expiry").fetchone()[0]
    with monkeypatch.context() as clock:
        clock.setattr("dreamference.accounts.accounts_store.time.time", lambda: expires)
        assert call(oauth, "GET", identity, scoped)[0] == 401
        assert call(oauth, "GET", endpoint, session)[2] == {"hashes": []}
        status, _, body = call(oauth, "POST", endpoint, session, {"name": "ci", "life": 60})
        assert status == 200 and body["key"] != scoped
        replacement = body["key"]
        assert call(oauth, "DELETE", endpoint, session, {"hash": digest})[0] == 404
        assert call(oauth, "GET", identity, replacement)[0] == 200
        replacement_hash = hashlib.sha256(replacement.encode()).hexdigest()
        assert call(oauth, "DELETE", endpoint, session, {"hash": replacement_hash})[0] == 200
        assert call(oauth, "GET", identity, replacement)[0] == 401
    for key in (member, service, ordinary):
        assert call(oauth, "GET", me, key)[0] == 200
        assert call(oauth, "GET", identity, key)[2]["admin_key"] is False
    assert all(scoped not in line and replacement not in line for line in lines)


def test_mint_own_key_records_ordinary_provenance_in_same_transaction(oauth, users, store, lines):
    import hashlib
    import sqlite3

    from dreamference.accounts import AccountsBindings

    token = sign_in(oauth, "t-alice", ALICE_PW)["access_token"]
    name = AccountsBindings.key_name("signal", "atomic-http")
    store.db.executescript(
        "CREATE TRIGGER fail_non_binding BEFORE INSERT ON non_binding_keys"
        " BEGIN SELECT RAISE(ABORT, 'provenance_fault'); END;"
    )
    lines.clear()
    with pytest.raises(sqlite3.IntegrityError, match="provenance_fault"):
        call(oauth, "POST", KEYS, token, {"name": name})
    assert not any("event=key " in line for line in lines)
    assert (
        store.db.execute("SELECT COUNT(*) FROM keys WHERE key_name = ?", (name,)).fetchone()[0] == 0
    )

    store.db.executescript("DROP TRIGGER fail_non_binding;")
    status, _, minted = call(oauth, "POST", KEYS, token, {"name": name})
    assert status == 200
    digest = hashlib.sha256(minted["key"].encode()).hexdigest()
    assert (
        store.db.execute(
            "SELECT COUNT(*) FROM non_binding_keys WHERE key_hash = ?", (digest,)
        ).fetchone()[0]
        == 1
    )


def test_remote_feedback_and_updates_require_authorized_accounts(oauth, store, admin_token):
    bob = sign_in(oauth, "t-bob", BOB_PW)["access_token"]
    feedback = "/ragon/v1/feedback"
    switch = "/ragon/v1/update-policy"
    admin = {"authorization": f"Bearer {admin_token}"}
    regular = {"authorization": f"Bearer {bob}"}
    assert post_json(oauth, feedback, {"text": "private"})[0] == 401
    assert post_json(oauth, feedback, {"text": "private"}, bob)[0] == 201
    assert oauth.handle("GET", feedback, regular, b"")[0] == 403
    listed = oauth.handle("GET", feedback, admin, b"")[2]
    assert [entry["text"] for entry in listed["entries"]] == ["private"]
    assert post_json(oauth, switch, {"enabled": True}, bob)[0] == 403
    assert oauth.handle("GET", switch, {}, b"")[2] == {"enabled": False}
    assert post_json(oauth, switch, {"enabled": True}, admin_token)[0] == 200
    assert oauth.handle("GET", switch, {}, b"")[2] == {"enabled": True}


def test_site_registration_refuses_unknown_overlay_before_creating_service(
    oauth, store, admin_token
):
    route = "/ragon/v1/nodes"
    primary = {"site_role": "primary", "node_id": oauth.signer.node_id}
    assert post_json(oauth, route, primary, admin_token)[0] == 200
    assert post_json(oauth, route, {**primary, "node_id": NODE}, admin_token)[0] == 403
    secondary = {"site_role": "secondary", "node_id": NODE, "site": "office", "over_overlay": True}
    assert post_json(oauth, route, secondary, admin_token)[0] == 403
    assert store.service_name(NODE) not in [u["username"] for u in store.list_users()]


def test_registered_secondary_requires_actual_overlay_peer(oauth, store, admin_token, monkeypatch):
    from dreamference.node.node_pairing import NodePairing

    route = "/ragon/v1/nodes"
    assert (
        post_json(
            oauth, route, {"site_role": "primary", "node_id": oauth.signer.node_id}, admin_token
        )[0]
        == 200
    )
    site = "office.overlay.invalid"
    monkeypatch.setattr(NodePairing, "is_overlay_name", lambda value: value == site)
    monkeypatch.setattr(NodePairing, "_monitor_overlay_peers", lambda names: {site: "peer"})
    data = {"node_id": NODE, "site_role": "secondary", "site": site}
    headers = {"authorization": f"Bearer {admin_token}", "content-type": "application/json"}
    raw = json.dumps(data).encode()
    assert oauth.handle("POST", route, {**headers, "x-ragon-site-peer": "different"}, raw)[0] == 403
    assert oauth.handle("POST", route, {**headers, "x-ragon-site-peer": "peer"}, raw)[0] == 200


def test_users_list_is_admin_only_and_personal_usage_answers(oauth, users, store):
    alice = sign_in(oauth, "t-alice", ALICE_PW)["access_token"]
    bob = sign_in(oauth, "t-bob", BOB_PW)["access_token"]
    service_key = post_json(oauth, "/ragon/v1/nodes", {"node_id": NODE})[2]["key"]

    assert call(oauth, "GET", "/ragon/v1/users")[0] == 401
    assert call(oauth, "GET", "/ragon/v1/users", bob)[0] == 403
    assert call(oauth, "GET", "/ragon/v1/users", service_key)[0] == 403

    status, _, body = call(oauth, "GET", "/ragon/v1/users", alice)
    assert status == 200
    names = [u["username"] for u in body["users"]]
    assert "t-alice" in names and "t-bob" in names
    assert all("password_hash" not in u and "tokens" not in u for u in body["users"])

    status, _, own_usage = call(oauth, "GET", "/ragon/v1/users/me/usage", bob)
    assert status == 200 and "usage" in own_usage


def test_a_paused_sign_in_does_not_tell_a_right_password_from_a_wrong_one(
    oauth, store, monkeypatch
):
    monkeypatch.setattr("dreamference.accounts.accounts_store.time.time", lambda: 2_000_000_000)
    password, wrong = secrets.token_urlsafe(24), secrets.token_urlsafe(24)
    store.create_user("reader", password)
    request = {"client_id": "ragon-cli", "surface": "desktop", "username": "reader"}
    source = "192.168.1.2"
    assert oauth.password_grant({**request, "password": wrong}, source)[0] == 400
    first = oauth.password_grant({**request, "password": password}, source)
    second = oauth.password_grant({**request, "password": wrong}, source)
    assert first == second
    assert first[0] == 400 and int(first[1]["Retry-After"]) > 0


def test_browser_password_lock_is_per_account_and_address(oauth, store, lines, monkeypatch):
    now = [2_000_000_000]
    monkeypatch.setattr("dreamference.accounts.accounts_store.time.time", lambda: now[0])
    password, wrong = secrets.token_urlsafe(24), secrets.token_urlsafe(24)
    user = store.create_user("reader", password)
    other = store.create_user("guest", password)
    request = {
        "client_id": "ragon-web",
        "username": "reader",
        "password": password,
        "browser_home": user["user_id"],
    }
    source, neighbor = "192.168.1.2", "192.168.1.3"
    assert oauth.password_grant(request, "unknown")[0] == 200
    assert oauth.password_grant(request, "203.0.113.1")[0] == 200
    cookie = oauth.password_grant(request, source)[2]["browser_cookie"]
    for failure in range(1, 11):
        status, headers, _ = oauth.password_grant({**request, "password": wrong}, source)
        assert status == 400
        wait = 900 if failure == 10 else 2 ** (failure - 1)
        assert int(headers["Retry-After"]) == wait
        assert oauth.password_grant(request, source)[0] == 400
        if failure < 10:
            now[0] += wait
    assert oauth.password_grant(request, neighbor)[0] == 200
    assert (
        oauth.password_grant(
            {**request, "username": "guest", "browser_home": other["user_id"]}, source
        )[0]
        == 200
    )
    assert store.browser_account(cookie) == user["user_id"]
    now[0] += 899
    assert oauth.password_grant(request, source)[1]["Retry-After"] == "1"
    now[0] += 1
    assert oauth.password_grant(request, source)[0] == 200
    assert sum("event=signin" in line for line in lines) == 27
    assert all(secret not in line for line in lines for secret in (password, wrong, cookie))


def test_remembered_browser_uses_the_listed_revocable_password_session(oauth, store):
    password = secrets.token_urlsafe(24)
    user = store.create_user("reader", password)
    grant = {"client_id": "ragon-web", "username": "reader", "password": password}
    assert "browser_cookie" not in oauth.password_grant({**grant, "browser_home": "other"})[2]
    status, _, body = oauth.password_grant({**grant, "browser_home": user["user_id"]})
    cookie = body["browser_cookie"]
    headers = {"authorization": f"Bearer {cookie}"}
    assert status == 200 and oauth.handle("POST", "/oauth/browser/session", headers, b"")[2] == {
        "user_id": user["user_id"]
    }
    sessions = call(oauth, "GET", "/ragon/v1/users/me/sessions", body["access_token"])[2][
        "sessions"
    ]
    device = next(session for session in sessions if session["current"])
    assert device["machine"] == "Browser"
    assert (
        call(oauth, "DELETE", f"/ragon/v1/users/me/sessions/{device['id']}", body["access_token"])[
            0
        ]
        == 200
    )
    assert oauth.handle("POST", "/oauth/browser/session", headers, b"")[0] == 401
    assert store.sessions(user["user_id"]) == []


def test_dot_only_key_names_are_refused_at_mint_and_dotted_names_revoke(oauth, users):
    """Audit row 21: a name of only dots cannot be revoked from the page (dot segments), so it is never minted."""
    token = sign_in(oauth, "t-alice", ALICE_PW)["access_token"]
    for bad in (".", "..", "..."):
        status, _, body = call(oauth, "POST", KEYS, token, {"name": bad})
        assert (status, body["error"]["code"]) == (400, "invalid_request")
    assert call(oauth, "GET", KEYS, token)[2] == {"keys": []}
    for good in ("a.b", ".hidden", "v1.."):
        assert call(oauth, "POST", KEYS, token, {"name": good})[0] == 200
        assert call(oauth, "DELETE", KEYS + "/" + good, token) == (200, {}, {"revoked": 1})


def test_an_internet_session_refreshes_and_a_password_change_ends_it(oauth, users, store):
    """Row 74 security review: the node's internet sign-in (`public_front.rs`) as the primary sees it.

    The grant, the session check (`/oauth/userinfo`), the refresh with exactly the fields
    `LiveAccounts::refresh` sends, the end at a password change (the LAN session kept), and a
    revoke of an ended token answering 200 every time, so the node's revoke queue never stalls.
    """
    from dreamference.accounts.accounts_store import PUBLIC_WEB_MACHINE

    grant = {
        "grant_type": "password",
        "username": "t-alice",
        "password": ALICE_PW,
        "client_id": "ragon-web",
        "machine": PUBLIC_WEB_MACHINE,
    }
    status, _, first = post_form(oauth, "/oauth/token", grant)
    assert status == 200, first
    assert call(oauth, "GET", "/oauth/userinfo", first["access_token"])[0] == 200
    refresh = {
        "grant_type": "refresh_token",
        "refresh_token": first["refresh_token"],
        "client_id": "ragon-web",
    }
    status, _, renewed = post_form(oauth, "/oauth/token", refresh)
    assert status == 200, renewed
    assert renewed["access_token"] and renewed["refresh_token"] != first["refresh_token"]
    assert call(oauth, "GET", "/oauth/userinfo", renewed["access_token"])[0] == 200
    status, _, lan = post_form(oauth, "/oauth/token", {**grant, "machine": "Browser"})
    assert status == 200, lan
    store.set_password("t-alice", "alice-new-pass-3")
    assert call(oauth, "GET", "/oauth/userinfo", renewed["access_token"])[0] == 401
    status, _, _ = post_form(
        oauth, "/oauth/token", {**refresh, "refresh_token": renewed["refresh_token"]}
    )
    assert status in (400, 401, 403)
    assert call(oauth, "GET", "/oauth/userinfo", lan["access_token"])[0] == 200
    for _ in range(2):
        ended = {"token": renewed["refresh_token"], "client_id": "ragon-web"}
        assert post_form(oauth, "/oauth/revoke", ended)[0] == 200


@pytest.mark.parametrize("failure", ["permission", "owner"])
def test_self_delete_reports_pending_and_can_finish(
    oauth, users, store, tmp_path, monkeypatch, failure
):
    from dreamference.accounts import lifecycle

    monkeypatch.setattr(AccountsStore, "default_path", classmethod(lambda cls: store.path))
    uid = store.user_by_name("t-bob")["user_id"]
    short = lifecycle.AccountsHome.short_id(uid)
    rendered = store.path.parent / "homes" / short
    rendered.mkdir(parents=True)
    (rendered / "served-account.json").write_text(json.dumps({"user_id": uid}))
    system_homes = tmp_path / "system-homes"
    monkeypatch.setattr(lifecycle, "HOMES", str(system_homes))
    home = system_homes / short / ".ragon"
    (home / "web").mkdir(parents=True)
    marker = home / "web/served-account.json"
    marker.write_text(json.dumps({"user_id": uid if failure == "permission" else "other"}))
    (home / "ask").mkdir()
    (home / "ask/voice").write_bytes(b"fixture")
    session = sign_in(oauth, "t-bob", BOB_PW)["access_token"]
    # Model the filesystem's denial even when the suite runs as a privileged user.
    original = type(marker).read_text

    def read_text(path, *args, **kwargs):
        if path == marker and failure == "permission":
            raise PermissionError
        return original(path, *args, **kwargs)

    with monkeypatch.context() as denied:
        denied.setattr(type(marker), "read_text", read_text)
        status, _, body = call(oauth, "DELETE", "/ragon/v1/users/me", session)
    assert status == 202 and body["deleted"] and body["erasurePending"]
    assert "root" in body["message"] and uid in body["message"]
    assert call(oauth, "GET", "/ragon/v1/users/me", session)[0] == 401
    assert store.db.execute("SELECT 1 FROM lifecycle_removed WHERE user_id = ?", (uid,)).fetchone()
    assert (home / "ask/voice").is_file()
    marker.write_text(json.dumps({"user_id": uid}))
    assert lifecycle.AccountLifecycle(store).sweep() == ["t-bob"]
    assert not (home / "ask/voice").exists()


def test_session_list_includes_bindings_revocable_only_by_the_owner(oauth, store, users):
    path = "/ragon/v1/users/me/sessions"
    owner = sign_in(oauth, "t-alice", ALICE_PW)["access_token"]
    other = sign_in(oauth, "t-bob", BOB_PW)["access_token"]
    uid = store.user_by_name("t-alice")["user_id"]
    code = oauth.bindings.create_code(uid, "telegram")["code"]
    bound = oauth.bindings.redeem(code, "telegram", "sample-chat")
    rows = call(oauth, "GET", path, owner)[2]["sessions"]
    (binding,) = [row for row in rows if row.get("chat_kind") == "telegram"]
    assert binding["chat_identity"] == "sample-chat"
    assert bound["key"] not in json.dumps(rows)
    target = f"{path}/{binding['id']}"
    assert call(oauth, "DELETE", target, other)[0] == 404
    assert call(oauth, "DELETE", target, owner)[0] == 200
    assert not oauth.bindings.list(uid)


SESSION_REASON_ABSENT = (404, {"Cache-Control": "no-store"}, {})
REMOTE_EMPTY_DESCRIPTION = (
    "An empty password works only on the node itself. Choose a new one there, "
    "or ask an administrator for a one-time password."
)


def ask_session_reason(oauth, credential, **extra):
    return post_json(
        oauth,
        "/oauth/token",
        {"grant_type": "session_reason", "refresh_token": credential, **extra},
    )


@pytest.mark.parametrize("reason", ["reset", "signed_out", "removed", "replaced"])
def test_session_end_reason_belongs_to_the_refresh_holder(oauth, store, lines, reason):
    password = secrets.token_urlsafe(24)
    store.create_user("test-admin", password)
    account = store.create_user("test-member", password)
    refresh, _ = store.open_session("test-member", "ragon-web", "public-web")
    stranger, _ = store.open_session("test-admin", "ragon-web", "public-web")
    offer_status, _, offered = post_json(
        oauth, "/oauth/token", {"grant_type": "refresh_token", "refresh_token": refresh}
    )
    assert offer_status == 200
    offer = offered["refresh_token"]
    assert ask_session_reason(oauth, refresh) == SESSION_REASON_ABSENT
    assert store.refresh_token_valid(refresh)
    if reason == "reset":
        store.reset_password("test-member")
    elif reason == "signed_out":
        assert post_json(oauth, "/oauth/revoke", {"token": offer})[0] == 200
    elif reason == "removed":
        store.remove_user("test-member")
    else:
        store.set_password("test-member", secrets.token_urlsafe(24))

    changes, audit = store.db.total_changes, len(lines)
    for credential in (refresh, offer, refresh):
        status, headers, body = ask_session_reason(oauth, credential)
        assert (status, headers, body) == (200, {"Cache-Control": "no-store"}, {"reason": reason})
    for credential in (stranger, secrets.token_urlsafe(32)):
        assert (
            ask_session_reason(oauth, credential, user_id=account["user_id"])
            == SESSION_REASON_ABSENT
        )
    assert (store.db.total_changes, len(lines)) == (changes, audit)
    assert store.refresh_token_valid(stranger)
    assert not store.refresh_token_valid(refresh)


def test_session_end_reason_does_not_accept_a_spent_refresh(oauth, store):
    store.create_user("test-member", secrets.token_urlsafe(24))
    initial, _ = store.open_session("test-member", "ragon-web", "Browser")
    refresh = initial
    for _ in range(2):
        status, _, answer = post_json(
            oauth, "/oauth/token", {"grant_type": "refresh_token", "refresh_token": refresh}
        )
        assert status == 200
        refresh = answer["refresh_token"]
    store.reset_password("test-member")
    assert ask_session_reason(oauth, initial) == SESSION_REASON_ABSENT
    assert ask_session_reason(oauth, refresh)[2] == {"reason": "reset"}


@pytest.mark.parametrize("remember", [False, True], ids=["sign-in", "remember"])
def test_served_empty_password_can_be_replaced_only_for_the_served_account(oauth, store, remember):
    served = empty_password_account(store, "test-served")
    other = empty_password_account(store, "test-other")
    headers = {
        "content-type": "application/json",
        "x-ragon-peer": str(ipaddress.IPv6Address(1)),
        "x-ragon-password-surface": "web",
    }
    grant = {
        "grant_type": "password",
        "client_id": "ragon-web",
        "username": "test-served",
        "password": "",
        "served_account": served["user_id"],
    }
    if remember:
        grant["browser_home"] = served["user_id"]

    def submit(fields):
        return oauth.handle("POST", "/oauth/token", headers, json.dumps(fields).encode())

    wrong = {**grant, "username": "test-other"}
    replacement = secrets.token_urlsafe(24)
    assert submit({**wrong, "new_password": replacement})[0] == 403
    assert not store.user_by_name("test-other")["must_change"]
    assert store.sessions(other["user_id"]) == []
    status, _, body = submit(grant)
    assert (status, body.get("error")) == (400, "password_change_required")
    status, _, body = submit({**grant, "new_password": replacement})
    assert status == 200
    assert ("browser_cookie" in body) == remember
    assert len(store.sessions(served["user_id"])) == 1


@pytest.mark.parametrize("name", ["test-served", "test-other"])
def test_ordinary_node_web_grant_asks_for_a_new_password(oauth, store, name):
    empty_password_account(store, "test-served")
    empty_password_account(store, "test-other")
    headers = {
        "content-type": "application/x-www-form-urlencoded",
        "x-ragon-peer": str(ipaddress.IPv6Address(1)),
        "x-ragon-password-surface": "web",
    }
    grant = {"grant_type": "password", "client_id": "ragon-web", "username": name, "password": ""}

    def submit(fields):
        return oauth.handle(
            "POST", "/oauth/token", headers, urllib.parse.urlencode(fields).encode()
        )

    status, _, body = submit(grant)
    assert (status, body.get("error")) == (400, "password_change_required")
    assert not store.user_by_name(name)["must_change"]
    replacement = secrets.token_urlsafe(24)
    assert submit({**grant, "new_password": replacement})[0] == 200
    assert store.verify_password(name, replacement) is not None


def test_access_token_revoke_records_signed_out(oauth, store):
    account = store.create_user("test-member", secrets.token_urlsafe(24))
    session = oauth.new_session(account, "ragon-web", "Browser")
    assert post_json(oauth, "/oauth/revoke", {"token": session["access_token"]})[0] == 200
    assert store.session_end_reason(session["refresh_token"]) == "signed_out"


@pytest.mark.parametrize("end_all", [False, True], ids=["one", "all"])
def test_session_delete_records_signed_out(oauth, store, end_all):
    account = store.create_user("test-member", secrets.token_urlsafe(24))
    caller = oauth.new_session(account, "ragon-web", "Browser")
    refresh, sid = store.open_session("test-member", "ragon-web", "Other")
    path = "/ragon/v1/users/me/sessions"
    if not end_all:
        path = f"{path}/{sid}"

    status, _, body = call(oauth, "DELETE", path, caller["access_token"])
    assert (status, body) == (200, {"revoked": 2 if end_all else 1})
    assert store.session_end_reason(refresh) == "signed_out"
    assert store.session_end_reason(caller["refresh_token"]) == ("signed_out" if end_all else None)


def test_remembered_browser_sign_out_records_signed_out(oauth, store):
    account = store.create_user("test-member", secrets.token_urlsafe(24))
    refresh, sid = store.open_session("test-member", "ragon-web", "Browser")
    cookie = store.remember_browser(sid, account["user_id"])
    path = "/oauth/browser/session"
    assert call(oauth, "DELETE", path, cookie)[0] == 200
    assert store.session_end_reason(refresh) == "signed_out"
    assert call(oauth, "POST", path, cookie)[0] == 401


@pytest.mark.parametrize("surface", ["served", "signin", "public"])
@pytest.mark.parametrize("forwarded", [False, True], ids=["direct", "forwarded"])
def test_remote_empty_password_for_every_page_has_one_answer_and_no_state_change(
    oauth, store, lines, monkeypatch, surface, forwarded
):
    account = empty_password_account(store, "test-empty")
    store.create_user("test-password", secrets.token_urlsafe(24))
    headers = {"content-type": "application/json"}
    grant = {"grant_type": "password", "client_id": "ragon-web", "password": ""}
    hop_header = "x-ragon-source" if surface == "public" else "x-ragon-peer"
    headers[hop_header] = str(ipaddress.IPv6Address(2))
    if surface == "public":
        grant["machine"] = "public-web"
    else:
        headers["x-ragon-password-surface"] = "web"
    if surface == "served":
        grant["served_account"] = account["user_id"]
    if forwarded:
        # The local relay hop alone would admit a loopback grant. The recognized
        # secondary's loopback in the forwarded address is remote at this primary.
        headers[hop_header] = str(ipaddress.IPv6Address(1))
        node_key = secrets.token_urlsafe(32)
        monkeypatch.setattr(oauth.limits, "member_key", lambda key: key == node_key)
        headers.update(
            {"x-ragon-node-key": node_key, "x-ragon-client-address": str(ipaddress.IPv6Address(1))}
        )
    expected = (
        400,
        {},
        {"error": "invalid_grant", "error_description": REMOTE_EMPTY_DESCRIPTION},
    )
    changes, audit = store.db.total_changes, len(lines)
    for name in ("test-empty", "test-password", "test-unknown"):
        body = json.dumps({**grant, "username": name}).encode()
        assert oauth.handle("POST", "/oauth/token", headers, body) == expected
    assert (store.db.total_changes, len(lines)) == (changes, audit)


def test_a_live_session_does_not_make_an_empty_password_replaceable_remotely(oauth, store):
    account = empty_password_account(store, "test-legacy")
    access = oauth.new_session(account, "ragon-web", "Browser")["access_token"]
    replacement = secrets.token_urlsafe(24)
    headers = {
        "authorization": f"Bearer {access}",
        "content-type": "application/json",
        "x-ragon-source": str(ipaddress.IPv6Address(2)),
    }
    path = "/ragon/v1/users/me/password"
    body = json.dumps({"current": "", "new": replacement}).encode()
    status, _, _ = oauth.handle("POST", path, headers, body)
    assert status == 403
    assert store.verify_password("test-legacy", "", may_set=True) is not None
    headers["x-ragon-source"] = str(ipaddress.IPv6Address(1))
    status, _, _ = oauth.handle("POST", path, headers, body)
    assert status == 200
    assert store.verify_password("test-legacy", replacement) is not None
