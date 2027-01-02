"""The accounts store: rules, hashing, roles, tokens, keys and the audit lines."""

import hashlib
import json
import secrets
import sqlite3
import stat
import time
from contextlib import closing

import pytest

from dreamference.accounts import AccountsError, AccountsStore
from dreamference.config.ports import ACCOUNTS_PORT


def empty_password_account(store, name):
    """An account as an older node made it, with the empty password (now refused at creation)."""
    user = store.create_user(name, secrets.token_urlsafe(12))
    blank_password(store, name)
    return user


def blank_password(store, name):
    """Gives an existing account the empty password, as an older node left it."""
    store.db.execute(
        "UPDATE people SET password_hash = ?, must_change = 0 WHERE username_lower = ?",
        (store._hasher.hash(""), name.lower()),
    )
    store.db.commit()


@pytest.fixture
def lines():
    return []


@pytest.fixture
def store(tmp_path, lines):
    return AccountsStore(
        tmp_path / "state" / "accounts.db", primary_name="box", audit_sink=lines.append
    )


def test_accounts_port_is_18100():
    assert ACCOUNTS_PORT == 18100


def test_read_only_active_lookup_never_initializes_a_missing_store(store, tmp_path):
    missing = tmp_path / "missing.db"
    with pytest.raises(sqlite3.OperationalError):
        AccountsStore.read_active_user(missing, "missing")
    assert not missing.exists()
    store.create_user("owner", "x")
    user = store.create_user("operator", "x")
    assert AccountsStore.read_active_user(store.path, user["user_id"]) == user
    store.remove_user("operator")
    assert AccountsStore.read_active_user(store.path, user["user_id"]) is None


def test_accounts_store_file_is_mode_0600(store):
    import os

    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(store.path)
    else:
        assert stat.S_IMODE(store.path.stat().st_mode) == 0o600


@pytest.mark.parametrize("name", ["", "a" * 33, "has space", "ü", "a/b"])
def test_accounts_store_rejects_bad_usernames(store, name):
    with pytest.raises(AccountsError):
        store.create_user(name, "x")


def test_accounts_store_username_unique_ignoring_case(store):
    store.create_user("Alice", "x")
    with pytest.raises(AccountsError):
        store.create_user("alice", "y")
    assert store.verify_password("ALICE", "x")["username"] == "Alice"


def test_accounts_store_password_length_and_empty_password(store):
    with pytest.raises(AccountsError, match="empty"):
        store.create_user("e", "")
    store.create_user("e", "x")
    with pytest.raises(AccountsError, match="empty"):
        store.set_password("e", "")
    assert store.verify_password("e", "x") is not None
    assert store.verify_password("e", "") is None
    with pytest.raises(AccountsError):
        store.create_user("long", "p" * 257)
    store.create_user("max", "p" * 256)
    assert store.verify_password("max", "p" * 256)


def test_accounts_store_hash_is_argon2id(store):
    store.create_user("a", "secret")
    assert (
        store.db.execute("SELECT password_hash FROM users").fetchone()[0].startswith("$argon2id$")
    )


def test_accounts_store_first_non_service_account_is_admin(store):
    service = store.ensure_service_account("12345678-aaaa-bbbb-cccc-dddddddddddd")
    assert service["username"] == "ragon-node-12345678" and service["role"] == "user"
    assert store.create_user("first", "x")["role"] == "admin"
    assert store.create_user("second", "x")["role"] == "user"
    assert (
        store.ensure_service_account("12345678-aaaa-bbbb-cccc-dddddddddddd")["user_id"]
        == service["user_id"]
    )


def test_accounts_store_service_account_refused_at_password_grant(store):
    store.ensure_service_account("abcdef01-0000-0000-0000-000000000000")
    pw = store.db.execute("SELECT 1 FROM users WHERE service = 1").fetchone()
    assert pw and store.verify_password("ragon-node-abcdef01", "") is None


def test_accounts_store_last_admin_cannot_be_demoted_or_removed(store):
    store.create_user("root", "x")
    with pytest.raises(AccountsError, match=r"^root is the last admin of box\.$"):
        store.set_role("root", "user")
    with pytest.raises(AccountsError, match=r"^root is the last admin of box\.$"):
        store.remove_user("root")
    store.create_user("two", "x")
    store.set_role("two", "admin")
    store.set_role("root", "user")


def test_accounts_store_reset_sets_must_change_and_revokes_tokens(store):
    store.create_user("u", "old")
    token = store.issue_refresh_token("u", "cli", "m")
    assert store.refresh_token_valid(token)
    one_time = store.reset_password("u")
    assert not store.refresh_token_valid(token)
    assert store.verify_password("u", "old") is None
    assert store.verify_password("u", one_time)["must_change"] is True
    store.set_password("u", "new")
    assert store.verify_password("u", "new")["must_change"] is False


def test_accounts_store_remove_revokes_everything(store):
    store.create_user("root", "x")
    store.create_user("u", "p")
    token = store.issue_refresh_token("u", "cli", "m")
    key = store.mint_key("u")
    store.remove_user("u")
    assert not store.refresh_token_valid(token)
    assert store.verify_key(key) is None
    store.create_user("u", "again")


def test_accounts_store_keys_are_hashed_and_revocable_by_name(store):
    store.create_user("u", "x")
    key = store.mint_key("u", "ci")
    assert key.startswith("sk-ragon-")
    assert (
        store.db.execute("SELECT COUNT(*) FROM keys WHERE key_hash = ?", (key,)).fetchone()[0] == 0
    )
    assert store.db.execute("SELECT key_hash FROM keys").fetchone()[0] == store._hash(key)
    assert store.verify_key(key)["username"] == "u"
    with pytest.raises(AccountsError):
        store.mint_key("u", "ci")
    store.revoke_key("u", "ci")
    assert store.verify_key(key) is None


def test_regular_key_inventory_has_only_live_regular_key_metadata(store):
    root = store.create_user("root", "x")
    member = store.create_user("member", "x")
    store.create_user("removed", "x")
    root_key = store.mint_key("root", "work")
    member_key = store.mint_key("member", "work")
    store.mint_key("member", "old")
    store.revoke_key("member", "old")
    store.mint_key("removed", "work")
    store.remove_user("removed")
    store.issue_refresh_token("root", "web", "browser")
    session_id = store.sessions(root["user_id"])[0]["id"]
    scoped_key = store.mint_admin_key(root["user_id"], session_id, "admin", 3600)
    assert store.verify_key(root_key)["user_id"] == root["user_id"]
    assert store.verify_key(scoped_key, allow_admin=True)["admin_key"]

    inventory = store.regular_key_inventory()
    assert [row["user_id"] for row in inventory] == [member["user_id"], root["user_id"]]
    assert [row["username"] for row in inventory] == ["member", "root"]
    assert all(
        row.keys() == {"user_id", "username", "key_ref", "name", "last_use"} for row in inventory
    )
    assert [row["name"] for row in inventory] == ["work", "work"]
    assert inventory[0]["last_use"] is None
    own_root_key = store.keys(root["user_id"])[0]
    assert own_root_key.keys() == {"name", "created", "last_use"}
    assert inventory[1]["last_use"] == own_root_key["last_use"] > 0
    assert inventory[0]["key_ref"] != inventory[1]["key_ref"]
    payload = json.dumps(inventory)
    for key in (root_key, member_key, scoped_key):
        assert key not in payload
        assert hashlib.sha256(key.encode()).hexdigest() not in payload


def test_regular_key_inventory_backfills_legacy_rows_with_stable_references(store):
    store.create_user("member", "x")
    key = store.mint_key("member", "legacy")
    store.db.executescript(
        "DROP TRIGGER assign_key_reference;"
        "DROP TRIGGER delete_key_reference;"
        "DROP TABLE key_references;"
    )
    store.db.close()

    reopened = AccountsStore(store.path, audit_sink=store.audit_sink)
    assert reopened.verify_key(key)["username"] == "member"
    [original] = reopened.regular_key_inventory()
    reopened.db.close()
    again = AccountsStore(store.path, audit_sink=store.audit_sink)
    assert again.regular_key_inventory() == [original]
    again.db.close()


def test_regular_key_inventory_distinguishes_empty_from_unavailable(store):
    assert store.regular_key_inventory() == []
    store.db.close()
    with pytest.raises(AccountsError, match=r"The primary API key store is unavailable\."):
        store.regular_key_inventory()


def test_accounts_store_usage_and_export_import(store, tmp_path):
    store.create_user("u", "pw")
    key = store.mint_key("u")
    store.record_usage("u", "ragon", 10, 5)
    store.record_usage("u", "ragon", 1, 1)
    assert store.usage(1)[0]["requests"] == 2 and store.usage(1)[0]["input_tokens"] == 11
    token = store.issue_refresh_token("u", "cli", "m")
    dump = store.export_json()
    assert token not in dump and key not in dump
    other = AccountsStore(tmp_path / "o.db", audit_sink=lambda _l: None)
    assert other.import_json(dump) == 1
    assert other.verify_password("u", "pw") and other.verify_key(key)
    assert other.import_json(dump) == 0
    with pytest.raises(AccountsError):
        other.import_json("nope")


@pytest.mark.parametrize("change", ["renamed", "removed"])
def test_import_skips_renamed_or_removed_stable_id_and_continues(store, tmp_path, change):
    first = store.create_user("ann", "pw-ann")
    key = store.mint_key("ann")
    dump = store.export_json()
    store.create_user("bob", "pw-bob")
    both = store.export_json()
    target = AccountsStore(tmp_path / "target.db", audit_sink=lambda _l: None)
    assert target.import_json(dump) == 1
    if change == "renamed":
        with target.db:
            target.db.execute("UPDATE people SET username = 'Anna', username_lower = 'anna'")
    else:
        target.create_user("root", "pw-root")
        target.set_role("root", "admin")
        target.remove_user("ann")
    query = "SELECT * FROM users WHERE user_id = ?"
    before = tuple(target.db.execute(query, (first["user_id"],)).fetchone())

    assert target.import_json(both) == 1

    assert tuple(target.db.execute(query, (first["user_id"],)).fetchone()) == before
    assert target.verify_password("bob", "pw-bob")
    assert "ann" not in [user["username"] for user in target.list_users()]
    assert bool(target.verify_key(key)) is (change == "renamed")


def test_accounts_store_audit_lines_carry_no_secret(store, lines):
    store.create_user("u", "hunter2-pw")
    store.verify_password("u", "hunter2-pw")
    store.verify_password("u", "wrong-pw")
    token = store.issue_refresh_token("u", "cli", "m")
    key = store.mint_key("u")
    one_time = store.reset_password("u")
    store.set_password("u", "brandnew-pw")
    store.revoke_key("u", "default")
    journal = "\n".join(lines)
    assert "event=signin" in journal and "result=invalid_grant" in journal
    for secret in ("hunter2-pw", "wrong-pw", "brandnew-pw", token, key, one_time, "$argon2"):
        assert secret not in journal


def test_accounts_store_sessions_open_refresh_list_and_revoke(store):
    alice = store.create_user("alice", "x")
    bob = store.create_user("bob", "x")
    token, sid = store.open_session("alice", "cli", "laptop")
    other, other_sid = store.open_session("alice", "cli", "desk")
    bob_token, bob_sid = store.open_session("bob", "cli", "m")
    session = store.session_for_refresh(token)
    assert session["session_id"] == sid and session["machine"] == "laptop"
    assert session["client_id"] == "cli" and session["user"]["user_id"] == alice["user_id"]
    assert "password_hash" not in session["user"]
    assert store.session_for_refresh("not-a-token") is None
    assert store.session_alive(sid, alice["user_id"]) and not store.session_alive(
        sid, bob["user_id"]
    )
    assert store.user_by_id(bob["user_id"])["username"] == "bob"
    assert store.user_by_id("missing") is None
    listed = store.sessions(alice["user_id"])
    assert {s["id"] for s in listed} == {sid, other_sid}
    assert set(listed[0]) == {"id", "client_id", "machine", "created", "last_use"}
    assert store.revoke_refresh_token(token) and not store.revoke_refresh_token(token)
    assert store.session_for_refresh(token) is None and not store.session_alive(
        sid, alice["user_id"]
    )
    assert store.revoke_sessions(alice["user_id"], bob_sid) == 0
    assert store.revoke_sessions(alice["user_id"]) == 1
    assert store.session_for_refresh(other) is None
    assert store.session_for_refresh(bob_token) is not None
    store.remove_user("bob")
    assert store.session_for_refresh(bob_token) is None and store.user_by_id(bob["user_id"]) is None


def test_a_forgejo_client_is_kept_once_and_audited(tmp_path):
    from dreamference.accounts.accounts_forgejo_client import AccountsForgejoClient

    lines = []
    store = AccountsStore(tmp_path / "a.db", primary_name="box", audit_sink=lines.append)
    node = "abcdef01-2345-4678-9abc-def012345678"
    record, secret = AccountsForgejoClient.register(node, ["http://box.local:3100/cb"])
    assert store.forgejo_client(record.client_id) is None
    assert store.put_forgejo_client(node, record) is True
    assert store.put_forgejo_client(node, record) is False
    kept = store.forgejo_client(record.client_id)
    assert kept == record and kept.secret_matches(secret)
    assert sum("forgejo_client" in line for line in lines) == 1
    assert secret not in "".join(lines)
    moved = AccountsForgejoClient(record.client_id, record.secret_hash, ("http://b/cb",))
    assert store.put_forgejo_client(node, moved) is True
    assert store.forgejo_client(record.client_id).redirect_uris == ("http://b/cb",)


def test_accounts_store_password_change_ends_only_the_internet_sessions(store):
    """Row 74 security review (PW-31): a password change ends every internet session at once."""
    from dreamference.accounts.accounts_store import PUBLIC_WEB_MACHINE

    store.create_user("u", "old")
    internet = store.issue_refresh_token("u", "ragon-web", PUBLIC_WEB_MACHINE)
    lan = store.issue_refresh_token("u", "ragon-web", "Browser")
    store.set_password("u", "new")
    assert not store.refresh_token_valid(internet)
    assert store.refresh_token_valid(lan)


def test_the_internet_machine_name_is_the_one_the_node_sends():
    from pathlib import Path

    from dreamference.accounts.accounts_store import PUBLIC_WEB_MACHINE

    rust = Path(__file__).resolve().parents[1] / "ragon-rs/web/src/public_front.rs"
    assert f'pub const PUBLIC_MACHINE: &str = "{PUBLIC_WEB_MACHINE}";' in rust.read_text()


def test_keys_minted_in_one_clock_tick_are_listed_in_mint_order(tmp_path, monkeypatch):
    store = AccountsStore(tmp_path / "ticks.db", primary_name="box", audit_sink=lambda _l: None)
    monkeypatch.setattr(time, "time", lambda: 1_000_000.0)
    user = store.create_user("alice", secrets.token_urlsafe(12))
    for name in ("zulu", "alpha", "mike"):
        store.mint_key("alice", name)
    assert [key["name"] for key in store.keys(user["user_id"])] == ["zulu", "alpha", "mike"]


def test_session_reasons_allow_old_and_new_writers_on_one_database(store):
    user = store.create_user("test-member", secrets.token_urlsafe(24))
    existing, _ = store.open_session("test-member", "ragon-web", "Browser")
    older = sqlite3.connect(store.path)
    # The v0.9.12 token schema and the SQL its writer uses for issue and revoke.
    older.execute("DROP TABLE tokens")
    older.execute(
        "CREATE TABLE tokens (token_hash TEXT PRIMARY KEY, user_id TEXT NOT NULL,"
        " client_id TEXT NOT NULL, machine TEXT NOT NULL, created REAL NOT NULL,"
        " last_use REAL, revoked REAL)"
    )
    insert = (
        "INSERT INTO tokens (token_hash, user_id, client_id, machine, created)"
        " VALUES (?, ?, ?, ?, ?)"
    )
    revoke = "UPDATE tokens SET revoked = ? WHERE token_hash = ? AND revoked IS NULL"
    old_refresh = secrets.token_urlsafe(32)
    old_hash = store._hash(old_refresh)
    older.execute(insert, (old_hash, user["user_id"], "ragon-web", "Browser", 1))
    older.execute(insert, (store._hash(existing), user["user_id"], "ragon-web", "Browser", 2))
    older.execute(revoke, (3, old_hash))
    older.commit()

    upgraded = AccountsStore(store.path, primary_name="box", audit_sink=[].append)
    assert upgraded.refresh_token_valid(existing)
    assert upgraded.session_end_reason(old_refresh) is None
    newer_refresh, _ = upgraded.open_session("test-member", "ragon-web", "Browser")
    assert older.execute(
        "SELECT revoked FROM tokens WHERE token_hash = ?", (upgraded._hash(newer_refresh),)
    ).fetchone() == (None,)
    older.execute(revoke, (4, upgraded._hash(newer_refresh)))
    older.commit()
    assert not upgraded.refresh_token_valid(newer_refresh)
    assert upgraded.session_end_reason(newer_refresh) is None

    following = secrets.token_urlsafe(32)
    following_hash = upgraded._hash(following)
    older.execute(insert, (following_hash, user["user_id"], "ragon-web", "Browser", 5))
    older.commit()
    assert upgraded.refresh_token_valid(following)
    upgraded.reset_password("test-member")
    assert older.execute(
        "SELECT revoked IS NOT NULL FROM tokens WHERE token_hash = ?", (following_hash,)
    ).fetchone() == (1,)
    assert upgraded.session_end_reason(following) == "reset"
    assert upgraded.session_end_reason(newer_refresh) is None
    older.close()


def test_password_replacement_preserves_a_password_written_during_validation(store, monkeypatch):
    account = empty_password_account(store, "test-member")
    concurrent = secrets.token_urlsafe(24)
    concurrent_hash = store._hasher.hash(concurrent)
    require = store.policy.require

    def validate_then_write(password, username):
        require(password, username)
        with closing(sqlite3.connect(store.path)) as writer, writer:
            writer.execute(
                "UPDATE people SET password_hash = ? WHERE user_id = ?",
                (concurrent_hash, account["user_id"]),
            )

    monkeypatch.setattr(store.policy, "require", validate_then_write)
    with pytest.raises(AccountsError, match="The account changed"):
        store.set_password(
            "test-member", secrets.token_urlsafe(24), empty_user_id=account["user_id"]
        )
    assert store.verify_password("test-member", concurrent) is not None


@pytest.mark.parametrize("changed", ["account", "password"])
def test_empty_password_replacement_requires_the_same_still_empty_account(store, changed):
    account = empty_password_account(store, "test-member")
    expected = account["user_id"]
    if changed == "account":
        expected = store.create_user("test-other", secrets.token_urlsafe(24))["user_id"]
        current = ""
    else:
        current = secrets.token_urlsafe(24)
        store.set_password("test-member", current)

    with pytest.raises(AccountsError, match="The account changed"):
        store.set_password("test-member", secrets.token_urlsafe(24), empty_user_id=expected)
    assert store.verify_password("test-member", current, may_set=True) is not None


def test_open_session_requires_the_expected_account(store):
    account = store.create_user("test-member", secrets.token_urlsafe(24))
    other = store.create_user("test-other", secrets.token_urlsafe(24))
    with pytest.raises(AccountsError, match="The account changed"):
        store.open_session("test-member", "ragon-web", "Browser", expected_user_id=other["user_id"])
    assert store.sessions(account["user_id"]) == []
