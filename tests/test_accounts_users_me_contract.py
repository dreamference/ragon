"""`GET /ragon/v1/users/me` against the profiles `ragon web` is held to (AUTH §13, §14.1, §14.4).

`ragon-rs/web/vectors/users-me.json` holds one profile per kind of credential and what `ragon web`
makes of it (`web_login.rs` reads the same file). Here the accounts service answers each kind for
real and the answer must have the vector's shape: the same fields with the same types, the same
`binding_verified`, and a `key_name` in the binding namespace exactly where the vector has one.
"""

import json
import re
import urllib.parse
from pathlib import Path
from typing import Any

import pytest

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsStore
from dreamference.accounts.accounts_bindings import KEY_PREFIX as BINDING_KEY_PREFIX
from dreamference.accounts.accounts_service import AccountsService

VECTORS = Path(__file__).resolve().parents[1] / "ragon-rs" / "web" / "vectors" / "users-me.json"
NODE = "0f8e1c52-aaaa-bbbb-cccc-123456789abc"
ME = "/ragon/v1/users/me"


def call(oauth: AccountsOauth, method: str, path: str, key: str | None = None, fields=None):
    """One request to the service, as the bearer `key`."""
    headers = {"authorization": f"Bearer {key}"} if key else {}
    body = b""
    if fields is not None:
        headers["content-type"] = "application/json"
        body = json.dumps(fields).encode()
    return oauth.handle(method, path, headers, body)


@pytest.fixture
def credentials(tmp_path) -> tuple[AccountsOauth, dict[str, str]]:
    """The service and one live credential of `alice` per kind the vectors name."""
    store = AccountsStore(tmp_path / "a.db", primary_name="box", audit_sink=lambda _l: None)
    signer = AccountsJwt(tmp_path / "k.pem", AccountsService.issuer("box"), "node-1", "box")
    oauth = AccountsOauth(store, signer)
    store.create_user("alice", "pw-alice-1")
    own = store.mint_key("alice", "laptop")
    service = call(oauth, "POST", "/ragon/v1/nodes", fields={"node_id": NODE})[2]["key"]
    code = call(oauth, "POST", "/ragon/v1/bindings", own, {"chat_kind": "telegram"})[2]["code"]
    redeem = {"code": code, "chat_kind": "telegram", "chat_identity": "42"}
    bound = call(oauth, "POST", "/ragon/v1/bindings/redeem", service, redeem)[2]["key"]
    form = {
        "grant_type": "password",
        "username": "alice",
        "password": "pw-alice-1",
        "client_id": "ragon-web",
    }
    headers = {"content-type": "application/x-www-form-urlencoded"}
    status, _, tokens = oauth.handle(
        "POST", "/oauth/token", headers, urllib.parse.urlencode(form).encode()
    )
    assert status == 200
    return oauth, {
        "session": tokens["access_token"],
        "api_key": own,
        "binding_key": bound,
        # A key a person named into the binding namespace: no live binding holds it.
        "unverified_binding_key": store.mint_key("alice", "bridge-0123456789abcdef"),
    }


def in_binding_namespace(profile: dict[str, Any]) -> bool:
    """Whether the profile names a key in the binding namespace (`bridge-…`)."""
    return str(profile.get("key_name", "")).startswith(BINDING_KEY_PREFIX)


def test_users_me_answers_every_credential_kind_in_the_shape_ragon_web_is_held_to(credentials):
    oauth, keys = credentials
    cases = json.loads(VECTORS.read_text(encoding="utf-8"))["cases"]
    assert sorted(case["credential"] for case in cases) == sorted(keys)
    for case in cases:
        expected = case["profile"]
        status, _, actual = call(oauth, "GET", ME, keys[case["credential"]])
        assert status == 200, case["name"]
        assert set(actual) == set(expected), case["name"]
        assert {k: type(v) for k, v in actual.items()} == {
            k: type(v) for k, v in expected.items()
        }, case["name"]
        assert actual["binding_verified"] is expected["binding_verified"], case["name"]
        assert in_binding_namespace(actual) == in_binding_namespace(expected), case["name"]
        assert re.fullmatch(r"[0-9a-f]{32}", actual["user_id"]), case["name"]


def test_the_vectors_refuse_exactly_the_unattested_binding_namespace():
    """`accepted` and `binding` follow from the profile alone, as `web_login.rs` decides them."""
    for case in json.loads(VECTORS.read_text(encoding="utf-8"))["cases"]:
        profile = case["profile"]
        attested = profile["binding_verified"] is True
        assert case["accepted"] is (attested or not in_binding_namespace(profile)), case["name"]
        assert case["binding"] is (attested and in_binding_namespace(profile)), case["name"]
