"""Pairing codes, bindings and node registration (AUTH §5.6, §9, §14.1)."""

import json
import time
import urllib.parse

import pytest

from dreamference.accounts import AccountsBindings, AccountsJwt, AccountsOauth, AccountsStore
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


def pair(oauth, alice, service, kind="telegram", identity="42"):
    _, _, made = call(oauth, "POST", "/ragon/v1/bindings", alice, {"chat_kind": kind})
    return call(
        oauth,
        "POST",
        "/ragon/v1/bindings/redeem",
        service,
        {"code": made["code"], "chat_kind": kind, "chat_identity": identity},
    )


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


def test_preexisting_binding_requires_reissue(store, tmp_path):
    owner = store.create_user("test-recipient", "")
    kind, identity = "signal", "fixture-chat"
    name = AccountsBindings.key_name(kind, identity)
    legacy = store.mint_key(owner["username"], name)
    store.db.execute("INSERT INTO bindings VALUES (?, ?, ?, 1)", (kind, identity, owner["user_id"]))
    store.db.commit()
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


def test_legacy_binding_unbind_retires_credential_and_audits_revoke(store, tmp_path):
    audit = []
    store.audit_sink = audit.append
    owner = store.create_user("legacy-owner", "")
    other = store.create_user("legacy-other", "")
    owner_key = store.mint_key(owner["username"], "setup")
    other_key = store.mint_key(other["username"], "setup")
    kind, identity = "signal", "legacy-unbind"
    name = AccountsBindings.key_name(kind, identity)
    legacy = store.mint_key(owner["username"], name)
    store.db.execute("INSERT INTO bindings VALUES (?, ?, ?, 1)", (kind, identity, owner["user_id"]))
    store.db.commit()

    signer = AccountsJwt(tmp_path / "signing.pem", AccountsService.issuer("box"), "node-1", "box")
    oauth = AccountsOauth(store, signer)
    me = "/ragon/v1/users/me"
    binding_id = AccountsBindings.binding_id(kind, identity)

    assert store.verify_key(legacy)["user_id"] == owner["user_id"]
    assert call(oauth, "GET", me, legacy)[2]["binding_verified"] is False
    assert call(oauth, "DELETE", f"/ragon/v1/bindings/{binding_id}", other_key)[0] == 404
    assert store.verify_key(legacy)["user_id"] == owner["user_id"]

    audit.clear()
    assert call(oauth, "DELETE", f"/ragon/v1/bindings/{binding_id}", owner_key) == (
        200,
        {},
        {"deleted": True},
    )
    assert call(oauth, "GET", "/ragon/v1/bindings", owner_key)[2]["bindings"] == []
    assert store.verify_key(legacy) is None
    assert call(oauth, "GET", me, legacy)[0] == 401
    assert audit == [
        f"user={owner['username']} event=revoke client=admin result=ok",
        f"user={owner['username']} event=unpair client={kind} result=ok",
    ]


def test_legacy_binding_rebind_retires_old_credential_with_rollback_safety(store, tmp_path):
    audit = []
    store.audit_sink = audit.append
    first = store.create_user("legacy-first", "")
    second = store.create_user("legacy-second", "")
    first_key = store.mint_key(first["username"], "setup")
    second_key = store.mint_key(second["username"], "setup")
    kind, identity = "telegram", "legacy-move"
    name = AccountsBindings.key_name(kind, identity)
    legacy = store.mint_key(first["username"], name)
    same_identity = "legacy-same"
    same_legacy = store.mint_key(first["username"], AccountsBindings.key_name(kind, same_identity))
    store.db.execute("INSERT INTO bindings VALUES (?, ?, ?, 1)", (kind, identity, first["user_id"]))
    store.db.execute(
        "INSERT INTO bindings VALUES (?, ?, ?, 1)", (kind, same_identity, first["user_id"])
    )
    store.db.commit()

    signer = AccountsJwt(tmp_path / "signing.pem", AccountsService.issuer("box"), "node-1", "box")
    oauth = AccountsOauth(store, signer)
    service = call(oauth, "POST", "/ragon/v1/nodes", fields={"node_id": NODE})[2]["key"]
    me = "/ragon/v1/users/me"
    redeem = "/ragon/v1/bindings/redeem"

    assert store.verify_key(legacy)["user_id"] == first["user_id"]
    collision = store.mint_key(second["username"], name)
    _, _, code = call(oauth, "POST", "/ragon/v1/bindings", second_key, {"chat_kind": kind})
    fields = {"code": code["code"], "chat_kind": kind, "chat_identity": identity}

    audit.clear()
    assert call(oauth, "POST", redeem, service, fields)[0] == 400
    assert not any("event=revoke " in line for line in audit)
    assert store.verify_key(legacy)["user_id"] == first["user_id"]
    assert call(oauth, "GET", me, legacy)[2]["binding_verified"] is False
    assert call(oauth, "GET", me, collision)[2]["binding_verified"] is False

    store.revoke_key(second["username"], name)
    audit.clear()
    status, _, issued = call(oauth, "POST", redeem, service, fields)
    assert status == 200
    assert f"user={first['username']} event=revoke client=admin result=ok" in audit
    assert store.verify_key(legacy) is None
    assert call(oauth, "GET", me, legacy)[0] == 401
    profile = call(oauth, "GET", me, issued["key"])[2]
    assert (profile["user_id"], profile["binding_verified"]) == (second["user_id"], True)

    reissued = pair(oauth, first_key, service, kind=kind, identity=same_identity)[2]["key"]
    assert store.verify_key(same_legacy) is None
    assert call(oauth, "GET", me, same_legacy)[0] == 401
    assert call(oauth, "GET", me, reissued)[2]["binding_verified"] is True


def test_ordinary_same_name_keys_survive_unbind_and_cross_account_rebind(store, tmp_path):
    first = store.create_user("ordinary-first", "pw-ordinary-1")
    second = store.create_user("ordinary-second", "pw-ordinary-2")
    first_key = store.mint_key(first["username"], "setup")
    second_key = store.mint_key(second["username"], "setup")
    kind = "signal"
    resolved_chat, self_chat, admin_chat = "chat-resolved", "chat-self", "chat-admin"
    resolved_name = AccountsBindings.key_name(kind, resolved_chat)
    legacy = store.mint_key(first["username"], resolved_name)
    store.db.execute(
        "INSERT INTO bindings VALUES (?, ?, ?, 1)", (kind, resolved_chat, first["user_id"])
    )
    store.db.commit()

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

    # 2. Legacy binding whose key was explicitly revoked before ordinary same-name key mint.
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
