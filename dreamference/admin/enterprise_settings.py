"""Admin API actions for company sign-in settings, links and locks (specs/DREAMFERENCE_ENTERPRISE_AUTH.md §5).

`node.sso.set`, `node.sso.secret`, `node.sso.endpoints`, `node.sso.approve` and `node.sso.test`
stage and test the provider settings; `node.sso.links`, `node.sso.denied`,
`node.sso.temp-password`, `node.sso.approve-link` and `node.sso.clear-deny` review links and
deny records; `node.user.unlock` clears a sign-in lock (§6.1). They run on the primary for a
verified admin (`AdminEnterprise.dispatch`); every change passed the admin second step there.

The client secret is write-only: it never reaches a summary, a field, the journal or a record.
A one-time password and the test page link go to the result's `once` only.
"""

from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Final

from dreamference.accounts.accounts_enterprise_admin import AccountsEnterpriseAdmin
from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_flow import AccountsEnterpriseFlow
from dreamference.accounts.accounts_enterprise_http import EnterpriseHttp
from dreamference.accounts.accounts_enterprise_links import AccountsEnterpriseLinks
from dreamference.accounts.accounts_enterprise_provider import ENDPOINTS, EnterpriseProvider
from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore
from dreamference.accounts.accounts_unlocks import AccountsUnlocks

ACT_SET: Final[str] = "node.sso.set"
ACT_SECRET: Final[str] = "node.sso.secret"
ACT_ENDPOINTS: Final[str] = "node.sso.endpoints"
ACT_APPROVE: Final[str] = "node.sso.approve"
ACT_TEST: Final[str] = "node.sso.test"
ACT_LINKS: Final[str] = "node.sso.links"
ACT_DENIED: Final[str] = "node.sso.denied"
ACT_TEMP_PASSWORD: Final[str] = "node.sso.temp-password"
ACT_APPROVE_LINK: Final[str] = "node.sso.approve-link"
ACT_CLEAR_DENY: Final[str] = "node.sso.clear-deny"
ACT_UNLOCK: Final[str] = "node.user.unlock"
READS: Final[frozenset[str]] = frozenset({ACT_LINKS, ACT_DENIED})
CHANGES: Final[frozenset[str]] = frozenset(
    {
        ACT_SET,
        ACT_SECRET,
        ACT_ENDPOINTS,
        ACT_APPROVE,
        ACT_TEST,
        ACT_TEMP_PASSWORD,
        ACT_APPROVE_LINK,
        ACT_CLEAR_DENY,
        ACT_UNLOCK,
    }
)
ACTIONS: Final[frozenset[str]] = READS | CHANGES
CLIENT: Final[str] = "admin-api"
SETTING_INPUTS: Final[tuple[tuple[str, str], ...]] = (
    ("issuer", "issuer"),
    ("clientId", "client_id"),
    ("label", "label"),
    ("webOrigin", "web_origin"),
)
TEXT: Final[dict[str, str]] = {
    "staged": "Staged. It takes effect when the test passes.",
    "secret": "Secret staged.",
    "endpoints": "Check the endpoints, then approve them.",
    "endpoints_approved": "The endpoints are already approved.",
    "approved": "Endpoints approved.",
    "not_discovered": "Read the endpoints first.",
    "test": "Open the link within 5 minutes and sign in as an assigned test user.",
    "links": "{count} company sign-in link(s).",
    "denied": "{count} deny record(s).",
    "temp_password": (
        "One-time password for {name}, shown once. The next sign-in must set a new password;"
        " sessions are revoked."
    ),
    "approved_link": "{name}'s company sign-in is approved for the current settings.",
    "no_record": "No deny record names {name}.",
    "cleared": "Cleared. A removed account's identity may sign in again.",
    "no_account": "No account named {name}.",
    "unlocked": "{name} may sign in again.",
}


class AdminEnterpriseSettings:
    """The settings, link and lock actions over one primary's enterprise state."""

    @classmethod
    def handles(cls, action: str) -> bool:
        """Whether `action` is one of these actions."""
        return action in ACTIONS

    @classmethod
    def run(
        cls, action: str, state: AccountsEnterpriseStore, admin: str, inputs: Mapping[str, Any]
    ) -> dict[str, Any]:
        """Runs one vetted action for a verified admin.

        Raises:
            EnterpriseError: For refused settings or an unknown person.
        """
        handler = {
            ACT_SET: cls.stage,
            ACT_SECRET: cls.secret,
            ACT_ENDPOINTS: cls.endpoints,
            ACT_APPROVE: cls.approve,
            ACT_TEST: cls.test,
            ACT_LINKS: cls.links,
            ACT_DENIED: cls.denied,
            ACT_TEMP_PASSWORD: cls.temp_password,
            ACT_APPROVE_LINK: cls.approve_link,
            ACT_CLEAR_DENY: cls.clear_deny,
            ACT_UNLOCK: cls.unlock,
        }[action]
        return handler(state, admin, inputs)

    @classmethod
    def done(cls, summary: str, fields: dict[str, Any] | None = None) -> dict[str, Any]:
        """A successful result."""
        return {"ok": True, "summary": summary, "fields": fields or {}}

    @classmethod
    def journal(cls, state: AccountsEnterpriseStore, event: str, name: str, admin: str) -> None:
        """One journal line naming the admin; never a secret."""
        state.accounts.audit(event, name, f"{CLIENT}:{admin}", "ok")

    @classmethod
    def text(cls, inputs: Mapping[str, Any], key: str) -> str | None:
        """A text input, or None when absent."""
        value = inputs.get(key)
        return None if value is None else str(value)

    # ----- provider settings --------------------------------------------------------------------

    @classmethod
    def stage(
        cls, state: AccountsEnterpriseStore, admin: str, inputs: Mapping[str, Any]
    ) -> dict[str, Any]:
        """`node.sso.set`: stages the issuer, client ID, label or web origin."""
        given = {name: cls.text(inputs, key) for key, name in SETTING_INPUTS}
        state.edit(**AccountsEnterpriseAdmin.staged_changes(**given))
        state.accounts.audit("oidc-config", admin, CLIENT, "staged")
        return cls.done(
            TEXT["staged"], {"staged": sorted(k for k, v in given.items() if v is not None)}
        )

    @classmethod
    def secret(
        cls, state: AccountsEnterpriseStore, admin: str, inputs: Mapping[str, Any]
    ) -> dict[str, Any]:
        """`node.sso.secret`: replaces the staged client secret (write-only)."""
        state.edit(secret=AccountsEnterpriseAdmin.checked_secret(str(inputs.get("secret") or "")))
        state.accounts.audit("oidc-config", admin, CLIENT, "secret-staged")
        return cls.done(TEXT["secret"])

    @classmethod
    def endpoints(
        cls, state: AccountsEnterpriseStore, admin: str, inputs: Mapping[str, Any]
    ) -> dict[str, Any]:
        """`node.sso.endpoints`: reads the issuer's discovery document and stages it unapproved."""
        del admin, inputs
        config = state.staged_or_active()
        if config is None or not config["issuer"]:
            raise EnterpriseError("not-configured", "Set the issuer first.")
        provider = EnterpriseProvider(EnterpriseHttp(AccountsEnterpriseFlow.airgapped))
        found = provider.discover(config["issuer"], config["ca"])
        if found != config["endpoints"]:
            config = state.edit(endpoints=found, approved=False)
        summary = TEXT["endpoints_approved"] if config["approved"] else TEXT["endpoints"]
        endpoints = {name: found[name] for name in ENDPOINTS}
        return cls.done(summary, {"endpoints": endpoints, "approved": bool(config["approved"])})

    @classmethod
    def approve(
        cls, state: AccountsEnterpriseStore, admin: str, inputs: Mapping[str, Any]
    ) -> dict[str, Any]:
        """`node.sso.approve`: approves the endpoints last read."""
        del inputs
        config = state.staged_or_active()
        if config is None or not config["endpoints"]:
            raise EnterpriseError("not-discovered", TEXT["not_discovered"])
        state.edit(approved=True)
        state.accounts.audit("oidc-config", admin, CLIENT, "endpoints-approved")
        return cls.done(TEXT["approved"])

    @classmethod
    def test(
        cls, state: AccountsEnterpriseStore, admin: str, inputs: Mapping[str, Any]
    ) -> dict[str, Any]:
        """`node.sso.test`: a one-time test link; `node.sso.show` reports the outcome."""
        from dreamference.admin.runner import AdminRunner

        del inputs
        _ticket, link = AccountsEnterpriseAdmin.test_link(state)
        AdminRunner.emit_once("link", link)
        state.accounts.audit("oidc-config", admin, CLIENT, "test-started")
        return cls.done(TEXT["test"], {"started": True})

    # ----- links and deny records ---------------------------------------------------------------

    @classmethod
    def links(
        cls, state: AccountsEnterpriseStore, admin: str, inputs: Mapping[str, Any]
    ) -> dict[str, Any]:
        """`node.sso.links`: the links, subjects masked."""
        del admin, inputs
        found = [
            {
                "username": link["username"],
                "role": link["role"],
                "issuer": link["iss"],
                "subject": AccountsEnterpriseFlow.mask(link["sub"]),
                "checked": link["checked"],
                "checkResult": link["check_result"],
                "review": bool(link["review"]),
                "suspended": link["suspended"] is not None,
                "unchecked": not link["refresh"],
            }
            for link in AccountsEnterpriseLinks(state).links()
        ]
        return cls.done(TEXT["links"].format(count=len(found)), {"links": found})

    @classmethod
    def denied(
        cls, state: AccountsEnterpriseStore, admin: str, inputs: Mapping[str, Any]
    ) -> dict[str, Any]:
        """`node.sso.denied`: removed accounts whose company sign-in is refused."""
        del admin, inputs
        records = [
            {"username": record["username"], "since": record["created"]}
            for record in AccountsEnterpriseLinks(state).deny_records()
        ]
        return cls.done(TEXT["denied"].format(count=len(records)), {"records": records})

    @classmethod
    def temp_password(
        cls, state: AccountsEnterpriseStore, admin: str, inputs: Mapping[str, Any]
    ) -> dict[str, Any]:
        """`node.sso.temp-password`: a one-time password, shown once; sessions are revoked."""
        from dreamference.admin.runner import AdminRunner

        name = str(state.accounts.user_by_name(str(inputs.get("name") or ""))["username"])
        AdminRunner.emit_once("password", state.accounts.reset_password(name, first=True))
        cls.journal(state, "temp-password", name, admin)
        return cls.done(TEXT["temp_password"].format(name=name), {"name": name})

    @classmethod
    def approve_link(
        cls, state: AccountsEnterpriseStore, admin: str, inputs: Mapping[str, Any]
    ) -> dict[str, Any]:
        """`node.sso.approve-link`: approves a link held for review under the current settings."""
        user = state.accounts.user_by_name(str(inputs.get("name") or ""))
        AccountsEnterpriseLinks(state).approve_review(user["user_id"])
        cls.journal(state, "oidc-link-approve", str(user["username"]), admin)
        return cls.done(TEXT["approved_link"].format(name=user["username"]))

    @classmethod
    def clear_deny(
        cls, state: AccountsEnterpriseStore, admin: str, inputs: Mapping[str, Any]
    ) -> dict[str, Any]:
        """`node.sso.clear-deny`: lets a removed account's identity sign in again."""
        name = str(inputs.get("name") or "")
        if not AccountsEnterpriseLinks(state).clear_deny(name):
            raise EnterpriseError("no-record", TEXT["no_record"].format(name=name))
        cls.journal(state, "oidc-deny-clear", name, admin)
        return cls.done(TEXT["cleared"])

    @classmethod
    def unlock(
        cls,
        state: AccountsEnterpriseStore,
        admin: str,
        inputs: Mapping[str, Any],
        *,
        shared_throttle: bool = False,
    ) -> dict[str, Any]:
        """`node.user.unlock`: clears an account's sign-in lock (§6.1)."""
        name = str(inputs.get("name") or "")
        if name.lower() not in {user["username"].lower() for user in state.accounts.list_users()}:
            raise EnterpriseError("no-account", TEXT["no_account"].format(name=name))
        del admin  # the unlock writes its own journal line
        AccountsUnlocks(state.accounts).record(name, shared_throttle=shared_throttle)
        return cls.done(TEXT["unlocked"].format(name=name))
