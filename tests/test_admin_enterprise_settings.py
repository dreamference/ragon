"""The company sign-in settings, link and lock actions (`AdminEnterpriseSettings`) against a stub store.

Covers the refusals (no issuer, nothing discovered, no deny record, unknown account), that the
secret never reaches a summary, field or journal line, and that every action is dispatched.
"""

from __future__ import annotations

from typing import Any

import pytest

from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_links import AccountsEnterpriseLinks
from dreamference.accounts.accounts_unlocks import AccountsUnlocks
from dreamference.admin import enterprise_settings as es
from dreamference.admin.enterprise_settings import AdminEnterpriseSettings as Settings


class StubAccounts:
    def __init__(self, names: list[str]) -> None:
        self.names = names
        self.journal: list[tuple[Any, ...]] = []

    def audit(self, *line: Any) -> None:
        self.journal.append(line)

    def list_users(self) -> list[dict[str, str]]:
        return [{"username": name} for name in self.names]


class StubState:
    def __init__(
        self, config: dict[str, Any] | None = None, names: list[str] | None = None
    ) -> None:
        self.config = config
        self.edits: list[dict[str, Any]] = []
        self.accounts = StubAccounts(names or [])

    def staged_or_active(self) -> dict[str, Any] | None:
        return self.config

    def edit(self, **changes: Any) -> dict[str, Any]:
        self.edits.append(changes)
        return {**(self.config or {}), **changes}


def test_handles_covers_every_action_and_nothing_else():
    for action in es.ACTIONS:
        assert Settings.handles(action), action
    assert not Settings.handles("node.sso.show")
    assert {es.ACT_LINKS, es.ACT_DENIED} == es.READS
    assert not es.READS & es.CHANGES


def test_stage_reports_only_the_settings_given():
    state = StubState()
    result = Settings.run(es.ACT_SET, state, "root", {"clientId": "abc", "label": "Acme"})
    assert result["fields"] == {"staged": ["client_id", "label"]}
    assert state.edits == [{"client_id": "abc", "label": "Acme"}]
    assert state.accounts.journal == [("oidc-config", "root", es.CLIENT, "staged")]


def test_stage_refuses_when_nothing_is_given():
    with pytest.raises(EnterpriseError):
        Settings.run(es.ACT_SET, StubState(), "root", {})


def test_secret_is_write_only():
    state = StubState()
    result = Settings.run(es.ACT_SECRET, state, "root", {"secret": "s3cr3t-value"})
    assert state.edits == [{"secret": "s3cr3t-value"}]
    assert "s3cr3t-value" not in repr(result)
    assert "s3cr3t-value" not in repr(state.accounts.journal)


@pytest.mark.parametrize("bad", ["", "two\nlines"])
def test_secret_refuses_empty_or_multiline(bad):
    state = StubState()
    with pytest.raises(EnterpriseError):
        Settings.run(es.ACT_SECRET, state, "root", {"secret": bad})
    assert state.edits == []


@pytest.mark.parametrize("config", [None, {"issuer": ""}])
def test_endpoints_needs_an_issuer(config):
    with pytest.raises(EnterpriseError) as caught:
        Settings.run(es.ACT_ENDPOINTS, StubState(config), "root", {})
    assert caught.value.args[0] == "not-configured" or "issuer" in str(caught.value)


@pytest.mark.parametrize("config", [None, {"endpoints": {}}])
def test_approve_needs_discovered_endpoints(config):
    state = StubState(config)
    with pytest.raises(EnterpriseError):
        Settings.run(es.ACT_APPROVE, state, "root", {})
    assert state.edits == [] and state.accounts.journal == []


def test_approve_stages_approval_and_journals():
    state = StubState({"endpoints": {"token": "https://idp.example/t"}})
    result = Settings.run(es.ACT_APPROVE, state, "root", {})
    assert state.edits == [{"approved": True}]
    assert result["summary"] == es.TEXT["approved"]
    assert state.accounts.journal == [("oidc-config", "root", es.CLIENT, "endpoints-approved")]


def test_clear_deny_refuses_without_a_record_and_journals_when_cleared(monkeypatch):
    state = StubState()
    monkeypatch.setattr(AccountsEnterpriseLinks, "__init__", lambda self, _state: None)
    monkeypatch.setattr(AccountsEnterpriseLinks, "clear_deny", lambda self, name: name == "bob")
    with pytest.raises(EnterpriseError) as caught:
        Settings.run(es.ACT_CLEAR_DENY, state, "root", {"name": "carol"})
    assert "carol" in str(caught.value)
    assert state.accounts.journal == []
    result = Settings.run(es.ACT_CLEAR_DENY, state, "root", {"name": "bob"})
    assert result["summary"] == es.TEXT["cleared"]
    assert state.accounts.journal == [("oidc-deny-clear", "bob", f"{es.CLIENT}:root", "ok")]


def test_unlock_matches_names_case_insensitively_and_refuses_unknown(monkeypatch):
    state = StubState(names=["Alice"])
    recorded: list[str] = []
    monkeypatch.setattr(AccountsUnlocks, "__init__", lambda self, accounts: None, raising=False)
    monkeypatch.setattr(AccountsUnlocks, "record", lambda self, name, **_: recorded.append(name))
    with pytest.raises(EnterpriseError):
        Settings.run(es.ACT_UNLOCK, state, "root", {"name": "mallory"})
    assert recorded == []
    result = Settings.run(es.ACT_UNLOCK, state, "root", {"name": "alice"})
    assert recorded == ["alice"]
    assert result["summary"] == "alice may sign in again."
