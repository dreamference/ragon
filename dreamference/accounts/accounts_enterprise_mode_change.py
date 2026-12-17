"""Changing the enforcement mode: a new policy revision (spec §5, rulings 6 and 8).

Every change is a policy revision, made by an admin who passed the existing second step (the
caller checks it: the CLI asks for the password, the Admin API for its step-up), and audited.

- Off to Optional or Required needs an active (tested) provider revision.
- To Required needs the activation conditions of the preview (§5 point 1). Switching to Required
  ends nothing (ruling 6): it only changes what new sign-ins may use.
- Back to Optional or to Off needs an acknowledgement that local sign-in becomes available again
  (or, to Off, that company sign-in stops); the company sign-ins under way are cancelled.

The mode, the revision and the cancellation are written in one transaction.
"""

from typing import Any, Final

from dreamference.accounts.accounts_enterprise_enforcement import (
    STEPPED_BACK_AT,
    AccountsEnterpriseEnforcement,
)
from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_preview import AccountsEnterprisePreview
from dreamference.accounts.accounts_enterprise_store import (
    MODE_OFF,
    MODE_OPTIONAL,
    MODE_REQUIRED,
    MODES,
    SLOT_ACTIVE,
    AccountsEnterpriseStore,
)

AUDIT_EVENT: Final[str] = "oidc-enforcement"
RANK: Final[dict[str, int]] = {MODE_OFF: 0, MODE_OPTIONAL: 1, MODE_REQUIRED: 2}
# The company sign-ins under way: everything but the configuration test's own transactions.
CANCEL: Final[tuple[str, ...]] = (
    "DELETE FROM enterprise_transactions WHERE ticket_hash IS NULL",
    "DELETE FROM enterprise_handoffs",
    "DELETE FROM enterprise_pending",
    "DELETE FROM enterprise_link_requests",
)
ACKNOWLEDGE_TEXT: Final[dict[str, str]] = {
    MODE_OPTIONAL: (
        "Going back to Optional makes local password sign-in available again to everyone with a"
        " password; company sign-ins under way are cancelled. Acknowledge to go on."
    ),
    MODE_OFF: (
        "Switching company sign-in off makes local password sign-in available again and leaves"
        " people without a local password unable to sign in; company sign-ins under way are"
        " cancelled. Acknowledge to go on."
    ),
}


class AccountsEnterpriseModeChange:
    """Moves a primary between Off, Optional and Required."""

    def __init__(
        self, state: AccountsEnterpriseStore, preview: AccountsEnterprisePreview | None = None
    ) -> None:
        """Binds the change to a primary's enterprise state and its activation preview."""
        self.state = state
        self.preview = preview or AccountsEnterprisePreview(state)

    def change(self, mode: str, admin: str, acknowledge: bool, client: str) -> dict[str, Any]:
        """Switches the mode for an admin who passed the second step.

        Args:
            mode: `off`, `optional` or `required`.
            admin: The admin's username (proved by the caller's second step).
            acknowledge: Whether the admin acknowledged what a step down makes available.
            client: Where the change came from, for the journal (`cli`, `admin-api`).

        Returns:
            dict[str, Any]: `mode`, `previous`, `revision`, `changed` and `cancelled` (the company
                sign-ins under way that were cancelled).

        Raises:
            EnterpriseError: For an unknown mode, a missing provider revision, unmet activation
                conditions or a missing acknowledgement; nothing is changed then.
        """
        if mode not in MODES:
            raise EnterpriseError("bad-mode", f"The mode is one of {', '.join(MODES)}.")
        previous = self.state.mode()
        revision = AccountsEnterpriseEnforcement.revision(self.state.accounts)
        if mode == previous:
            return {
                "mode": mode,
                "previous": previous,
                "revision": revision,
                "changed": False,
                "cancelled": 0,
            }
        if mode != MODE_OFF and self.state.config(SLOT_ACTIVE) is None:
            raise EnterpriseError("not-configured", "Pass `ragon-admin node sso test` first.")
        if mode == MODE_REQUIRED:
            blockers = self.preview.preview()["blockers"]
            if blockers:
                raise EnterpriseError(
                    "not-ready",
                    "Required cannot be switched on: "
                    + " ".join(blocker["text"] for blocker in blockers),
                )
        stepping_down = RANK[mode] < RANK[previous]
        if stepping_down and not acknowledge:
            raise EnterpriseError("acknowledge", ACKNOWLEDGE_TEXT[mode])
        revision += 1
        cancelled = 0
        db = self.state.db
        cancels = [sql for sql in CANCEL if self.has_table(sql.split()[2])] if stepping_down else []
        with db:
            db.execute("INSERT OR REPLACE INTO enterprise_state VALUES ('mode', ?)", (mode,))
            db.execute(
                "INSERT OR REPLACE INTO enterprise_state VALUES ('policy_revision', ?)",
                (str(revision),),
            )
            for statement in cancels:
                cancelled += db.execute(statement).rowcount
            if stepping_down:  # the home transactions live in the service's memory: it reads this
                db.execute(
                    "INSERT OR REPLACE INTO enterprise_state VALUES (?, ?)",
                    (STEPPED_BACK_AT, repr(self.state.clock())),
                )
        self.state.accounts.audit(
            AUDIT_EVENT,
            admin,
            client,
            f"mode-{mode}-from-{previous}-rev-{revision}-cancelled-{cancelled}",
        )
        return {
            "mode": mode,
            "previous": previous,
            "revision": revision,
            "changed": True,
            "cancelled": cancelled,
        }

    def has_table(self, name: str) -> bool:
        """Whether the store has a table (the link tables come with the first link service)."""
        return (
            self.state.db.execute(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?", (name,)
            ).fetchone()
            is not None
        )
