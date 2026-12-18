"""Unit tests for `dreamference.accounts.accounts_enterprise_link_identity`."""

import secrets
from pathlib import Path
from typing import Any

import pytest

from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_identity import EnterpriseIdentity
from dreamference.accounts.accounts_enterprise_link_identity import EnterpriseLinkIdentity
from dreamference.accounts.accounts_enterprise_links import (
    SUSPENSION_KEEP_S,
    AccountsEnterpriseLinks,
)
from dreamference.accounts.accounts_enterprise_refusal import EnterpriseRefusal
from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore
from dreamference.accounts.accounts_store import AccountsStore

ISSUER = "https://idp.example.test"
SUBJECT = "subject-0001"
CLIENT_ID = "client-0001"
USERNAME = "member-01"


class StubLinks:
    def __init__(
        self, result: dict[str, Any] | None = None, error: BaseException | None = None
    ) -> None:
        self.result = result
        self.error = error
        self.signed_in_calls: list[tuple[str, str]] = []
        self.refresh_calls: list[tuple[str, str, str]] = []

    def signed_in(self, iss: str, sub: str) -> dict[str, Any] | None:
        self.signed_in_calls.append((iss, sub))
        if self.error is not None:
            raise self.error
        return self.result

    def keep_refresh(self, iss: str, sub: str, token: str) -> None:
        self.refresh_calls.append((iss, sub, token))


def test_init_binds_links_and_subclasses_enterprise_identity() -> None:
    links = StubLinks()
    identity = EnterpriseLinkIdentity(links)
    assert isinstance(identity, EnterpriseIdentity)
    assert identity.links is links


def test_resolve_user_returns_linked_user_and_ignores_claims() -> None:
    expected = {"user_id": "user-0001", "username": USERNAME, "role": "user"}
    links = StubLinks(result=expected)
    identity = EnterpriseLinkIdentity(links)
    claims = {"iss": ISSUER, "sub": SUBJECT, "email": "member@example.test"}
    assert identity.resolve_user(ISSUER, SUBJECT, claims) == expected
    assert links.signed_in_calls == [(ISSUER, SUBJECT)]


def test_resolve_user_returns_no_link_refusal_when_unlinked() -> None:
    links = StubLinks(result=None)
    identity = EnterpriseLinkIdentity(links)
    assert identity.resolve_user(ISSUER, SUBJECT, {}) == EnterpriseRefusal(
        "no-link", "This company account is not linked yet."
    )
    assert links.signed_in_calls == [(ISSUER, SUBJECT)]


@pytest.mark.parametrize(
    ("code", "message", "wait"),
    [
        ("link-review", "The company sign-in settings changed.", 0),
        ("suspended", "This account is suspended; ask your admin.", 0),
        ("rate-limit", "Try again shortly.", 15),
    ],
)
def test_resolve_user_converts_enterprise_error_to_refusal(
    code: str, message: str, wait: int
) -> None:
    identity = EnterpriseLinkIdentity(StubLinks(error=EnterpriseError(code, message, wait=wait)))
    assert identity.resolve_user(ISSUER, SUBJECT, {}) == EnterpriseRefusal(code, message)


def test_resolve_user_propagates_unexpected_exceptions() -> None:
    identity = EnterpriseLinkIdentity(StubLinks(error=RuntimeError("db failure")))
    with pytest.raises(RuntimeError, match="db failure"):
        identity.resolve_user(ISSUER, SUBJECT, {})


def test_store_provider_refresh_delegates_to_keep_refresh() -> None:
    links = StubLinks()
    identity = EnterpriseLinkIdentity(links)
    token = "refresh-" + secrets.token_urlsafe(12)
    assert identity.store_provider_refresh(ISSUER, SUBJECT, token) is None
    assert links.refresh_calls == [(ISSUER, SUBJECT, token)]


def test_sqlite_links_round_trip_and_refusal_branches(tmp_path: Path) -> None:
    now = [1_000_000.0]
    accounts = AccountsStore(tmp_path / "accounts.db", primary_name="node-b")
    links = AccountsEnterpriseLinks(AccountsEnterpriseStore(accounts, clock=lambda: now[0]))
    identity = EnterpriseLinkIdentity(links)
    assert identity.resolve_user(ISSUER, SUBJECT, {}) == EnterpriseRefusal(
        "no-link", "This company account is not linked yet."
    )
    user = accounts.create_user(USERNAME, secrets.token_urlsafe(18))
    with links.writing() as db:
        links.insert(
            db, (ISSUER, SUBJECT), user["user_id"], {"client_id": CLIENT_ID, "revision": 1}, ""
        )
    resolved = identity.resolve_user(ISSUER, SUBJECT, {"nonce": "n-1"})
    assert isinstance(resolved, dict) and resolved["user_id"] == user["user_id"]
    rotated = "refresh-" + secrets.token_urlsafe(12)
    identity.store_provider_refresh(ISSUER, SUBJECT, rotated)
    link_row = links.link_of(ISSUER, SUBJECT)
    assert link_row is not None and links.open_refresh(link_row) == rotated
    links.suspend(user["user_id"])
    now[0] += SUSPENSION_KEEP_S + 1
    refused = identity.resolve_user(ISSUER, SUBJECT, {})
    assert isinstance(refused, EnterpriseRefusal) and refused.code == "suspended"
    accounts.db.close()
