"""Pairing codes, bindings and node registration (AUTH §5.6, §9, §14.1)."""

import argparse
import contextlib
import json
import os
import subprocess
import sys
import tarfile
import time
import urllib.parse
from io import BytesIO
from pathlib import Path

import pytest

from dreamference.accounts import (
    AccountsAdmin,
    AccountsBindings,
    AccountsError,
    AccountsJwt,
    AccountsOauth,
    AccountsStore,
)
from dreamference.accounts.accounts_oauth import SIGNAL_PASSWORD_CAPABILITY
from dreamference.accounts.accounts_service import AccountsService

NODE = "0f8e1c52-aaaa-bbbb-cccc-123456789abc"


@pytest.fixture
def store(tmp_path):
    return AccountsStore(tmp_path / "a.db", primary_name="box", audit_sink=lambda _l: None)


@pytest.fixture
def oauth(store, tmp_path):
    signer = AccountsJwt(tmp_path / "k.pem", AccountsService.issuer("box"), "node-1", "box")
    return AccountsOauth(store, signer)


def call(oauth, method, path, key=None, fields=None):
    headers = {"authorization": f"Bearer {key}"} if key else {}
    body = b""
    if fields is not None:
        headers["content-type"] = "application/json"
        body = json.dumps(fields).encode()
    return oauth.handle(method, path, headers, body)


@pytest.fixture
def world(store, oauth):
    store.create_user("alice", "pw-alice-1")
    store.create_user("bob", "pw-bob-1")
    _, _, node = call(oauth, "POST", "/ragon/v1/nodes", fields={"node_id": NODE})
    return store.mint_key("alice", "k"), store.mint_key("bob", "k"), node["key"]


# The passwords of the accounts whose Signal codes these tests ask for.
PASSWORDS = {
    "alice": "pw-alice-1",
    "bob": "pw-bob-1",
    "ordinary-first": "pw-ordinary-1",
    "ordinary-second": "pw-ordinary-2",
    "scoped-first": "pw-scoped-1",
    "scoped-second": "pw-scoped-2",
    "amb-first": "pw-amb-1",
    "amb-second": "pw-amb-2",
    "amb-scoped-first": "pw-amb-1",
    "int-first": "pw-int-1",
    "int-second": "pw-int-2",
    "role-first": "pw-first",
    "role-second": "pw-second",
}


def new_code(oauth, key, kind):
    """The answer of a pairing-code request by the holder of KEY."""
    fields = {"chat_kind": kind}
    if kind == "signal":  # a Signal code takes the person's session and password
        person = oauth.store.user_by_name(oauth.store.verify_key(key)["username"])
        key = oauth.new_session(person, "ragon-cli", "test")["access_token"]
        fields["password"] = PASSWORDS[person["username"]]
    return call(oauth, "POST", "/ragon/v1/bindings", key, fields)


def pair(oauth, alice, service, kind="telegram", identity="42"):
    _, _, made = new_code(oauth, alice, kind)
    return call(
        oauth,
        "POST",
        "/ragon/v1/bindings/redeem",
        service,
        {"code": made["code"], "chat_kind": kind, "chat_identity": identity},
    )


def test_signal_pairing_password_is_checked_on_a_standard_install(oauth, store, world):
    alice = store.user_by_name("alice")
    session = oauth.new_session(alice, "ragon-cli", "test")["access_token"]
    methods = call(oauth, "GET", "/ragon/v1/users/me/sign-in-methods", session)[2]
    assert methods[SIGNAL_PASSWORD_CAPABILITY] is True

    # What an older launcher sends: no password. It is refused and told what to do.
    status, _, answer = call(oauth, "POST", "/ragon/v1/bindings", session, {"chat_kind": "signal"})
    assert status == 400
    assert answer["error"]["code"] == "password_required"
    assert "ragon update" in answer["error"]["message"]
    assert store.db.execute("SELECT COUNT(*) FROM pairing_codes").fetchone()[0] == 0


@pytest.mark.parametrize(
    ("password_fields", "expected_status", "expected_error"),
    [
        ({}, 400, "password_required"),
        ({"password": ""}, 400, "password_required"),
        ({"password": True}, 400, "password_required"),
        ({"password": "pw-bob-1", "username": "bob"}, 403, "invalid_password"),
        ({"password": "pw-alice-1"}, 200, None),
    ],
)
def test_signal_pairing_primary_checks_the_signed_in_accounts_password(
    oauth, store, world, password_fields, expected_status, expected_error
):
    alice = store.user_by_name("alice")
    session = oauth.new_session(alice, "ragon-cli", "test")["access_token"]
    methods = call(oauth, "GET", "/ragon/v1/users/me/sign-in-methods", session)[2]
    assert methods[SIGNAL_PASSWORD_CAPABILITY] is True

    fields = {"chat_kind": "signal", **password_fields}
    status, _, answer = call(oauth, "POST", "/ragon/v1/bindings", session, fields)
    assert status == expected_status
    if expected_error is not None:
        assert answer["error"]["code"] == expected_error
        assert "code" not in answer
        assert store.db.execute("SELECT COUNT(*) FROM pairing_codes").fetchone()[0] == 0
    else:
        redeemed = call(
            oauth,
            "POST",
            "/ragon/v1/bindings/redeem",
            world[2],
            {"code": answer["code"], "chat_kind": "signal", "chat_identity": "+15550001"},
        )
        assert redeemed[0] == 200
        assert redeemed[2]["username"] == "alice"


def test_signal_pairing_rejects_keys_without_affecting_other_chat_kinds(oauth, world):
    for key in (world[0], world[2]):
        status, _, answer = call(
            oauth,
            "POST",
            "/ragon/v1/bindings",
            key,
            {"chat_kind": "signal", "password": "pw-alice-1"},
        )
        assert status == 403
        assert "code" not in answer

    status, _, answer = call(
        oauth, "POST", "/ragon/v1/bindings", world[0], {"chat_kind": "telegram"}
    )
    assert status == 200 and answer["code"]


def test_signal_pairing_reuses_the_password_attempt_limit(oauth, store, world):
    alice = store.user_by_name("alice")
    session = oauth.new_session(alice, "ragon-cli", "test")["access_token"]
    fields = {"chat_kind": "signal", "password": "incorrect"}
    for _ in range(5):
        assert call(oauth, "POST", "/ragon/v1/bindings", session, fields)[0] == 403
    fields["password"] = "pw-alice-1"
    status, _, answer = call(oauth, "POST", "/ragon/v1/bindings", session, fields)
    assert status == 429
    assert answer["error"]["code"] == "step_up_locked"
    assert "code" not in answer


def test_bindings_a_code_binds_one_chat_and_the_bridge_key_works(oauth, world):
    alice, _, service = world
    status, _, made = call(oauth, "POST", "/ragon/v1/bindings", alice, {"chat_kind": "telegram"})
    assert status == 200 and len(made["code"]) == 6 and made["expires_in"] == 3600
    status, _, bound = call(
        oauth,
        "POST",
        "/ragon/v1/bindings/redeem",
        service,
        {"code": made["code"].lower(), "chat_kind": "telegram", "chat_identity": "42"},
    )
    assert status == 200 and bound["username"] == "alice"
    assert call(oauth, "GET", "/ragon/v1/users/me", bound["key"])[2]["username"] == "alice"
    listed = call(oauth, "GET", "/ragon/v1/bindings", alice)[2]["bindings"]
    assert [b["chat_identity"] for b in listed] == ["42"]


def test_bindings_a_code_is_consumed_by_its_first_use(oauth, world):
    alice, _, service = world
    _, _, made = call(oauth, "POST", "/ragon/v1/bindings", alice, {"chat_kind": "matrix"})
    fields = {"code": made["code"], "chat_kind": "matrix", "chat_identity": "@a:b"}
    assert call(oauth, "POST", "/ragon/v1/bindings/redeem", service, fields)[0] == 200
    assert call(oauth, "POST", "/ragon/v1/bindings/redeem", service, fields)[0] == 400


def test_bindings_kakao_is_a_chat_kind_with_its_own_codes(oauth, world):
    """A KakaoTalk `botUserKey` binds like any chat id, and a code for another kind never binds it."""
    alice, _, service = world
    _, _, made = call(oauth, "POST", "/ragon/v1/bindings", alice, {"chat_kind": "kakao"})
    assert made["chat_kind"] == "kakao"
    key = "aBcD1234=_.-xyz"
    other = {"code": made["code"], "chat_kind": "matrix", "chat_identity": key}
    assert call(oauth, "POST", "/ragon/v1/bindings/redeem", service, other)[0] == 400
    right = {"code": made["code"], "chat_kind": "kakao", "chat_identity": key}
    status, _, bound = call(oauth, "POST", "/ragon/v1/bindings/redeem", service, right)
    assert status == 200 and bound["chat_kind"] == "kakao" and bound["key"]
    assert call(oauth, "POST", "/ragon/v1/bindings", alice, {"chat_kind": "nonesuch"})[0] == 400


def test_bindings_wechat_is_a_chat_kind_the_bridge_can_redeem(oauth, world):
    """The WeChat poller redeems `chat_kind: "wechat"` on an accounts node (audit row 23)."""
    alice, _, service = world
    _, _, made = call(oauth, "POST", "/ragon/v1/bindings", alice, {"chat_kind": "wechat"})
    assert made["chat_kind"] == "wechat"
    fields = {"code": made["code"], "chat_kind": "wechat", "chat_identity": "wxid_abc123"}
    status, _, bound = call(oauth, "POST", "/ragon/v1/bindings/redeem", service, fields)
    assert status == 200 and bound["chat_kind"] == "wechat" and bound["key"]


def test_wecom_pairing_requires_the_messenger_groups_switch(oauth, world, monkeypatch, tmp_path):
    """The primary issues and redeems WeCom codes only after the owner enables the switch."""
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("USERPROFILE", str(tmp_path))
    alice, _, service = world
    fields = {"chat_kind": "wecom"}
    assert call(oauth, "POST", "/ragon/v1/bindings", alice, fields)[0] == 400
    config = tmp_path / ".config" / "dreamference" / "config.toml"
    config.parent.mkdir(parents=True)
    config.write_text("[features]\nmessenger_groups = true\n")
    status, _, made = call(oauth, "POST", "/ragon/v1/bindings", alice, fields)
    assert status == 200 and made["chat_kind"] == "wecom"
    redeem = {**fields, "code": made["code"], "chat_identity": "fixture_member"}
    config.write_text("[features]\nmessenger_groups = false\n")
    assert call(oauth, "POST", "/ragon/v1/bindings/redeem", service, redeem)[0] == 400
    config.write_text("[features]\nmessenger_groups = true\n")
    status, _, bound = call(oauth, "POST", "/ragon/v1/bindings/redeem", service, redeem)
    assert status == 200 and bound["chat_kind"] == "wecom"


def test_the_primarys_chat_kinds_are_the_bridges_pairable_kinds():
    """`ragon pair <kind>` (bindings.rs KINDS) and the accounts service (CHAT_KINDS) never drift apart."""
    from pathlib import Path

    from dreamference.accounts.accounts_bindings import CHAT_KINDS

    source = (Path(__file__).resolve().parent.parent / "ragon-rs/chat/src/bindings.rs").read_text()
    line = next(row for row in source.splitlines() if row.startswith("pub const KINDS"))
    rust_kinds = set(
        line.split("=", 1)[1]
        .replace("[", " ")
        .replace("]", " ")
        .replace('"', " ")
        .replace(",", " ")
        .replace(";", " ")
        .split()
    )
    assert rust_kinds == set(CHAT_KINDS) - {"signal"}


def test_bindings_a_code_is_for_its_chat_kind_and_expires(oauth, store, world):
    alice, _, service = world
    _, _, made = call(oauth, "POST", "/ragon/v1/bindings", alice, {"chat_kind": "matrix"})
    wrong = {"code": made["code"], "chat_kind": "telegram", "chat_identity": "1"}
    assert call(oauth, "POST", "/ragon/v1/bindings/redeem", service, wrong)[0] == 400
    store.db.execute("UPDATE pairing_codes SET expires = ?", (time.time() - 1,))
    right = {"code": made["code"], "chat_kind": "matrix", "chat_identity": "1"}
    assert call(oauth, "POST", "/ragon/v1/bindings/redeem", service, right)[0] == 400


def test_bindings_repairing_moves_the_identity_and_revokes_the_old_key(oauth, world):
    alice, bob, service = world
    old = pair(oauth, alice, service)[2]
    new = pair(oauth, bob, service)[2]
    assert new["username"] == "bob"
    assert call(oauth, "GET", "/ragon/v1/users/me", old["key"])[0] == 401
    status, _, profile = call(oauth, "GET", "/ragon/v1/users/me", new["key"])
    assert status == 200
    assert profile["binding_verified"] is True
    assert profile["role"] == "user"
    assert profile["user_id"] == call(oauth, "GET", "/ragon/v1/users/me", bob)[2]["user_id"]
    assert call(oauth, "GET", "/ragon/v1/bindings", alice)[2]["bindings"] == []


def test_bindings_only_a_service_key_redeems(oauth, world):
    alice, _, _ = world
    _, _, made = call(oauth, "POST", "/ragon/v1/bindings", alice, {"chat_kind": "discord"})
    fields = {"code": made["code"], "chat_kind": "discord", "chat_identity": "9"}
    assert call(oauth, "POST", "/ragon/v1/bindings/redeem", alice, fields)[0] == 403
    assert call(oauth, "POST", "/ragon/v1/bindings/redeem", None, fields)[0] == 401


def test_bindings_remove_deletes_the_binding_and_its_key(oauth, world):
    alice, bob, service = world
    bound = pair(oauth, alice, service)[2]
    assert call(oauth, "DELETE", "/ragon/v1/bindings/" + bound["id"], bob)[0] == 404
    assert call(oauth, "DELETE", "/ragon/v1/bindings/" + bound["id"], alice)[0] == 200
    assert call(oauth, "GET", "/ragon/v1/bindings", alice)[2]["bindings"] == []
    assert call(oauth, "GET", "/ragon/v1/users/me", bound["key"])[0] == 401


def test_bindings_reject_an_unknown_chat_kind_and_anonymous_callers(oauth, world):
    alice, _, _ = world
    assert call(oauth, "POST", "/ragon/v1/bindings", alice, {"chat_kind": "irc"})[0] == 400
    assert call(oauth, "GET", "/ragon/v1/bindings")[0] == 401
    assert call(oauth, "PUT", "/ragon/v1/bindings", alice)[0] == 405


def test_bindings_removing_the_user_drops_bindings(oauth, store, world):
    _, bob, service = world
    _, _, made = call(oauth, "POST", "/ragon/v1/bindings", bob, {"chat_kind": "telegram"})
    fields = {"code": made["code"], "chat_kind": "telegram", "chat_identity": "7"}
    assert call(oauth, "POST", "/ragon/v1/bindings/redeem", service, fields)[0] == 200
    store.remove_user("bob")
    assert store.db.execute("SELECT COUNT(*) FROM bindings").fetchone()[0] == 0


def test_nodes_register_once_and_answer_the_key_only_the_first_time(oauth, store):
    status, _, first = call(oauth, "POST", "/ragon/v1/nodes", fields={"node_id": NODE})
    assert status == 201 and first["username"] == "ragon-node-0f8e1c52" and first["key"]
    status, _, again = call(oauth, "POST", "/ragon/v1/nodes", fields={"node_id": NODE})
    assert status == 200 and "key" not in again and again["created"] is False
    service = [u for u in store.list_users() if u["service"]]
    assert [u["username"] for u in service] == ["ragon-node-0f8e1c52"]


def test_nodes_reject_a_bad_node_id(oauth):
    assert call(oauth, "POST", "/ragon/v1/nodes", fields={"node_id": "x y"})[0] == 400
    assert call(oauth, "POST", "/ragon/v1/nodes", fields={})[0] == 400
    assert call(oauth, "GET", "/ragon/v1/nodes")[0] == 405


def test_bindings_codes_use_an_unambiguous_alphabet():
    assert not set("01OIL") & set(AccountsBindings.normalize("ab-c d").upper() + "")
    assert AccountsBindings.normalize("ab-c d") == "ABCD"


def test_bindings_users_me_names_a_signal_binding_key_and_nothing_for_a_token(oauth, store, world):
    """Only the minted key attests, alongside the existing display name."""
    alice, _, service = world
    status, _, bound = pair(oauth, alice, service, kind="signal", identity="+15550001")
    assert status == 200
    profile = call(oauth, "GET", "/ragon/v1/users/me", bound["key"])[2]
    assert profile["username"] == "alice"
    assert profile["key_name"] == AccountsBindings.key_name("signal", "+15550001")
    assert profile["key_name"].startswith("bridge-")
    assert profile["binding_verified"] is True
    assert profile["role"] == "admin"
    assert profile["user_id"] == store._row(profile["username"])["user_id"]
    assert call(oauth, "GET", "/ragon/v1/users/me", alice)[2]["binding_verified"] is False
    assert call(oauth, "GET", "/ragon/v1/users/me", alice)[2]["key_name"] == "k"
    form = {
        "grant_type": "password",
        "username": "alice",
        "password": "pw-alice-1",
        "client_id": "app_EMoamEEZ73f0CkXaXp7hrann",
    }
    headers = {"content-type": "application/x-www-form-urlencoded"}
    _, _, token = oauth.handle(
        "POST", "/oauth/token", headers, urllib.parse.urlencode(form).encode()
    )
    signed_in = call(oauth, "GET", "/ragon/v1/users/me", token["access_token"])[2]
    assert "key_name" not in signed_in
    assert signed_in["binding_verified"] is False


def test_binding_attestation_tracks_exact_key_and_current_role(oauth, store, world):
    first, second, service = world
    me = "/ragon/v1/users/me"
    owner = call(oauth, "GET", me, first)[2]
    other = call(oauth, "GET", me, second)[2]
    key = pair(oauth, first, service)[2]["key"]
    replacement = pair(oauth, first, service)[2]["key"]
    assert call(oauth, "GET", me, key)[0] == 401
    assert not oauth.bindings.verified(replacement, other["user_id"], owner["role"])

    store.set_role(other["username"], "admin")
    store.set_role(owner["username"], "user")
    profile = call(oauth, "GET", me, replacement)[2]
    assert (profile["user_id"], profile["role"], profile["binding_verified"]) == (
        owner["user_id"],
        "user",
        True,
    )
    assert not oauth.bindings.verified(replacement, owner["user_id"], "admin")
    store.revoke_key(owner["username"], profile["key_name"])
    ordinary = store.mint_key(owner["username"], profile["key_name"])
    assert call(oauth, "GET", me, replacement)[0] == 401
    assert call(oauth, "GET", me, ordinary)[2]["binding_verified"] is False
    assert oauth.bindings.remove(owner["user_id"], AccountsBindings.binding_id("telegram", "42"))
    assert call(oauth, "GET", me, ordinary)[0] == 200


def _drop_provenance_schema(store: AccountsStore) -> None:
    """Strips post-e3c08132 provenance tables/triggers to simulate a creation-base SQLite file."""
    store.db.executescript(
        """
        DROP TRIGGER IF EXISTS forget_deleted_binding;
        DROP TRIGGER IF EXISTS forget_updated_binding;
        DROP TRIGGER IF EXISTS revoke_binding_credential;
        DROP TRIGGER IF EXISTS delete_non_binding_key;
        DROP TABLE IF EXISTS binding_credentials;
        DROP TABLE IF EXISTS non_binding_keys;
        """
    )


class _CreationBaseAccounts:
    """Produces a pre-upgrade SQLite database using exact creation-base (e3c08132) semantics."""

    def __init__(self, db_path):
        self.store = AccountsStore(db_path, primary_name="box", audit_sink=lambda _l: None)
        _drop_provenance_schema(self.store)

    def mint_key(self, name: str, key_name: str = "default", client: str = "admin") -> str:
        row = self.store._row(name)
        with self.store.db:
            key = self.store._insert_key(row, key_name, time.time())
        self.store.audit("key", row["username"], client, "ok")
        return key

    def bind(self, user: dict, kind: str, identity: str) -> dict:
        kind = AccountsBindings.check_kind(kind)
        db = self.store.db
        previous = db.execute(
            "SELECT user_id FROM bindings WHERE chat_kind = ? AND chat_identity = ?",
            (kind, identity),
        ).fetchone()
        if previous is not None:
            prev_user = self.store.user_by_id(previous["user_id"])
            if prev_user is not None:
                with contextlib.suppress(AccountsError):
                    self.store.revoke_key(
                        prev_user["username"], AccountsBindings.key_name(kind, identity)
                    )
        db.execute(
            "INSERT INTO bindings (chat_kind, chat_identity, user_id, created) VALUES (?, ?, ?, ?)"
            " ON CONFLICT(chat_kind, chat_identity) DO UPDATE SET user_id = excluded.user_id,"
            " created = excluded.created",
            (kind, identity, user["user_id"], time.time()),
        )
        db.commit()
        key = self.mint_key(user["username"], AccountsBindings.key_name(kind, identity))
        self.store.audit("pairing", user["username"], kind, "ok")
        return {
            "id": AccountsBindings.binding_id(kind, identity),
            "chat_kind": kind,
            "chat_identity": identity,
            "username": user["username"],
            "key": key,
        }

    def close(self) -> None:
        tables = {
            r[0]
            for r in self.store.db.execute(
                "SELECT name FROM sqlite_master WHERE type = 'table'"
            ).fetchall()
        }
        assert "binding_credentials" not in tables
        assert "non_binding_keys" not in tables
        self.store.db.close()


def test_preexisting_binding_requires_reissue(store, tmp_path):
    _drop_provenance_schema(store)
    owner = store.create_user("test-recipient", "x")
    kind, identity = "signal", "fixture-chat"
    name = AccountsBindings.key_name(kind, identity)
    with store.db:
        legacy = store._insert_key(store._row(owner["username"]), name, time.time())
        store.db.execute(
            "INSERT INTO bindings VALUES (?, ?, ?, 1)", (kind, identity, owner["user_id"])
        )
    signer = AccountsJwt(tmp_path / "signing.pem", AccountsService.issuer("box"), "node-1", "box")
    oauth = AccountsOauth(store, signer)
    me = "/ragon/v1/users/me"
    assert call(oauth, "GET", me, legacy)[2]["binding_verified"] is False
    store.revoke_key(owner["username"], name)
    issued = oauth.bindings.bind(owner, kind, identity)
    assert call(oauth, "GET", me, legacy)[0] == 401
    assert call(oauth, "GET", me, issued["key"])[2]["binding_verified"] is True


def test_failed_rebind_keeps_previous_key_binding_and_pairing_code(oauth, store, world):
    audit = []
    store.audit_sink = audit.append
    first, second, service = world
    me = "/ragon/v1/users/me"
    old = pair(oauth, first, service)[2]["key"]
    recipient = call(oauth, "GET", me, second)[2]
    name = AccountsBindings.key_name("telegram", "42")
    ordinary = store.mint_key(recipient["username"], name)
    _, _, code = call(oauth, "POST", "/ragon/v1/bindings", second, {"chat_kind": "telegram"})
    fields = {"code": code["code"], "chat_kind": "telegram", "chat_identity": "42"}
    redeem = "/ragon/v1/bindings/redeem"
    audit.clear()
    assert call(oauth, "POST", redeem, service, fields)[0] == 400
    assert not any("event=revoke " in line for line in audit)
    assert call(oauth, "GET", me, old)[2]["binding_verified"] is True
    assert call(oauth, "GET", me, ordinary)[2]["binding_verified"] is False
    store.revoke_key(recipient["username"], name)
    previous = call(oauth, "GET", me, old)[2]
    audit.clear()
    status, _, issued = call(oauth, "POST", redeem, service, fields)
    assert f"user={previous['username']} event=revoke client=admin result=ok" in audit
    assert status == 200
    assert call(oauth, "GET", me, old)[0] == 401
    profile = call(oauth, "GET", me, issued["key"])[2]
    assert profile["binding_verified"] is True
    assert profile["user_id"] == recipient["user_id"]


def test_profile_denies_binding_revoked_after_caller_lookup(oauth, store, world, monkeypatch):
    first, _, service = world
    key = pair(oauth, first, service)[2]["key"]
    authenticate = store.verify_key

    def authenticate_then_revoke(credential, **options):
        user = authenticate(credential, **options)
        store.revoke_key(user["username"], user["key_name"])
        return user

    monkeypatch.setattr(store, "verify_key", authenticate_then_revoke)
    status, _, profile = call(oauth, "GET", "/ragon/v1/users/me", key)
    assert status == 200
    assert profile["binding_verified"] is False


def test_legacy_binding_unbind_requires_explicit_retirement_before_success(tmp_path):
    db_path = tmp_path / "legacy_unbind.db"
    pre = _CreationBaseAccounts(db_path)
    owner = pre.store.create_user("legacy-owner", "x")
    other = pre.store.create_user("legacy-other", "x")
    owner_key = pre.mint_key(owner["username"], "setup")
    other_key = pre.mint_key(other["username"], "setup")
    kind, identity = "signal", "legacy-unbind"
    name = AccountsBindings.key_name(kind, identity)
    legacy = pre.bind(owner, kind, identity)["key"]
    pre.close()

    audit = []
    store = AccountsStore(db_path, primary_name="box", audit_sink=audit.append)
    signer = AccountsJwt(tmp_path / "signing.pem", AccountsService.issuer("box"), "node-1", "box")
    oauth = AccountsOauth(store, signer)
    me = "/ragon/v1/users/me"
    binding_id = AccountsBindings.binding_id(kind, identity)

    assert store.verify_key(legacy)["user_id"] == owner["user_id"]
    assert call(oauth, "GET", me, legacy)[2]["binding_verified"] is False
    assert call(oauth, "DELETE", f"/ragon/v1/bindings/{binding_id}", other_key)[0] == 404
    assert store.verify_key(legacy)["user_id"] == owner["user_id"]

    # Unbind refuses while the unrecorded creation-base credential remains live.
    audit.clear()
    status, _, err = call(oauth, "DELETE", f"/ragon/v1/bindings/{binding_id}", owner_key)
    assert status == 409 and err["error"]["code"] == "binding_conflict"
    assert "revoke key" in err["error"]["message"] and audit == []
    assert store.verify_key(legacy)["user_id"] == owner["user_id"]
    assert len(call(oauth, "GET", "/ragon/v1/bindings", owner_key)[2]["bindings"]) == 1

    # Explicit retirement revokes the legacy bridge key, after which unbind succeeds.
    assert call(oauth, "DELETE", f"/ragon/v1/users/me/keys/{name}", owner_key)[0] == 200
    assert store.verify_key(legacy) is None
    assert call(oauth, "GET", me, legacy)[0] == 401
    assert audit == [f"user={owner['username']} event=revoke client=ragon result=ok"]

    audit.clear()
    assert call(oauth, "DELETE", f"/ragon/v1/bindings/{binding_id}", owner_key) == (
        200,
        {},
        {"deleted": True},
    )
    assert call(oauth, "GET", "/ragon/v1/bindings", owner_key)[2]["bindings"] == []
    assert audit == [f"user={owner['username']} event=unpair client={kind} result=ok"]


def test_legacy_binding_rebind_requires_explicit_retirement_with_rollback_safety(tmp_path):
    db_path = tmp_path / "legacy_rebind.db"
    pre = _CreationBaseAccounts(db_path)
    first = pre.store.create_user("legacy-first", "x")
    second = pre.store.create_user("legacy-second", "x")
    first_key = pre.mint_key(first["username"], "setup")
    second_key = pre.mint_key(second["username"], "setup")
    kind, identity = "telegram", "legacy-move"
    name = AccountsBindings.key_name(kind, identity)
    legacy = pre.bind(first, kind, identity)["key"]
    same_identity = "legacy-same"
    same_name = AccountsBindings.key_name(kind, same_identity)
    same_legacy = pre.bind(first, kind, same_identity)["key"]
    pre.close()

    audit = []
    store = AccountsStore(db_path, primary_name="box", audit_sink=audit.append)
    signer = AccountsJwt(tmp_path / "signing.pem", AccountsService.issuer("box"), "node-1", "box")
    oauth = AccountsOauth(store, signer)
    service = call(oauth, "POST", "/ragon/v1/nodes", fields={"node_id": NODE})[2]["key"]
    me, redeem = "/ragon/v1/users/me", "/ragon/v1/bindings/redeem"

    assert store.verify_key(legacy)["user_id"] == first["user_id"]
    _, _, code = new_code(oauth, second_key, kind)
    fields = {"code": code["code"], "chat_kind": kind, "chat_identity": identity}

    # Cross-account transfer refuses while first's legacy credential is still live.
    audit.clear()
    status, _, err = call(oauth, "POST", redeem, service, fields)
    assert status == 400 and "revoke key" in err["error"]["message"] and audit == []
    assert call(oauth, "GET", me, legacy)[2]["binding_verified"] is False
    assert (
        store.db.execute(
            "SELECT consumed FROM pairing_codes WHERE code = ?", (code["code"],)
        ).fetchone()["consumed"]
        == 0
    )

    # Explicit retirement of first's legacy key still rolls back on second's own name collision.
    assert call(oauth, "DELETE", f"/ragon/v1/users/me/keys/{name}", first_key)[0] == 200
    assert store.verify_key(legacy) is None and call(oauth, "GET", me, legacy)[0] == 401
    collision = store.mint_key(second["username"], name)
    audit.clear()
    assert call(oauth, "POST", redeem, service, fields)[0] == 400
    assert not any("event=revoke " in line for line in audit)
    assert call(oauth, "GET", me, collision)[2]["binding_verified"] is False

    store.revoke_key(second["username"], name)
    audit.clear()
    status, _, issued = call(oauth, "POST", redeem, service, fields)
    assert status == 200 and not any("event=revoke " in line for line in audit)
    profile = call(oauth, "GET", me, issued["key"])[2]
    assert (profile["user_id"], profile["binding_verified"]) == (second["user_id"], True)

    _, _, same_code = new_code(oauth, first_key, kind)
    same_fields = {"code": same_code["code"], "chat_kind": kind, "chat_identity": same_identity}
    assert call(oauth, "POST", redeem, service, same_fields)[0] == 400
    store.revoke_key(first["username"], same_name)
    assert store.verify_key(same_legacy) is None and call(oauth, "GET", me, same_legacy)[0] == 401
    reissued = call(oauth, "POST", redeem, service, same_fields)[2]["key"]
    assert call(oauth, "GET", me, reissued)[2]["binding_verified"] is True


def test_ordinary_same_name_keys_survive_unbind_and_cross_account_rebind(tmp_path):
    db_path = tmp_path / "ordinary_survive.db"
    pre = _CreationBaseAccounts(db_path)
    first = pre.store.create_user("ordinary-first", "pw-ordinary-1")
    second = pre.store.create_user("ordinary-second", "pw-ordinary-2")
    first_key = pre.mint_key(first["username"], "setup")
    second_key = pre.mint_key(second["username"], "setup")
    kind = "signal"
    resolved_chat, self_chat, admin_chat = "chat-resolved", "chat-self", "chat-admin"
    resolved_name = AccountsBindings.key_name(kind, resolved_chat)
    legacy = pre.bind(first, kind, resolved_chat)["key"]
    pre.close()

    store = AccountsStore(db_path, primary_name="box", audit_sink=lambda _l: None)
    signer = AccountsJwt(tmp_path / "signing.pem", AccountsService.issuer("box"), "node-1", "box")
    oauth = AccountsOauth(store, signer)
    service = call(oauth, "POST", "/ragon/v1/nodes", fields={"node_id": NODE})[2]["key"]
    me = "/ragon/v1/users/me"

    # 1. Post-provenance binding whose bridge key was revoked, then replaced by ordinary key.
    tracked_chat = "chat-tracked"
    tracked_name = AccountsBindings.key_name(kind, tracked_chat)
    pair(oauth, first_key, service, kind=kind, identity=tracked_chat)
    store.revoke_key(first["username"], tracked_name)
    tracked_ordinary = store.mint_key(first["username"], tracked_name)
    moved = pair(oauth, second_key, service, kind=kind, identity=tracked_chat)[2]["key"]
    assert store.verify_key(tracked_ordinary)["user_id"] == first["user_id"]
    assert call(oauth, "GET", me, tracked_ordinary)[2]["binding_verified"] is False
    assert call(oauth, "GET", me, moved)[2]["binding_verified"] is True

    # 2. Legacy binding whose key was explicitly revoked post-upgrade before ordinary key mint.
    store.revoke_key(first["username"], resolved_name)
    assert store.verify_key(legacy) is None
    resolved_ordinary = store.mint_key(first["username"], resolved_name)
    moved_legacy = pair(oauth, second_key, service, kind=kind, identity=resolved_chat)[2]["key"]
    assert store.verify_key(resolved_ordinary)["user_id"] == first["user_id"]
    assert call(oauth, "GET", me, resolved_ordinary)[2]["binding_verified"] is False
    assert call(oauth, "GET", me, moved_legacy)[2]["binding_verified"] is True

    # 3. User self-service key minted via /users/me/keys alongside an untracked binding row.
    self_name = AccountsBindings.key_name(kind, self_chat)
    _, _, minted = call(oauth, "POST", "/ragon/v1/users/me/keys", first_key, {"name": self_name})
    with store.db:
        store.db.execute(
            "INSERT INTO bindings VALUES (?, ?, ?, 1)", (kind, self_chat, first["user_id"])
        )
    self_id = AccountsBindings.binding_id(kind, self_chat)
    assert call(oauth, "DELETE", f"/ragon/v1/bindings/{self_id}", first_key)[0] == 200
    assert store.verify_key(minted["key"])["user_id"] == first["user_id"]
    assert call(oauth, "GET", me, minted["key"])[2]["binding_verified"] is False

    # 4. Scoped admin key sharing the display name alongside an untracked binding row.
    _, sid = store.open_session(first["username"], "app_EMoamEEZ73f0CkXaXp7hrann", "box")
    scoped = store.mint_admin_key(
        first["user_id"], sid, AccountsBindings.key_name(kind, admin_chat), 3600
    )
    with store.db:
        store.db.execute(
            "INSERT INTO bindings VALUES (?, ?, ?, 1)", (kind, admin_chat, first["user_id"])
        )
    admin_id = AccountsBindings.binding_id(kind, admin_chat)
    assert call(oauth, "DELETE", f"/ragon/v1/bindings/{admin_id}", first_key)[0] == 200
    assert store.verify_key(scoped, allow_admin=True)["user_id"] == first["user_id"]


def test_creation_base_expired_scoped_key_reuse_requires_retirement_before_success(tmp_path):
    """Expired scoped predecessor release requires explicit retirement before unbind or rebind succeeds."""
    db_path = tmp_path / "f1_expired_scoped.db"
    pre = _CreationBaseAccounts(db_path)
    first = pre.store.create_user("scoped-first", "pw-scoped-1")
    second = pre.store.create_user("scoped-second", "pw-scoped-2")
    pre.store.set_role(second["username"], "admin")
    first_key = pre.mint_key(first["username"], "setup")
    second_key = pre.mint_key(second["username"], "setup")

    _, sid = pre.store.open_session(first["username"], "app_EMoamEEZ73f0CkXaXp7hrann", "box")
    kind = "signal"
    unbind_chat, rebind_chat = "scoped-unbind", "scoped-rebind"
    for chat in (unbind_chat, rebind_chat):
        scoped_name = AccountsBindings.key_name(kind, chat)
        scoped = pre.store.mint_admin_key(first["user_id"], sid, scoped_name, 1)
        pre.store.db.execute(
            "UPDATE admin_key_expiry SET expires = ? WHERE key_hash = ?",
            (time.time() - 5, pre.store._hash(scoped)),
        )
        pre.store.db.commit()

    legacy_unbind = pre.bind(first, kind, unbind_chat)["key"]
    older_rebind = pre.bind(first, kind, rebind_chat)["key"]
    legacy_rebind = pre.bind(first, kind, rebind_chat)["key"]
    assert pre.store.verify_key(older_rebind) is None
    for chat, key in ((unbind_chat, legacy_unbind), (rebind_chat, legacy_rebind)):
        row = pre.store.db.execute(
            "SELECT b.created AS b_ts, k.created AS k_ts FROM bindings b JOIN keys k"
            " ON k.key_hash = ? WHERE b.chat_kind = ? AND b.chat_identity = ?",
            (pre.store._hash(key), kind, chat),
        ).fetchone()
        assert row["k_ts"] >= row["b_ts"]
    pre.close()

    audit = []
    store = AccountsStore(db_path, primary_name="box", audit_sink=audit.append)
    signer = AccountsJwt(tmp_path / "signing.pem", AccountsService.issuer("box"), "node-1", "box")
    oauth = AccountsOauth(store, signer)
    service = call(oauth, "POST", "/ragon/v1/nodes", fields={"node_id": NODE})[2]["key"]
    me, redeem = "/ragon/v1/users/me", "/ragon/v1/bindings/redeem"

    assert call(oauth, "GET", me, legacy_unbind)[2]["binding_verified"] is False
    audit.clear()
    unbind_id = AccountsBindings.binding_id(kind, unbind_chat)
    assert call(oauth, "DELETE", f"/ragon/v1/bindings/{unbind_id}", first_key)[0] == 409
    assert audit == [] and store.verify_key(legacy_unbind)["user_id"] == first["user_id"]
    assert (
        call(
            oauth,
            "DELETE",
            f"/ragon/v1/users/me/keys/{AccountsBindings.key_name(kind, unbind_chat)}",
            first_key,
        )[0]
        == 200
    )
    assert (
        store.verify_key(legacy_unbind) is None and call(oauth, "GET", me, legacy_unbind)[0] == 401
    )
    assert call(oauth, "DELETE", f"/ragon/v1/bindings/{unbind_id}", first_key)[0] == 200

    assert call(oauth, "GET", me, legacy_rebind)[2]["binding_verified"] is False
    _, _, code = new_code(oauth, second_key, kind)
    fields = {"code": code["code"], "chat_kind": kind, "chat_identity": rebind_chat}
    audit.clear()
    assert call(oauth, "POST", redeem, service, fields)[0] == 400
    assert audit == [] and store.verify_key(legacy_rebind)["user_id"] == first["user_id"]
    assert (
        store.db.execute(
            "SELECT consumed FROM pairing_codes WHERE code = ?", (code["code"],)
        ).fetchone()["consumed"]
        == 0
    )
    assert (
        call(
            oauth,
            "DELETE",
            f"/ragon/v1/users/me/keys/{AccountsBindings.key_name(kind, rebind_chat)}",
            first_key,
        )[0]
        == 200
    )
    assert (
        store.verify_key(legacy_rebind) is None and call(oauth, "GET", me, legacy_rebind)[0] == 401
    )
    status, _, moved = call(oauth, "POST", redeem, service, fields)
    assert status == 200
    profile = call(oauth, "GET", me, moved["key"])[2]
    assert (profile["user_id"], profile["role"], profile["binding_verified"]) == (
        second["user_id"],
        "admin",
        True,
    )


@pytest.mark.parametrize("transition", ["remove", "transfer"])
def test_older_unmarked_key_requires_explicit_rotation(oauth, store, world, transition):
    first_key, second_key, service = world
    me, bindings = "/ragon/v1/users/me", "/ragon/v1/bindings"
    owner = call(oauth, "GET", me, first_key)[2]
    recipient = call(oauth, "GET", me, second_key)[2]
    kind, chat = "signal", "legacy-chat"
    name = AccountsBindings.key_name(kind, chat)

    # Stored legacy state: the live digest predates the binding and has no issuance marker.
    with store.db:
        legacy = store._insert_key(store._row(owner["username"]), name, 1)
        store.db.execute("INSERT INTO bindings VALUES (?, ?, ?, 2)", (kind, chat, owner["user_id"]))
    original = call(oauth, "GET", bindings, first_key)[2]["bindings"]
    (binding,) = original
    _, _, code = new_code(oauth, second_key, kind)
    fields = {"code": code["code"], "chat_kind": kind, "chat_identity": chat}
    if transition == "transfer":
        request = ("POST", f"{bindings}/redeem", service, fields)
        refused = 400
    else:
        request = ("DELETE", f"{bindings}/{binding['id']}", first_key)
        refused = 409

    audit = []
    store.audit_sink = audit.append
    status, _, error = call(oauth, *request)
    assert status == refused and "revoke key" in error["error"]["message"]
    assert not any(line.endswith(" result=ok") for line in audit)
    assert call(oauth, "GET", bindings, first_key)[2]["bindings"] == original
    assert call(oauth, "GET", bindings, second_key)[2]["bindings"] == []
    assert store.verify_key(legacy)["user_id"] == owner["user_id"]
    assert call(oauth, "GET", me, legacy)[2]["binding_verified"] is False
    consumed = "SELECT consumed FROM pairing_codes WHERE code = ?"
    assert store.db.execute(consumed, (code["code"],)).fetchone()[0] == 0

    assert call(oauth, "DELETE", f"{me}/keys/{name}", first_key)[0] == 200
    assert store.verify_key(legacy) is None and call(oauth, "GET", me, legacy)[0] == 401
    _, _, rotated = call(oauth, "POST", f"{me}/keys", first_key, {"name": name})
    audit.clear()
    status, _, result = call(oauth, *request)
    assert status == 200
    assert not any("event=revoke " in line for line in audit)
    assert call(oauth, "GET", bindings, first_key)[2]["bindings"] == []
    profile = call(oauth, "GET", me, rotated["key"])[2]
    assert (profile["user_id"], profile["binding_verified"]) == (owner["user_id"], False)
    if transition == "transfer":
        profile = call(oauth, "GET", me, result["key"])[2]
        assert (profile["user_id"], profile["binding_verified"]) == (recipient["user_id"], True)
        assert call(oauth, *request)[0] == 400
    assert store.db.execute(consumed, (code["code"],)).fetchone()[0] == int(
        transition == "transfer"
    )


@pytest.mark.parametrize("transition", ["remove", "transfer"])
def test_other_binding_digest_survives_legacy_transition(oauth, store, world, transition):
    first_key, second_key, service = world
    me, bindings = "/ragon/v1/users/me", "/ragon/v1/bindings"
    owner_id = call(oauth, "GET", me, first_key)[2]["user_id"]
    kind, chat = "signal", "legacy-chat"
    other = pair(oauth, first_key, service, kind=kind, identity="tracked-chat")[2]
    # The display name also matches the legacy row. The tracked digest belongs to the other chat.
    with store.db:
        store.db.execute(
            "UPDATE keys SET key_name = ? WHERE key_hash = ?",
            (AccountsBindings.key_name(kind, chat), store._hash(other["key"])),
        )
        store.db.execute("INSERT INTO bindings VALUES (?, ?, ?, 1)", (kind, chat, owner_id))

    if transition == "remove":
        binding_id = AccountsBindings.binding_id(kind, chat)
        assert call(oauth, "DELETE", f"{bindings}/{binding_id}", first_key)[0] == 200
    else:
        assert pair(oauth, second_key, service, kind=kind, identity=chat)[0] == 200
    profile = call(oauth, "GET", me, other["key"])[2]
    assert (profile["user_id"], profile["binding_verified"]) == (owner_id, True)
    assert [b["id"] for b in call(oauth, "GET", bindings, first_key)[2]["bindings"]] == [
        other["id"]
    ]


def test_creation_base_ambiguous_post_binding_key_fails_closed_until_resolved(tmp_path):
    """Ambiguous pre-provenance post-binding re-mints fail closed with rollback and zero revoke audit."""
    db_path = tmp_path / "ambiguous_legacy.db"
    pre = _CreationBaseAccounts(db_path)
    first = pre.store.create_user("amb-first", "pw-amb-1")
    second = pre.store.create_user("amb-second", "pw-amb-2")
    pre.store.set_role(second["username"], "admin")
    first_key = pre.mint_key(first["username"], "setup")
    second_key = pre.mint_key(second["username"], "setup")

    kind = "telegram"
    unbind_chat, rebind_chat = "amb-unbind", "amb-rebind"
    amb_live = {}
    for chat in (unbind_chat, rebind_chat):
        name = AccountsBindings.key_name(kind, chat)
        pre.bind(first, kind, chat)
        pre.store.revoke_key(first["username"], name)
        amb_live[chat] = pre.mint_key(first["username"], name)
    pre.close()

    audit = []
    store = AccountsStore(db_path, primary_name="box", audit_sink=audit.append)
    signer = AccountsJwt(tmp_path / "signing.pem", AccountsService.issuer("box"), "node-1", "box")
    oauth = AccountsOauth(store, signer)
    service = call(oauth, "POST", "/ragon/v1/nodes", fields={"node_id": NODE})[2]["key"]
    me, redeem = "/ragon/v1/users/me", "/ragon/v1/bindings/redeem"

    audit.clear()
    unbind_id = AccountsBindings.binding_id(kind, unbind_chat)
    status, _, err = call(oauth, "DELETE", f"/ragon/v1/bindings/{unbind_id}", first_key)
    assert status == 409 and err["error"]["code"] == "binding_conflict"
    assert "revoke key" in err["error"]["message"] and audit == []
    assert store.verify_key(amb_live[unbind_chat])["user_id"] == first["user_id"]
    assert unbind_id in {
        b["id"] for b in call(oauth, "GET", "/ragon/v1/bindings", first_key)[2]["bindings"]
    }

    _, _, code = new_code(oauth, second_key, kind)
    fields = {"code": code["code"], "chat_kind": kind, "chat_identity": rebind_chat}
    audit.clear()
    status, _, err = call(oauth, "POST", redeem, service, fields)
    assert status == 400 and "revoke key" in err["error"]["message"] and audit == []
    assert store.verify_key(amb_live[rebind_chat])["user_id"] == first["user_id"]
    assert (
        store.db.execute(
            "SELECT consumed FROM pairing_codes WHERE code = ?", (code["code"],)
        ).fetchone()["consumed"]
        == 0
    )

    unbind_name = AccountsBindings.key_name(kind, unbind_chat)
    assert call(oauth, "DELETE", f"/ragon/v1/users/me/keys/{unbind_name}", first_key)[0] == 200
    assert call(oauth, "DELETE", f"/ragon/v1/bindings/{unbind_id}", first_key)[0] == 200
    assert store.verify_key(amb_live[unbind_chat]) is None

    rebind_name = AccountsBindings.key_name(kind, rebind_chat)
    assert call(oauth, "DELETE", f"/ragon/v1/users/me/keys/{rebind_name}", first_key)[0] == 200
    _, _, fresh_ord = call(
        oauth, "POST", "/ragon/v1/users/me/keys", first_key, {"name": rebind_name}
    )
    audit.clear()
    status, _, moved = call(oauth, "POST", redeem, service, fields)
    assert status == 200 and not any("event=revoke " in line for line in audit)
    assert store.verify_key(fresh_ord["key"])["user_id"] == first["user_id"]
    assert call(oauth, "GET", me, fresh_ord["key"])[2]["binding_verified"] is False
    assert call(oauth, "GET", me, moved["key"])[2]["binding_verified"] is True


def test_creation_base_unexpired_scoped_collision_then_remint_fails_closed(tmp_path):
    """A scoped key unexpired at binding creation never auto-classifies a later re-mint as a bridge key."""
    db_path = tmp_path / "ambiguous_scoped.db"
    pre = _CreationBaseAccounts(db_path)
    first = pre.store.create_user("amb-scoped-first", "pw-amb-1")
    first_key = pre.mint_key(first["username"], "setup")
    _, sid = pre.store.open_session(first["username"], "app_EMoamEEZ73f0CkXaXp7hrann", "box")

    kind, scoped_chat = "telegram", "amb-scoped"
    scoped_name = AccountsBindings.key_name(kind, scoped_chat)
    scoped_key = pre.store.mint_admin_key(first["user_id"], sid, scoped_name, 60)
    with pytest.raises(AccountsError, match="already has a key named"):
        pre.bind(first, kind, scoped_chat)
    b_created = pre.store.db.execute(
        "SELECT created FROM bindings WHERE chat_kind = ? AND chat_identity = ?",
        (kind, scoped_chat),
    ).fetchone()["created"]
    pre.store.db.execute(
        "UPDATE admin_key_expiry SET expires = ? WHERE key_hash = ?",
        (b_created + 0.00001, pre.store._hash(scoped_key)),
    )
    pre.store.db.commit()
    time.sleep(0.001)
    amb_key = pre.mint_key(first["username"], scoped_name)
    pre.close()

    audit = []
    store = AccountsStore(db_path, primary_name="box", audit_sink=audit.append)
    signer = AccountsJwt(tmp_path / "signing.pem", AccountsService.issuer("box"), "node-1", "box")
    oauth = AccountsOauth(store, signer)
    audit.clear()
    bid = AccountsBindings.binding_id(kind, scoped_chat)
    status, _, err = call(oauth, "DELETE", f"/ragon/v1/bindings/{bid}", first_key)
    assert status == 409 and err["error"]["code"] == "binding_conflict"
    assert "revoke key" in err["error"]["message"] and audit == []
    assert store.verify_key(amb_key)["user_id"] == first["user_id"]


CREATION_BASE_SHA = "e3c08132bd5227117b3eb684db846db3832b4e69"


def _cli_args(*argv: str) -> argparse.Namespace:
    parser = argparse.ArgumentParser()
    AccountsAdmin.add_parser(parser.add_subparsers(dest="node_command"))
    return parser.parse_args(["user", *argv])


def _run_on_creation_base_or_reconstructed(
    tmp_path: Path, script: str, db_path: Path, *, allow_exact: bool = True
) -> dict:
    """Runs `script` against exported creation-base e3c08132 code when in a full git checkout."""
    repo_root = Path(__file__).resolve().parents[1]
    has_commit = subprocess.run(
        ["git", "-C", str(repo_root), "cat-file", "-e", f"{CREATION_BASE_SHA}^{{commit}}"],
        capture_output=True,
        check=False,
    )
    out_json = tmp_path / f"{db_path.stem}.seed.json"
    base_dir = tmp_path / f"{db_path.stem}_creation_base"
    base_dir.mkdir(parents=True, exist_ok=True)
    if allow_exact and has_commit.returncode == 0:
        archive = subprocess.run(
            [
                "git",
                "-C",
                str(repo_root),
                "archive",
                CREATION_BASE_SHA,
                "dreamference",
            ],
            capture_output=True,
            check=True,
        ).stdout
        with tarfile.open(fileobj=BytesIO(archive)) as tf:
            tf.extractall(base_dir, filter="data")
        env = {
            **os.environ,
            "HOME": str(tmp_path),
            "PYTHONPATH": str(base_dir),
            "PYTHONDONTWRITEBYTECODE": "1",
        }
        subprocess.run(
            [sys.executable, "-B", "-c", script, str(base_dir), str(db_path), str(out_json), "1"],
            check=True,
            cwd=str(base_dir),
            env=env,
        )
    else:
        env = {
            **os.environ,
            "HOME": str(tmp_path),
            "PYTHONPATH": str(repo_root),
            "PYTHONDONTWRITEBYTECODE": "1",
        }
        subprocess.run(
            [sys.executable, "-B", "-c", script, str(repo_root), str(db_path), str(out_json), "0"],
            check=True,
            cwd=str(tmp_path),
            env=env,
        )
    return json.loads(out_json.read_text(encoding="utf-8"))


def _verify_refusal_and_resolution(
    oauth: AccountsOauth,
    audit: list[str],
    capsys,
    seeded: dict,
    service: str,
    chats: tuple[str, str],
) -> None:
    store = oauth.store
    first, second = seeded["first"], seeded["second"]
    first_key, second_key = seeded["first_key"], seeded["second_key"]
    unbind_chat, rebind_chat = chats
    ord_u, ord_r = seeded["cases"][unbind_chat], seeded["cases"][rebind_chat]
    kind = "signal"
    me, redeem = "/ragon/v1/users/me", "/ragon/v1/bindings/redeem"
    unbind_id = AccountsBindings.binding_id(kind, unbind_chat)
    unbind_name = AccountsBindings.key_name(kind, unbind_chat)
    rebind_name = AccountsBindings.key_name(kind, rebind_chat)

    audit.clear()
    status, _, err = call(oauth, "DELETE", f"/ragon/v1/bindings/{unbind_id}", first_key)
    assert status == 409 and err["error"]["code"] == "binding_conflict"
    assert "revoke key" in err["error"]["message"] and audit == []
    assert AccountsAdmin.run(_cli_args("unbind", first["username"], kind, unbind_chat), store) == 1
    capsys.readouterr()
    assert audit == [] and store.verify_key(ord_u)["user_id"] == first["user_id"]
    assert call(oauth, "GET", me, ord_u)[2]["binding_verified"] is False
    assert unbind_id in {
        b["id"] for b in call(oauth, "GET", "/ragon/v1/bindings", first_key)[2]["bindings"]
    }

    _, _, code = new_code(oauth, second_key, kind)
    fields = {"code": code["code"], "chat_kind": kind, "chat_identity": rebind_chat}
    audit.clear()
    status, _, err = call(oauth, "POST", redeem, service, fields)
    assert status == 400 and "revoke key" in err["error"]["message"] and audit == []
    assert AccountsAdmin.run(_cli_args("bind", second["username"], kind, rebind_chat), store) == 1
    capsys.readouterr()
    assert audit == [] and store.verify_key(ord_r)["user_id"] == first["user_id"]
    assert call(oauth, "GET", me, ord_r)[2]["binding_verified"] is False
    assert (
        store.db.execute(
            "SELECT consumed FROM pairing_codes WHERE code = ?", (code["code"],)
        ).fetchone()["consumed"]
        == 0
    )

    assert call(oauth, "DELETE", f"/ragon/v1/users/me/keys/{unbind_name}", first_key)[0] == 200
    _, _, rotated_u = call(
        oauth, "POST", "/ragon/v1/users/me/keys", first_key, {"name": unbind_name}
    )
    audit.clear()
    assert call(oauth, "DELETE", f"/ragon/v1/bindings/{unbind_id}", first_key)[0] == 200
    assert not any("event=revoke " in line for line in audit)
    assert call(oauth, "GET", me, rotated_u["key"])[2]["binding_verified"] is False

    assert call(oauth, "DELETE", f"/ragon/v1/users/me/keys/{rebind_name}", first_key)[0] == 200
    _, _, rotated_r = call(
        oauth, "POST", "/ragon/v1/users/me/keys", first_key, {"name": rebind_name}
    )
    audit.clear()
    status, _, moved = call(oauth, "POST", redeem, service, fields)
    assert status == 200 and not any("event=revoke " in line for line in audit)
    assert call(oauth, "GET", me, rotated_r["key"])[2]["binding_verified"] is False
    moved_profile = call(oauth, "GET", me, moved["key"])[2]
    assert (moved_profile["user_id"], moved_profile["binding_verified"]) == (
        second["user_id"],
        True,
    )


@pytest.mark.parametrize("allow_exact", [True, False], ids=["exact", "reconstructed"])
def test_creation_base_interrupted_and_gap_ordinary_mints_fail_closed(
    tmp_path, capsys, allow_exact
):
    """Interrupted creation-base bind() and gap ordinary mints never revoke ordinary credentials."""
    db_path = tmp_path / "interrupted_and_gap.db"
    seed_script = """
import json, sys, time
from pathlib import Path
from dreamference.accounts import AccountsBindings, AccountsError, AccountsJwt, AccountsOauth, AccountsStore
from dreamference.accounts.accounts_service import AccountsService

root, db_path, out_json, exact_base = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3]), sys.argv[4] == "1"
if exact_base:
    assert Path(sys.modules[AccountsStore.__module__].__file__).resolve().is_relative_to(root / "dreamference")
    assert Path(sys.modules[AccountsBindings.__module__].__file__).resolve().is_relative_to(root / "dreamference")

def drop_provenance(target_store):
    if not exact_base:
        target_store.db.executescript(
            "DROP TRIGGER IF EXISTS forget_deleted_binding;"
            "DROP TRIGGER IF EXISTS forget_updated_binding;"
            "DROP TRIGGER IF EXISTS revoke_binding_credential;"
            "DROP TRIGGER IF EXISTS delete_non_binding_key;"
            "DROP TABLE IF EXISTS binding_credentials;"
            "DROP TABLE IF EXISTS non_binding_keys;"
        )

store = AccountsStore(db_path, primary_name="box", audit_sink=lambda _: None)
drop_provenance(store)

def raw_mint(target_store, username, key_name):
    if exact_base:
        return target_store.mint_key(username, key_name)
    row = target_store._row(username)
    with target_store.db:
        return target_store._insert_key(row, key_name, time.time())

def raw_bind(user, kind, identity, mint_fn):
    if exact_base:
        bindings = AccountsBindings(store)
        orig = store.mint_key
        store.mint_key = mint_fn
        try:
            return bindings.bind(user, kind, identity)
        finally:
            store.mint_key = orig
    store.db.execute(
        "INSERT INTO bindings (chat_kind, chat_identity, user_id, created) VALUES (?, ?, ?, ?)"
        " ON CONFLICT(chat_kind, chat_identity) DO UPDATE SET user_id = excluded.user_id,"
        " created = excluded.created",
        (kind, identity, user["user_id"], time.time()),
    )
    store.db.commit()
    mint_fn(user["username"], AccountsBindings.key_name(kind, identity))

first = store.create_user("int-first", "pw-int-1")
second = store.create_user("int-second", "pw-int-2")
store.set_role(second["username"], "admin")
first_key = raw_mint(store, first["username"], "setup")
second_key = raw_mint(store, second["username"], "setup")
_, sid = store.open_session(first["username"], "app_EMoamEEZ73f0CkXaXp7hrann", "box")

kind = "signal"
seeded = {"first": first, "second": second, "first_key": first_key, "second_key": second_key, "cases": {}}

def crash_after_commit(_u, _n, client="admin"):
    raise RuntimeError("interrupted_after_bindings_commit")

# (a) Interrupted creation-base bind() followed later by ordinary mint_key (CLI and HTTP).
signer = AccountsJwt(db_path.parent / "base_k.pem", AccountsService.issuer("box"), "node-1", "box")
for idx, chat in enumerate(("int-unbind", "int-rebind")):
    try:
        raw_bind(first, kind, chat, crash_after_commit)
    except RuntimeError:
        pass
    name = AccountsBindings.key_name(kind, chat)
    if exact_base and idx == 1:
        base_oauth = AccountsOauth(store, signer)
        status, _, body = base_oauth.handle(
            "POST",
            "/ragon/v1/users/me/keys",
            {"authorization": f"Bearer {first_key}", "content-type": "application/json"},
            json.dumps({"name": name}).encode(),
        )
        assert status == 200
        seeded["cases"][chat] = body["key"]
    else:
        seeded["cases"][chat] = raw_mint(store, first["username"], name)

# (b) Interrupted creation-base bind() where the subsequent ordinary mint releases an expired scoped predecessor.
for chat in ("int-exp-unbind", "int-exp-rebind"):
    name = AccountsBindings.key_name(kind, chat)
    scoped = store.mint_admin_key(first["user_id"], sid, name, 1)
    store.db.execute(
        "UPDATE admin_key_expiry SET expires = ? WHERE key_hash = ?",
        (time.time() - 5, store._hash(scoped)),
    )
    store.db.commit()
    try:
        raw_bind(first, kind, chat, crash_after_commit)
    except RuntimeError:
        pass
    seeded["cases"][chat] = raw_mint(store, first["username"], name)

# (c) Concurrent ordinary mint committing in the gap before bind()'s mint_key hits live-name uniqueness.
peer_store = AccountsStore(db_path, primary_name="box", audit_sink=lambda _: None)
drop_provenance(peer_store)
for chat in ("gap-unbind", "gap-rebind"):
    name = AccountsBindings.key_name(kind, chat)
    holder = {}
    orig_store_mint = store.mint_key
    def race_mint(username, key_name="default", client="admin"):
        holder["key"] = raw_mint(peer_store, username, key_name)
        if exact_base:
            return orig_store_mint(username, key_name, client=client)
        return raw_mint(store, username, key_name)
    try:
        raw_bind(first, kind, chat, race_mint)
    except AccountsError:
        pass
    else:
        raise AssertionError("expected live-name collision")
    seeded["cases"][chat] = holder["key"]
peer_store.db.close()

tables = {r[0] for r in store.db.execute("SELECT name FROM sqlite_master WHERE type = 'table'").fetchall()}
assert "binding_credentials" not in tables and "non_binding_keys" not in tables
store.db.close()
out_json.write_text(json.dumps(seeded))
"""
    seeded = _run_on_creation_base_or_reconstructed(
        tmp_path, seed_script, db_path, allow_exact=allow_exact
    )

    audit: list[str] = []
    store = AccountsStore(db_path, primary_name="box", audit_sink=audit.append)
    signer = AccountsJwt(tmp_path / "signing.pem", AccountsService.issuer("box"), "node-1", "box")
    oauth = AccountsOauth(store, signer)
    service = call(oauth, "POST", "/ragon/v1/nodes", fields={"node_id": NODE})[2]["key"]

    for chats in (
        ("int-unbind", "int-rebind"),
        ("int-exp-unbind", "int-exp-rebind"),
        ("gap-unbind", "gap-rebind"),
    ):
        _verify_refusal_and_resolution(oauth, audit, capsys, seeded, service, chats)


# The state of a role lost in the very second in which its chat was bound.
SAME_SECOND_SEED = """
import json, math, sys, time
from pathlib import Path
from dreamference.accounts import AccountsBindings, AccountsError, AccountsStore

root, db_path, out_json, exact_base = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3]), sys.argv[4] == "1"
store = AccountsStore(db_path, primary_name="box", audit_sink=lambda _: None)
if not exact_base:
    store.db.executescript(
        "DROP TRIGGER IF EXISTS forget_deleted_binding;"
        "DROP TRIGGER IF EXISTS forget_updated_binding;"
        "DROP TRIGGER IF EXISTS revoke_binding_credential;"
        "DROP TRIGGER IF EXISTS delete_non_binding_key;"
        "DROP TABLE IF EXISTS binding_credentials;"
        "DROP TABLE IF EXISTS non_binding_keys;"
    )

def raw_mint(username, key_name):
    if exact_base:
        return store.mint_key(username, key_name)
    row = store._row(username)
    with store.db:
        return store._insert_key(row, key_name, time.time())

def collide_bind(user, kind, identity):
    if exact_base:
        return AccountsBindings(store).bind(user, kind, identity)
    store.db.execute(
        "INSERT INTO bindings (chat_kind, chat_identity, user_id, created) VALUES (?, ?, ?, ?)"
        " ON CONFLICT(chat_kind, chat_identity) DO UPDATE SET user_id = excluded.user_id,"
        " created = excluded.created",
        (kind, identity, user["user_id"], time.time()),
    )
    store.db.commit()
    raw_mint(user["username"], AccountsBindings.key_name(kind, identity))

anchor = store.create_user("role-anchor", "pw-anchor")
first = store.create_user("role-first", "pw-first")
second = store.create_user("role-second", "pw-second")
store.set_role(first["username"], "admin")
store.set_role(second["username"], "admin")
first_key = raw_mint(first["username"], "setup")
second_key = raw_mint(second["username"], "setup")

kind = "telegram"
ordinary_keys = {}
for target in ("role-unbind", "role-rebind"):
    for attempt in range(5):
        chat = target if attempt == 0 else f"{target}-{attempt}"
        name = AccountsBindings.key_name(kind, chat)
        store.set_role(first["username"], "admin")
        _, sid = store.open_session(first["username"], "app_EMoamEEZ73f0CkXaXp7hrann", "box")
        scoped = store.mint_admin_key(first["user_id"], sid, name, 60)
        while True:
            frac = time.time() % 1.0
            if 0.02 <= frac <= 0.55:
                break
            time.sleep(0.01)
        try:
            collide_bind(first, kind, chat)
        except AccountsError:
            pass
        else:
            raise AssertionError("expected live scoped collision")
        store.set_role(first["username"], "user")
        b_created = store.db.execute(
            "SELECT created FROM bindings WHERE chat_kind = ? AND chat_identity = ?", (kind, chat)
        ).fetchone()["created"]
        revoked = store.db.execute(
            "SELECT revoked FROM keys WHERE key_hash = ?", (store._hash(scoped),)
        ).fetchone()["revoked"]
        if revoked == math.floor(b_created) and revoked < b_created:
            store.set_role(first["username"], "admin")
            minted_key = raw_mint(first["username"], name)
            if target == "role-rebind":
                # Also exercise whole-second revocation ambiguity when a skewed clock stamps
                # k.created between floor(b_created) and fractional b_created.
                store.db.execute(
                    "UPDATE keys SET created = ? WHERE key_hash = ?",
                    ((revoked + b_created) / 2.0, store._hash(minted_key)),
                )
                store.db.commit()
            ordinary_keys[target] = (chat, minted_key)
            break
    else:
        raise RuntimeError(f"could not hit same-second window for {target}")

tables = {r[0] for r in store.db.execute("SELECT name FROM sqlite_master WHERE type = 'table'").fetchall()}
assert "binding_credentials" not in tables and "non_binding_keys" not in tables
store.db.close()
out_json.write_text(json.dumps({
    "first": first,
    "second": second,
    "first_key": first_key,
    "second_key": second_key,
    "unbind": ordinary_keys["role-unbind"],
    "rebind": ordinary_keys["role-rebind"],
}))
"""

# A machine that needs more than a second to take the role away (tracker #2602).
BUSY_MACHINE = """
import time
from dreamference.accounts import AccountsStore
quick = AccountsStore.set_role
def slow(self, name, role):
    if role == "user":
        time.sleep(1.0)
    return quick(self, name, role)
AccountsStore.set_role = slow
"""


@pytest.mark.parametrize(
    ("allow_exact", "machine"),
    [(True, ""), (False, ""), (False, BUSY_MACHINE)],
    ids=["exact", "reconstructed", "busy-machine"],
)
def test_creation_base_same_second_role_loss_revocation_fails_closed(
    tmp_path, capsys, allow_exact, machine
):
    """Whole-second role-loss revocation in the binding's creation second fails closed."""
    db_path = tmp_path / "role_loss_same_second.db"
    seeded = _run_on_creation_base_or_reconstructed(
        tmp_path, machine + SAME_SECOND_SEED, db_path, allow_exact=allow_exact
    )
    first, second = seeded["first"], seeded["second"]
    first_key, second_key = seeded["first_key"], seeded["second_key"]
    unbind_chat, unbind_ord = seeded["unbind"]
    rebind_chat, rebind_ord = seeded["rebind"]
    kind = "telegram"

    audit: list[str] = []
    store = AccountsStore(db_path, primary_name="box", audit_sink=audit.append)
    signer = AccountsJwt(tmp_path / "signing.pem", AccountsService.issuer("box"), "node-1", "box")
    oauth = AccountsOauth(store, signer)
    service = call(oauth, "POST", "/ragon/v1/nodes", fields={"node_id": NODE})[2]["key"]
    me, redeem = "/ragon/v1/users/me", "/ragon/v1/bindings/redeem"

    unbind_id = AccountsBindings.binding_id(kind, unbind_chat)
    audit.clear()
    status, _, err = call(oauth, "DELETE", f"/ragon/v1/bindings/{unbind_id}", first_key)
    assert status == 409 and err["error"]["code"] == "binding_conflict"
    assert "revoke key" in err["error"]["message"] and audit == []
    assert AccountsAdmin.run(_cli_args("unbind", first["username"], kind, unbind_chat), store) == 1
    capsys.readouterr()
    assert audit == []
    assert store.verify_key(unbind_ord)["user_id"] == first["user_id"]
    profile_u = call(oauth, "GET", me, unbind_ord)[2]
    assert (profile_u["user_id"], profile_u["role"], profile_u["binding_verified"]) == (
        first["user_id"],
        "admin",
        False,
    )

    _, _, code = new_code(oauth, second_key, kind)
    fields = {"code": code["code"], "chat_kind": kind, "chat_identity": rebind_chat}
    audit.clear()
    status, _, err = call(oauth, "POST", redeem, service, fields)
    assert status == 400 and "revoke key" in err["error"]["message"] and audit == []
    assert AccountsAdmin.run(_cli_args("bind", second["username"], kind, rebind_chat), store) == 1
    capsys.readouterr()
    assert audit == []
    assert store.verify_key(rebind_ord)["user_id"] == first["user_id"]
    profile_r = call(oauth, "GET", me, rebind_ord)[2]
    assert (profile_r["user_id"], profile_r["role"], profile_r["binding_verified"]) == (
        first["user_id"],
        "admin",
        False,
    )
    assert (
        store.db.execute(
            "SELECT consumed FROM pairing_codes WHERE code = ?", (code["code"],)
        ).fetchone()["consumed"]
        == 0
    )

    unbind_name = AccountsBindings.key_name(kind, unbind_chat)
    rebind_name = AccountsBindings.key_name(kind, rebind_chat)
    assert call(oauth, "DELETE", f"/ragon/v1/users/me/keys/{unbind_name}", first_key)[0] == 200
    assert call(oauth, "DELETE", f"/ragon/v1/bindings/{unbind_id}", first_key)[0] == 200
    assert call(oauth, "DELETE", f"/ragon/v1/users/me/keys/{rebind_name}", first_key)[0] == 200
    _, _, fresh_ord = call(
        oauth, "POST", "/ragon/v1/users/me/keys", first_key, {"name": rebind_name}
    )
    audit.clear()
    status, _, moved = call(oauth, "POST", redeem, service, fields)
    assert status == 200 and not any("event=revoke " in line for line in audit)
    assert store.verify_key(fresh_ord["key"])["user_id"] == first["user_id"]
    assert call(oauth, "GET", me, fresh_ord["key"])[2]["binding_verified"] is False
    assert call(oauth, "GET", me, moved["key"])[2]["binding_verified"] is True
