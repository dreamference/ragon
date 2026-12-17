"""The enterprise sign-in actions through `AdminRunner.run`, as the Admin API calls them (§5).

The runner gets the admin identity the server resolved (a session or an admin key's owner) and
the step-up flag; the actions then run on the primary's store. Secrets are made per run.
"""

from __future__ import annotations

import json
import secrets
from pathlib import Path

import pytest
from test_admin_accounts import PrimaryAccountsEnv

from dreamference.accounts.accounts_enterprise_preview import AccountsEnterprisePreview
from dreamference.accounts.accounts_enterprise_provider import ENDPOINTS, EnterpriseProvider
from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.accounts.accounts_unlocks import AccountsUnlocks

ISSUER = "https://idp.example.test/realms/company"
CHANGES = (
    ("node.sso.set", {"label": "Company"}),
    ("node.sso.secret", {"secret": "x"}),
    ("node.sso.endpoints", {}),
    ("node.sso.approve", {}),
    ("node.sso.test", {}),
    ("node.sso.temp-password", {"name": "ana"}),
    ("node.sso.approve-link", {"name": "ana"}),
    ("node.sso.clear-deny", {"name": "ana"}),
    ("node.user.unlock", {"name": "ana"}),
    ("node.sso.mode", {"mode": "off", "acknowledge": True}),
)


@pytest.fixture
def env(monkeypatch) -> PrimaryAccountsEnv:
    monkeypatch.setattr(AccountsEnterprisePreview, "paired_members", classmethod(lambda cls: []))
    primary = PrimaryAccountsEnv(Path.home())
    # The actions open the store with its default journal: keep those lines too.
    monkeypatch.setattr(
        AccountsStore, "_journal", lambda _self, line: primary.audit_lines.append(line)
    )
    return primary


def state_of(env) -> AccountsEnterpriseStore:
    return AccountsEnterpriseStore(env.open_store())


def discovered() -> dict[str, str]:
    return {name: f"{ISSUER}/{name}" for name in ENDPOINTS}


def test_reads_run_for_the_resolved_admin_without_step_up(env):
    for action in ("node.sso.show", "node.sso.preview", "node.sso.links", "node.sso.denied"):
        answer = env.run(action)
        assert answer["ok"] is True, (action, answer)
    assert env.run("node.sso.show")["fields"]["mode"] == "off"
    assert env.run("node.sso.links")["fields"]["links"] == []


def test_every_change_needs_step_up(env):
    for action, inputs in CHANGES:
        answer = env.run(action, inputs)
        assert answer["ok"] is False and answer.get("refused") == "step_up", action


def test_a_person_who_is_not_an_admin_is_refused(env):
    ana = {"id": env.ana_id, "username": "ana"}
    answer = env.run("node.sso.show", actor=ana)
    assert answer["ok"] is False and answer.get("refused") == "ownership"


def test_the_secret_is_write_only(env):
    canary = "canary-" + secrets.token_urlsafe(24)
    answer = env.run("node.sso.secret", {"secret": canary}, step_up=True)
    assert answer["ok"] is True, answer
    assert canary not in json.dumps(answer)
    assert not any(canary in line for line in env.audit_lines)
    assert canary.encode() not in env.store_path.read_bytes()
    assert state_of(env).staged_or_active()["sealed_secret"]
    shown = env.run("node.sso.show")
    assert canary not in json.dumps(shown)


def test_settings_are_staged_discovered_approved_and_tested(env, monkeypatch):
    staged = env.run(
        "node.sso.set", {"issuer": ISSUER, "clientId": "ragon", "label": "Company"}, step_up=True
    )
    assert staged["ok"] is True, staged
    assert staged["fields"]["staged"] == ["client_id", "issuer", "label"]
    assert env.run("node.sso.set", {}, step_up=True)["ok"] is False
    assert (
        env.run("node.sso.set", {"webOrigin": "https://x.test/path"}, step_up=True)["ok"] is False
    )
    assert env.run("node.sso.approve", {}, step_up=True)["ok"] is False  # nothing read yet

    monkeypatch.setattr(EnterpriseProvider, "discover", lambda _self, _issuer, _ca: discovered())
    read = env.run("node.sso.endpoints", {}, step_up=True)
    assert read["ok"] is True and read["fields"]["approved"] is False
    assert read["fields"]["endpoints"] == discovered()
    shown = env.run("node.sso.show")["fields"]["staged"]
    assert shown["endpoints"] == discovered() and shown["approved"] is False
    assert shown["callback"].endswith("/auth/enterprise/callback")
    assert shown["secretConfigured"] is False
    assert env.run("node.sso.test", {}, step_up=True)["ok"] is False  # no secret, not approved
    assert env.run("node.sso.approve", {}, step_up=True)["ok"] is True
    assert env.run("node.sso.secret", {"secret": "s-" + secrets.token_urlsafe(8)}, step_up=True)[
        "ok"
    ]

    started = env.run("node.sso.test", {}, step_up=True)
    assert started["ok"] is True, started
    link = started["once"]["link"]
    assert "/auth/enterprise/test#" in link
    ticket = link.split("#", 1)[1]
    assert ticket not in json.dumps(started["fields"]) + started["summary"]
    assert not any(ticket in line for line in env.audit_lines)
    assert any(
        "event=oidc-config client=admin-api result=test-started" in line for line in env.audit_lines
    )


def test_a_temporary_password_is_shown_once(env):
    answer = env.run("node.sso.temp-password", {"name": "ana"}, step_up=True)
    assert answer["ok"] is True, answer
    one_time = answer["once"]["password"]
    assert one_time not in json.dumps(answer["fields"]) + answer["summary"]
    assert not any(one_time in line for line in env.audit_lines)
    assert env.open_store().user_by_name("ana")["must_change"]
    assert any(
        "user=ana event=temp-password client=admin-api:root result=ok" in line
        for line in env.audit_lines
    )


def test_unlock_and_the_deny_records(env):
    assert env.run("node.user.unlock", {"name": "nobody"}, step_up=True)["ok"] is False
    assert env.run("node.user.unlock", {"name": "ana"}, step_up=True)["ok"] is True
    assert AccountsUnlocks(env.open_store()).count("ana") == 1
    cleared = env.run("node.sso.clear-deny", {"name": "ana"}, step_up=True)
    assert cleared["ok"] is False and "No deny record" in cleared["summary"]
    assert env.run("node.sso.denied")["fields"]["records"] == []


def test_the_preview_reads_the_admins_verdict_the_password_policy_gave(env):
    """No injected verdicts: a password check while company sign-in is on is what vouches (§6.3)."""
    state = state_of(env)
    state.set_state("mode", "optional")
    admins = env.run("node.sso.preview")["fields"]["admins"]
    assert admins == [{"username": "root", "policy": "unchecked"}]
    assert env.open_store().verify_password("root", "strong-admin-pass") is not None
    preview = env.run("node.sso.preview")["fields"]
    assert preview["admins"] == [{"username": "root", "policy": "ok"}]
    assert "no-admin-password" not in [b["code"] for b in preview["blockers"]]
