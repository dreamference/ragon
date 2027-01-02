"""Upgrading a 0.9.10 accounts store (specs/DREAMFERENCE_ENTERPRISE_AUTH.md §5): Off, nothing lost.

The 0.9.10 schema is the one release 0.9.10 wrote (tests/data/accounts-0.9.10-schema.sql). The
store's rows are made per run; the test proves the store holds exactly that schema before the
upgrade, then opens it with this build twice.
"""

import json
import secrets
import sqlite3
from pathlib import Path

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsStore
from dreamference.accounts.accounts_bindings import AccountsBindings
from dreamference.accounts.accounts_enterprise_enforcement import AccountsEnterpriseEnforcement
from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore
from tests.accounts_rows import undo_fence

SCHEMA_0910 = Path(__file__).parent / "data" / "accounts-0.9.10-schema.sql"
PASSWORD = "pw-" + secrets.token_urlsafe(12)


def schema(db: sqlite3.Connection) -> dict[str, str]:
    rows = db.execute(
        "SELECT name, sql FROM sqlite_master WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'"
    ).fetchall()
    # SQLite writes the name of a renamed table in quotes.
    return {str(name): " ".join(str(sql).replace('"users"', "users").split()) for name, sql in rows}


def release_0910() -> dict[str, str]:
    db = sqlite3.connect(":memory:")
    db.executescript(SCHEMA_0910.read_text(encoding="utf-8"))
    return schema(db)


def open_node(folder: Path) -> tuple[AccountsStore, AccountsOauth]:
    store = AccountsStore(folder / "accounts.db", "box", audit_sink=lambda _line: None)
    signer = AccountsJwt(folder / "signing-key.pem", "https://box.local:8000")
    return store, AccountsOauth(store, signer, log=lambda _line: None)


def call(oauth, method, path, fields=None, token=None) -> tuple[int, dict]:
    headers = {"content-type": "application/json"}
    if token:
        headers["authorization"] = f"Bearer {token}"
    body = json.dumps(fields).encode() if fields is not None else b""
    status, _headers, answer = oauth.handle(method, path, headers, body)
    return status, answer


def to_0910(path: Path) -> None:
    """Leaves exactly the 0.9.10 schema: drops what later releases added (none of its rows)."""
    old = release_0910()
    db = sqlite3.connect(path)
    undo_fence(db)
    db.execute("ALTER TABLE tokens DROP COLUMN end_reason")
    for kind in ("trigger", "index", "view", "table"):
        for (name,) in db.execute(
            "SELECT name FROM sqlite_master WHERE type = ? AND name NOT LIKE 'sqlite_%'", (kind,)
        ).fetchall():
            if name not in old:
                db.execute(f'DROP {kind.upper()} IF EXISTS "{name}"')
    db.commit()
    assert schema(db) == old, "the store is not a 0.9.10 store"
    db.close()


def test_a_0910_store_upgrades_to_off_and_keeps_every_credential(tmp_path):
    store, oauth = open_node(tmp_path)
    root = store.create_user("root", PASSWORD)
    ann = store.create_user("ann", PASSWORD)
    status, tokens = call(
        oauth,
        "POST",
        "/oauth/token",
        {"grant_type": "password", "username": "ann", "password": PASSWORD, "client_id": "ragon"},
    )
    assert status == 200, tokens
    key = store.mint_key("ann")
    bindings = AccountsBindings(store)
    bound = bindings.redeem(bindings.create_code(ann["user_id"], "signal")["code"], "signal", "+1")
    pending = bindings.create_code(root["user_id"], "signal")["code"]
    store.db.close()
    to_0910(tmp_path / "accounts.db")

    for _opening in range(2):
        store, oauth = open_node(tmp_path)
        state = AccountsEnterpriseStore(store)
        assert state.mode() == "off"
        assert AccountsEnterpriseEnforcement.revision(store) == 0
        assert set(release_0910()) <= set(schema(store.db))
        assert "enterprise_state" in schema(store.db)
        store.db.close()
    upgraded = schema(sqlite3.connect(tmp_path / "accounts.db"))

    store, oauth = open_node(tmp_path)
    assert schema(store.db) == upgraded  # a second opening changes nothing
    assert call(oauth, "GET", "/ragon/v1/users/me", token=tokens["access_token"])[0] == 200
    status, refreshed = call(
        oauth,
        "POST",
        "/oauth/token",
        {
            "grant_type": "refresh_token",
            "refresh_token": tokens["refresh_token"],
            "client_id": "ragon",
        },
    )
    assert status == 200 and refreshed["access_token"]
    assert store.verify_key(key) is not None
    bindings = AccountsBindings(store)
    assert bindings.verified(bound["key"], ann["user_id"], "user")
    assert bindings.redeem(pending, "signal", "+2")["username"] == "root"
