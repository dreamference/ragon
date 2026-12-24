"""What Required refuses, asked by the primary's grants (spec §5 points 2 and 3, rulings 6 and 7).

Required is a policy for new sign-ins of people who are not local administrators: their password
grant, account creation, invite redemption into a password account, password reset completion,
and device or Forgejo approval from a password session are refused. Nothing that exists is
ended (ruling 6): refresh, sessions, keys, bindings and pending approvals keep working, and a
local admin signs in with a password in every mode (ruling 7).

Every check here only reads. The mode is a row of `enterprise_state`; a store that never had the
enterprise tables is Off. A value this release does not know reads as Required.
"""

import sqlite3
from typing import Any, Final

from dreamference.accounts.accounts_enterprise_store import (
    MODE_OFF,
    MODE_REQUIRED,
    MODES,
)
from dreamference.accounts.accounts_store import ROLE_ADMIN, AccountsStore

USE_COMPANY: Final[str] = "Use company sign-in."
SUSPENDED: Final[str] = (
    "Your company sign-in suspended this account: sign in with the company account, or ask your"
    " admin."
)
USE_COMPANY_TO_APPROVE: Final[str] = "Use company sign-in to approve."
CREATION_REFUSED_CODE: Final[str] = "company_sign_in_required"
APPROVAL_REFUSED_CODE: Final[str] = "access_denied"
AUDIT_EVENT: Final[str] = "oidc-required"
SUSPENDED_EVENT: Final[str] = "oidc-suspended"
# The `enterprise_state` row with the time of the last step back (seconds since the epoch).
STEPPED_BACK_AT: Final[str] = "stepped_back_at"


class AccountsEnterpriseEnforcement:
    """Read-only checks of the enforcement mode against one account store."""

    @classmethod
    def mode(cls, store: AccountsStore) -> str:
        """The store's mode: Off without enterprise state, Required for an unknown value."""
        try:
            row = store.db.execute(
                "SELECT value FROM enterprise_state WHERE name = 'mode'"
            ).fetchone()
        except sqlite3.OperationalError:  # no enterprise table yet: never switched on
            return MODE_OFF
        if row is None:
            return MODE_OFF
        value = str(row[0])
        return value if value in MODES else MODE_REQUIRED

    @classmethod
    def revision(cls, store: AccountsStore) -> int:
        """The policy revision: 0 until the mode was first changed."""
        try:
            row = store.db.execute(
                "SELECT value FROM enterprise_state WHERE name = 'policy_revision'"
            ).fetchone()
        except sqlite3.OperationalError:
            return 0
        try:
            return int(row[0]) if row else 0
        except ValueError:
            return 0

    @classmethod
    def required(cls, store: AccountsStore) -> bool:
        """Whether Required is in force now."""
        return cls.mode(store) == MODE_REQUIRED

    @classmethod
    def exempt(cls, user: dict[str, Any]) -> bool:
        """A local admin keeps password sign-in (ruling 7); a service account is not a person."""
        return user.get("role") == ROLE_ADMIN or bool(user.get("service"))

    @classmethod
    def refuse(cls, store: AccountsStore, point: str, username: str, client: str) -> bool:
        """Writes the journal line of one refusal under Required; always True.

        Args:
            store: The primary's store.
            point: What was refused (`password`, `create`, `invite`, `reset`, `device`, `forgejo`).
            username: The account concerned, or `-`.
            client: The client kind.

        Returns:
            bool: True, so a caller can `return cls.refuse(...)`.
        """
        store.audit(
            AUDIT_EVENT,
            username or "-",
            client or "-",
            f"refused-{point}-rev-{cls.revision(store)}",
        )
        return True

    @classmethod
    def password_refused(
        cls, store: AccountsStore, user: dict[str, Any], client: str
    ) -> str | None:
        """Why a verified password sign-in of this person is refused (and audited), or None.

        A person the provider suspended is refused in every mode (spec §4.2, tracker #2236);
        Required refuses everyone who is not a local admin.
        """
        if cls.exempt(user):
            return None
        username = str(user.get("username") or "-")
        if store.provider_suspended(str(user["user_id"])):
            store.audit(SUSPENDED_EVENT, username, client or "-", "refused-password")
            return SUSPENDED
        if not cls.required(store):
            return None
        cls.refuse(store, "password", username, client)
        return USE_COMPANY

    @classmethod
    def creation_refused(cls, store: AccountsStore, username: str, client: str) -> bool:
        """Whether making a password account is refused: only the node's first account (an admin)."""
        if not cls.required(store) or store.first_account_open():
            return False
        return cls.refuse(store, "create", username, client)

    @classmethod
    def invite_refused(cls, store: AccountsStore, role: str, username: str) -> bool:
        """Whether redeeming an invite of this role into a password account is refused.

        An invite to the admin role is kept (ruling 7: local admins sign in with a password).
        """
        if role == ROLE_ADMIN or not cls.required(store):
            return False
        return cls.refuse(store, "invite", username, "web")

    @classmethod
    def reset_refused(cls, store: AccountsStore, user: dict[str, Any]) -> bool:
        """Whether completing a password reset of this person is refused."""
        if cls.exempt(user) or not cls.required(store):
            return False
        return cls.refuse(store, "reset", str(user.get("username") or "-"), "web")

    @classmethod
    def company_session(cls, store: AccountsStore, session_id: int | None) -> bool:
        """Whether a session was opened by company sign-in (its method is kept server-side)."""
        if session_id is None:
            return False
        try:
            row = store.db.execute(
                "SELECT 1 FROM enterprise_company_sessions WHERE session_id = ?", (session_id,)
            ).fetchone()
        except sqlite3.OperationalError:
            return False
        return row is not None

    @classmethod
    def approval_refused(
        cls, store: AccountsStore, user: dict[str, Any], session_id: int | None, point: str
    ) -> bool:
        """Whether this session may not approve a device or a Forgejo client (spec §5 point 2).

        Args:
            store: The primary's store.
            user: The signed-in approver.
            session_id: The approver's session.
            point: `device` or `forgejo`, for the journal.

        Returns:
            bool: True when refused: Required, not an admin, and a password session.
        """
        if cls.exempt(user) or not cls.required(store) or cls.company_session(store, session_id):
            return False
        return cls.refuse(store, point, str(user.get("username") or "-"), "web")

    @classmethod
    def stepped_back_at(cls, store: AccountsStore) -> float:
        """When the mode last stepped back (Required to Optional or Off, Optional to Off); 0 if never."""
        try:
            row = store.db.execute(
                "SELECT value FROM enterprise_state WHERE name = ?", (STEPPED_BACK_AT,)
            ).fetchone()
            return float(row[0]) if row else 0.0
        except (sqlite3.OperationalError, ValueError):
            return 0.0

    @classmethod
    def home_cancelled(cls, store: AccountsStore, started_at: float) -> bool:
        """Whether a home's company sign-in, opened at that time, may no longer mint a session.

        Off stops company sign-in; a step back cancels the transactions opened before it (§5).
        """
        return cls.mode(store) == MODE_OFF or started_at <= cls.stepped_back_at(store)
