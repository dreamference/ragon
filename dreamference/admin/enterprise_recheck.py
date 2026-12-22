"""Re-check, password-policy and signing-key actions of the official Admin API (spec ENTERPRISE_AUTH §4.2, §6.2, §6.3).

The same classes the `ragon-admin node sso recheck`, `node sso password-policy` and `node
signing-key` commands call. They run on the primary for a live local admin, with the second step
for every change (checked in `AdminEnterprise.dispatch`).
"""

from __future__ import annotations

from collections.abc import Callable, Mapping
from pathlib import Path
from typing import Any, Final

from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_links import AccountsEnterpriseLinks
from dreamference.accounts.accounts_enterprise_recheck_admin import AccountsEnterpriseRecheckAdmin
from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore
from dreamference.accounts.accounts_key_set_error import KeySetError

ACT_STATUS: Final[str] = "node.sso.recheck.status"
ACT_NOW: Final[str] = "node.sso.recheck.now"
ACT_INTERVAL: Final[str] = "node.sso.recheck.interval"
ACT_CONFIRM: Final[str] = "node.sso.recheck.confirm"
ACT_RELEASE: Final[str] = "node.sso.recheck.release"
ACT_ON: Final[str] = "node.sso.recheck.on"
ACT_OFF: Final[str] = "node.sso.recheck.off"
ACT_POLICY: Final[str] = "node.sso.password-policy"
ACT_KEY_STATUS: Final[str] = "node.signing-key.status"
ACT_KEY_ROTATE: Final[str] = "node.signing-key.rotate"
ACT_KEY_RETIRE: Final[str] = "node.signing-key.rotate-and-retire"
ACT_KEY_AUTO: Final[str] = "node.signing-key.auto"
READS: Final[frozenset[str]] = frozenset({ACT_STATUS, ACT_POLICY, ACT_KEY_STATUS})
CHANGES: Final[frozenset[str]] = frozenset(
    {
        ACT_NOW,
        ACT_INTERVAL,
        ACT_CONFIRM,
        ACT_RELEASE,
        ACT_ON,
        ACT_OFF,
        ACT_KEY_ROTATE,
        ACT_KEY_RETIRE,
        ACT_KEY_AUTO,
    }
)
ACTIONS: Final[frozenset[str]] = READS | CHANGES
CLIENT: Final[str] = "admin-api"
OFF: Final[str] = "off"
MAX_DAYS_DIGITS: Final[int] = 4
MIN_HOURS: Final[int] = 1
MAX_HOURS: Final[int] = 24
TEXT: Final[dict[str, str]] = {
    "status": "Re-check every {hours} h.",
    "now_all": "Everyone will be checked now.",
    "now_one": "{name} will be checked now.",
    "no_link": "{name} has no company sign-in link.",
    "interval": "Linked people are checked every {hours} h.",
    "hours": "The interval is 1 to 24 hours.",
    "confirm": "{count} people ended: sessions, keys and bindings.",
    "release": "Released: {count} people keep their access.",
    "on": "Re-check on.",
    "off": "Re-check off. Offboarding falls back to local removal.",
    "reason": "Say why: it is audited.",
    "policy": "Password policy report.",
    "key": "Signing key.",
    "key_days": "Say 30 to 365, or off.",
}


class AdminEnterpriseRecheck:
    """The re-check, password-policy and signing-key handlers."""

    @classmethod
    def run(
        cls,
        action: str,
        state: AccountsEnterpriseStore,
        admin: str,
        inputs: Mapping[str, Any],
        key_file: Path,
    ) -> dict[str, Any]:
        """Runs one action over the primary's store for a verified admin."""
        if action in (ACT_KEY_STATUS, ACT_KEY_ROTATE, ACT_KEY_RETIRE, ACT_KEY_AUTO):
            return cls.signing_key(action, state, admin, inputs, key_file)
        if action == ACT_POLICY:
            return cls.done(TEXT["policy"], dict(state.accounts.policy.report()))
        recheck = AccountsEnterpriseRecheckAdmin.build(state)
        handlers: dict[str, Callable[[], dict[str, Any]]] = {
            ACT_STATUS: lambda: cls.status(recheck),
            ACT_NOW: lambda: cls.now(state, recheck, admin, inputs),
            ACT_INTERVAL: lambda: cls.interval(state, recheck, admin, inputs),
            ACT_CONFIRM: lambda: cls.confirm(state, recheck, admin),
            ACT_RELEASE: lambda: cls.release(state, recheck, admin),
            ACT_ON: lambda: cls.switch_on(state, recheck, admin),
            ACT_OFF: lambda: cls.switch_off(state, recheck, admin, inputs),
        }
        return handlers[action]()

    @classmethod
    def status(cls, recheck: Any) -> dict[str, Any]:  # noqa: ANN401
        """`node.sso.recheck.status`."""
        found = recheck.status()
        return cls.done(TEXT["status"].format(hours=found["hours"]), found)

    @classmethod
    def interval(
        cls,
        state: AccountsEnterpriseStore,
        recheck: Any,  # noqa: ANN401
        admin: str,
        inputs: Mapping[str, Any],
    ) -> dict[str, Any]:
        """`node.sso.recheck.interval`: 1 to 24 hours."""
        hours = cls.whole(inputs.get("hours"))
        if not MIN_HOURS <= hours <= MAX_HOURS:
            raise EnterpriseError("hours", TEXT["hours"])
        recheck.set_hours(hours)
        cls.journal(state, "oidc-recheck-interval", admin, str(hours))
        return cls.done(TEXT["interval"].format(hours=hours))

    @classmethod
    def confirm(
        cls,
        state: AccountsEnterpriseStore,
        recheck: Any,  # noqa: ANN401
        admin: str,
    ) -> dict[str, Any]:
        """`node.sso.recheck.confirm`: ends the people a held round refused."""
        ended = recheck.confirm()
        cls.journal(state, "oidc-recheck-confirm", admin, str(ended))
        return cls.done(TEXT["confirm"].format(count=ended), {"ended": ended})

    @classmethod
    def release(
        cls,
        state: AccountsEnterpriseStore,
        recheck: Any,  # noqa: ANN401
        admin: str,
    ) -> dict[str, Any]:
        """`node.sso.recheck.release`: drops a held round, nobody is ended."""
        held = recheck.release()
        cls.journal(state, "oidc-recheck-release", admin, str(held))
        return cls.done(TEXT["release"].format(count=held), {"released": held})

    @classmethod
    def switch_on(
        cls,
        state: AccountsEnterpriseStore,
        recheck: Any,  # noqa: ANN401
        admin: str,
    ) -> dict[str, Any]:
        """`node.sso.recheck.on`."""
        recheck.switch_on()
        cls.journal(state, "oidc-recheck-on", admin, "")
        return cls.done(TEXT["on"])

    @classmethod
    def switch_off(
        cls,
        state: AccountsEnterpriseStore,
        recheck: Any,  # noqa: ANN401
        admin: str,
        inputs: Mapping[str, Any],
    ) -> dict[str, Any]:
        """`node.sso.recheck.off`: needs an audited reason."""
        reason = str(inputs.get("reason") or "").strip()
        if not reason:
            raise EnterpriseError("reason", TEXT["reason"])
        recheck.switch_off(reason)
        cls.journal(state, "oidc-recheck-off", admin, "")
        return cls.done(TEXT["off"])

    @classmethod
    def done(cls, summary: str, fields: dict[str, Any] | None = None) -> dict[str, Any]:
        """A successful result."""
        return {"ok": True, "summary": summary, "fields": fields or {}}

    @classmethod
    def journal(cls, state: AccountsEnterpriseStore, event: str, admin: str, detail: str) -> None:
        """One journal line naming the admin; never a secret."""
        state.accounts.audit(event, detail, f"{CLIENT}:{admin}", "ok")

    @classmethod
    def whole(cls, value: object) -> int:
        """A whole number input; anything else is refused."""
        if isinstance(value, bool) or not isinstance(value, (int, str)):
            raise EnterpriseError("hours", TEXT["hours"])
        text = value.strip() if isinstance(value, str) else ""
        if isinstance(value, str) and not (text.isascii() and text.lstrip("+-").isdigit()):
            # `int()` also takes "1_2" and digits of other scripts: only plain ones count.
            raise EnterpriseError("hours", TEXT["hours"])
        try:
            return int(value)
        except ValueError as error:
            raise EnterpriseError("hours", TEXT["hours"]) from error

    @classmethod
    def now(
        cls,
        state: AccountsEnterpriseStore,
        recheck: Any,  # noqa: ANN401
        admin: str,
        inputs: Mapping[str, Any],
    ) -> dict[str, Any]:
        """`node.sso.recheck.now`: one person, or everyone when no name is given."""
        name = str(inputs.get("name") or "")
        if not name:
            recheck.ask_now(None)
            cls.journal(state, "oidc-recheck-now", admin, "all")
            return cls.done(TEXT["now_all"])
        user = state.accounts.user_by_name(name)
        if AccountsEnterpriseLinks(state).link_for_user(user["user_id"]) is None:
            raise EnterpriseError("no-link", TEXT["no_link"].format(name=name))
        recheck.ask_now(user["user_id"])
        cls.journal(state, "oidc-recheck-now", admin, str(user["username"]))
        return cls.done(TEXT["now_one"].format(name=user["username"]))

    @classmethod
    def signing_key(
        cls,
        action: str,
        state: AccountsEnterpriseStore,
        admin: str,
        inputs: Mapping[str, Any],
        key_file: Path,
    ) -> dict[str, Any]:
        """The signing-key rollover (§6.2) over the key set beside the accounts store."""
        from dreamference.accounts.accounts_key_admin import AccountsKeyAdmin
        from dreamference.accounts.accounts_key_set import AccountsKeySet

        keyset = AccountsKeySet(
            key_file, members=AccountsKeyAdmin.paired_members, journal=state.accounts._journal
        )
        acknowledged = inputs.get("acknowledgeOldMembers") is True
        try:
            if action == ACT_KEY_ROTATE:
                found = keyset.rotate_now(acknowledged)
            elif action == ACT_KEY_RETIRE:
                found = keyset.rotate_and_retire_now(acknowledged)
            elif action == ACT_KEY_AUTO:
                days = str(inputs.get("days") or "").strip().lower()
                if days != OFF and not (
                    days.isascii() and days.isdigit() and len(days) <= MAX_DAYS_DIGITS
                ):
                    raise EnterpriseError("days", TEXT["key_days"])
                found = keyset.set_auto(
                    None if days == OFF else int(days), str(inputs.get("reason") or "")
                )
            else:
                found = keyset.status()
        except KeySetError as error:
            raise EnterpriseError("key", str(error)) from error
        if action != ACT_KEY_STATUS:
            cls.journal(state, "signing-key", admin, action.rsplit(".", 1)[-1])
        return cls.done(TEXT["key"], dict(found))
