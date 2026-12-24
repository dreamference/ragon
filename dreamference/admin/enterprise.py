"""Enterprise sign-in actions of the official Admin API (spec ENTERPRISE_AUTH §5).

The same implementation as `ragon-admin node sso`: these handlers call the classes the CLI calls.
They run only on the authoritative primary for a live local admin; a secondary or a node without
an accounts store refuses without creating anything. Changing the mode is a `danger` action, so
it needs the existing second step (step-up, ruling 8), checked again here.
"""

from __future__ import annotations

import sqlite3
from collections.abc import Callable, Mapping
from typing import Any, Final

from dreamference.accounts.accounts_enterprise_enforcement import AccountsEnterpriseEnforcement
from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_flow import AccountsEnterpriseFlow
from dreamference.accounts.accounts_enterprise_mode_change import AccountsEnterpriseModeChange
from dreamference.accounts.accounts_enterprise_preview import AccountsEnterprisePreview
from dreamference.accounts.accounts_enterprise_store import (
    SLOT_ACTIVE,
    SLOT_STAGED,
    AccountsEnterpriseStore,
)
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_jwt import KEY_FILE
from dreamference.accounts.accounts_store import PASSWORD_EMPTY, PASSWORD_NONE, AccountsStore
from dreamference.admin.accounts import AdminAccounts
from dreamference.admin.enterprise_recheck import ACTIONS as RECHECK_ACTIONS
from dreamference.admin.enterprise_recheck import CHANGES as RECHECK_CHANGES
from dreamference.admin.enterprise_recheck import AdminEnterpriseRecheck
from dreamference.admin.enterprise_settings import ACT_UNLOCK, AdminEnterpriseSettings
from dreamference.admin.enterprise_settings import ACTIONS as SETTINGS_ACTIONS
from dreamference.admin.enterprise_settings import CHANGES as SETTINGS_CHANGES

ACT_SHOW: Final[str] = "node.sso.show"
ACT_PREVIEW: Final[str] = "node.sso.preview"
ACT_MODE: Final[str] = "node.sso.mode"
ACTIONS: Final[frozenset[str]] = (
    frozenset({ACT_SHOW, ACT_PREVIEW, ACT_MODE}) | SETTINGS_ACTIONS | RECHECK_ACTIONS
)
STEP_UP_ACTIONS: Final[frozenset[str]] = frozenset({ACT_MODE}) | SETTINGS_CHANGES | RECHECK_CHANGES
CLIENT: Final[str] = "admin-api"
TEXT: Final[dict[str, str]] = {
    "primary": "Company sign-in is set on the primary; this node is not it.",
    "step_up": "This action needs the admin's password (step-up).",
    "no_password": "Set a password for your account first.",
    "unchanged": "Company sign-in is already {mode}.",
    "changed": "Company sign-in is {mode} (policy revision {revision}).",
    "preview": "{count} condition(s) block Required.",
    "ready": "Required can be switched on.",
}


class AdminEnterprise:
    """Primary-only adapter for the enterprise sign-in actions."""

    def __init__(self, accounts: AdminAccounts | None = None) -> None:
        """Binds the adapter to the Accounts adapter that knows the primary's store."""
        self.accounts = accounts or AdminAccounts()

    @classmethod
    def handles(cls, action: str) -> bool:
        """Whether `action` is an enterprise sign-in action."""
        return action in ACTIONS

    @classmethod
    def runner_handlers(cls) -> dict[str, Callable[[Mapping[str, Any]], dict[str, Any]]]:
        """`AdminRunner` handlers, bound to the home at call time."""

        def make(action: str) -> Callable[[Mapping[str, Any]], dict[str, Any]]:
            return lambda inputs: cls().dispatch(action, inputs)

        return {action: make(action) for action in ACTIONS}

    @classmethod
    def refused(cls, key: str, refused: str) -> dict[str, Any]:
        """A refusal in the runner's shape."""
        return {"ok": False, "summary": TEXT[key], "fields": {}, "refused": refused}

    def dispatch(self, action: str, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """Runs one vetted action on the authoritative primary.

        Args:
            action: The catalogue action.
            inputs: Its vetted inputs.

        Returns:
            dict[str, Any]: The runner's result.
        """
        from dreamference.admin.runner import AdminRunner

        actor = self.accounts._verified_actor()
        if actor is None:
            return self.refused("primary", "ownership")
        if action in STEP_UP_ACTIONS and not AdminRunner.current_step_up():
            return self.refused("step_up", "step_up")
        return self.on_primary(action, str(actor["username"]), inputs)

    def on_primary(self, action: str, admin: str, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """Runs one action over the primary's store for a verified admin."""
        try:
            store = AccountsStore(self.accounts.store_path)
        except (OSError, sqlite3.Error, AccountsError):
            return self.refused("primary", "ownership")
        try:
            if action in STEP_UP_ACTIONS and store.password_state(admin, "") in (
                PASSWORD_EMPTY,
                PASSWORD_NONE,
            ):
                return self.refused("no_password", "step_up")
            state = AccountsEnterpriseStore(store)
            routes: dict[str, Callable[[], dict[str, Any]]] = {
                ACT_SHOW: lambda: self.status(state),
                ACT_PREVIEW: lambda: self.preview(state),
                ACT_MODE: lambda: self.mode(state, admin, inputs),
                ACT_UNLOCK: lambda: AdminEnterpriseSettings.unlock(
                    state, admin, inputs, shared_throttle=self.accounts.shared_throttle_enabled()
                ),
            }
            key_file = self.accounts.store_path.parent / KEY_FILE
            run = routes.get(action) or (
                (lambda: AdminEnterpriseRecheck.run(action, state, admin, inputs, key_file))
                if action in RECHECK_ACTIONS
                else (lambda: AdminEnterpriseSettings.run(action, state, admin, inputs))
            )
            return run()
        except (EnterpriseError, AccountsError) as error:
            return {"ok": False, "summary": str(error), "fields": {}}
        finally:
            store.db.close()

    @classmethod
    def revision_fields(
        cls, config: Mapping[str, Any] | None, state: AccountsEnterpriseStore
    ) -> dict[str, Any] | None:
        """One revision's non-secret fields: what to register, what was discovered, whether approved."""
        if config is None:
            return None
        return {
            "revision": config["revision"],
            "label": config["label"],
            "issuer": config["issuer"],
            "clientId": config["client_id"],
            "secretConfigured": bool(config["sealed_secret"]),
            "callback": AccountsEnterpriseFlow.redirect_uri(config, state.accounts.primary_name),
            "endpoints": dict(config["endpoints"]) if config["endpoints"] else None,
            "approved": bool(config["approved"]),
        }

    @classmethod
    def status(cls, state: AccountsEnterpriseStore) -> dict[str, Any]:
        """`node.sso.show`: mode, policy revision, the revisions and the last test; no secret."""
        active = state.config(SLOT_ACTIVE)
        last = state.state("last_test")
        outcome = None
        if last:
            import json

            parsed = json.loads(last)
            outcome = {"ok": bool(parsed.get("ok")), "at": parsed.get("at")}
        mode = state.mode()
        return {
            "ok": True,
            "summary": f"Company sign-in is {mode}.",
            "fields": {
                "mode": mode,
                "revision": AccountsEnterpriseEnforcement.revision(state.accounts),
                "active": cls.revision_fields(active, state),
                "staged": cls.revision_fields(state.config(SLOT_STAGED), state),
                "lastTest": outcome,
            },
        }

    @classmethod
    def preview(cls, state: AccountsEnterpriseStore) -> dict[str, Any]:
        """`node.sso.preview`: the activation preview of Required."""
        found = AccountsEnterprisePreview(state).preview()
        blockers = found["blockers"]
        summary = TEXT["preview"].format(count=len(blockers)) if blockers else TEXT["ready"]
        return {"ok": True, "summary": summary, "fields": found}

    @classmethod
    def mode(
        cls, state: AccountsEnterpriseStore, admin: str, inputs: Mapping[str, Any]
    ) -> dict[str, Any]:
        """`node.sso.mode`: a new policy revision, by an admin who passed step-up."""
        done = AccountsEnterpriseModeChange(state).change(
            str(inputs.get("mode", "")), admin, inputs.get("acknowledge") is True, CLIENT
        )
        key = "changed" if done["changed"] else "unchanged"
        return {
            "ok": True,
            "summary": TEXT[key].format(mode=done["mode"], revision=done["revision"]),
            "fields": done,
        }
