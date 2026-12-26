"""SCIM user requests against the primary accounts service and its SQLite store."""

import hashlib
import json
import secrets
from contextlib import closing
from urllib.parse import urlencode

from dreamference.accounts.accounts_jwt import AccountsJwt
from dreamference.accounts.accounts_oauth import AccountsOauth
from dreamference.accounts.accounts_store import AccountsStore

USERS = "/scim/v2/Users"
ORIGIN = "https://primary.example"
USER_SCHEMA = "urn:ietf:params:scim:schemas:core:2.0:User"


def provision(oauth, token):
    """Seed the approved provider and connection through their persisted configuration."""
    state = oauth.enterprise.state
    approved = state.edit(
        issuer="https://directory.example", client_id="directory-client", web_origin=ORIGIN
    )
    assert state.activate(approved)
    state.set_state(
        "scim_connection",
        json.dumps(
            {
                "id": "test-connection",
                "provider_revision": approved["revision"],
                "token_digest": hashlib.sha256(token.encode()).hexdigest(),
            }
        ),
    )


def request(oauth, token, method="GET", path=USERS, **fields):
    """Send a request to the same dispatcher the primary uses on loopback."""
    return oauth.handle(
        method,
        path,
        {"authorization": f"Bearer {token}", "content-type": "application/scim+json"},
        json.dumps(fields).encode() if fields else b"",
    )


def filter_users(oauth, token, expression):
    """Return a successful SCIM list response."""
    status, headers, body = request(
        oauth, token, path=f"{USERS}?{urlencode({'filter': expression})}"
    )
    assert status == 200
    assert headers["Content-Type"] == "application/scim+json"
    return body


def test_scim_user_create_replay_rename_and_lookup(tmp_path):
    """A replay cannot change or duplicate a record, and rename preserves its identity."""
    path = tmp_path / "accounts.db"
    signer = AccountsJwt(tmp_path / "signing-key.pem", ORIGIN)
    token = secrets.token_urlsafe(32)
    store = AccountsStore(path, audit_sink=lambda _line: None)
    with closing(store.db):
        oauth = AccountsOauth(store, signer)
        provision(oauth, token)
        status, headers, created = request(
            oauth,
            token,
            "POST",
            schemas=[USER_SCHEMA],
            externalId="directory-42",
            userName="before@example.test",
            password="discard-this-value",
        )
        assert status == 201
        assert headers["Content-Type"] == "application/scim+json"
        assert headers["Location"] == f"{ORIGIN}{USERS}/{created['id']}"
        assert created["meta"]["location"] == headers["Location"]
        assert created["schemas"] == [USER_SCHEMA]
        assert "password" not in created

        status, _, error = request(
            oauth, token, "POST", externalId="directory-42", userName="replay@example.test"
        )
        assert status == 409
        assert error["scimType"] == "uniqueness"
        status, _, error = request(
            oauth, token, "POST", externalId="directory-43", userName="BEFORE@example.test"
        )
        assert status == 409
        assert error["scimType"] == "uniqueness"
        before = filter_users(oauth, token, 'userName eq "BEFORE@example.test"')
        assert before["totalResults"] == 1
        assert before["Resources"] == [created]

        member_path = f"{USERS}/{created['id']}"
        status, _, error = request(
            oauth, token, "PUT", member_path, userName="unused@example.test", externalId="different"
        )
        assert status == 400
        assert error["scimType"] == "mutability"
        assert request(oauth, token, path=member_path)[2] == created

        for _ in range(2):
            status, _, renamed = request(
                oauth, token, "PUT", member_path, userName="after@example.test"
            )
            assert status == 200
            assert renamed["id"] == created["id"]
            assert renamed["externalId"] == created["externalId"]
        assert filter_users(oauth, token, 'userName eq "before@example.test"')["totalResults"] == 0
        assert filter_users(oauth, token, 'externalId eq "directory-42"')["Resources"] == [renamed]
        assert request(oauth, token)[2]["totalResults"] == 1

    reopened = AccountsStore(path, audit_sink=lambda _line: None)
    with closing(reopened.db):
        status, _, found = request(AccountsOauth(reopened, signer), token, path=member_path)
        assert status == 200
        assert found == renamed


def test_scim_user_scope_is_bound_to_the_active_connection(tmp_path):
    """A replacement provider cannot see the previous connection or local accounts."""
    store = AccountsStore(tmp_path / "accounts.db", audit_sink=lambda _line: None)
    with closing(store.db):
        store.create_user("localadmin", "local-passphrase-42!")
        oauth = AccountsOauth(store, AccountsJwt(tmp_path / "signing-key.pem", ORIGIN))
        token = secrets.token_urlsafe(32)
        assert request(oauth, token)[0] == 404
        provision(oauth, token)
        status, headers, _ = request(oauth, secrets.token_urlsafe(32))
        assert status == 401
        assert headers["WWW-Authenticate"] == "Bearer"
        assert request(oauth, token)[2]["totalResults"] == 0
        assert request(oauth, token, "POST", externalId="old", userName="localadmin")[0] == 201
        assert store.db.execute("SELECT COUNT(*) FROM users").fetchone()[0] == 1

        state = oauth.enterprise.state
        replacement = state.edit(client_id="replacement")
        assert state.activate(replacement)
        assert request(oauth, token)[0] == 404
        new_token = secrets.token_urlsafe(32)
        state.set_state(
            "scim_connection",
            json.dumps(
                {
                    "id": "replacement-connection",
                    "provider_revision": replacement["revision"],
                    "token_digest": hashlib.sha256(new_token.encode()).hexdigest(),
                }
            ),
        )
        assert request(oauth, token)[0] == 401
        assert request(oauth, new_token)[2]["totalResults"] == 0
        assert request(oauth, new_token, "POST", externalId="old", userName="localadmin")[0] == 201
