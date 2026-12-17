"""The optional assignment claim (spec §4.2, owner follow-up of 12-16).

Some providers keep answering a refresh after a person is unassigned from the application
(Keycloak does). An admin may name a claim, and the value it must carry (a role the application
assigns); when set, a person whose ID token (or userinfo) lacks it is *not assigned*: refused at
sign-in, and a *no* at the re-check. It only decides access, never a role: roles stay local.
Off by default.
"""

from collections.abc import Mapping
from typing import Any, Final

from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_provider import EnterpriseProvider
from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore

STATE_CLAIM: Final[str] = "assignment_claim"
STATE_VALUE: Final[str] = "assignment_value"
OFF: Final[str] = "off"
PRESENT: Final[str] = "present"
MISSING: Final[str] = "missing"
MAX_TEXT: Final[int] = 100


class EnterpriseAssignment:
    """The setting and the check."""

    def __init__(self, state: AccountsEnterpriseStore) -> None:
        """Reads and writes the setting in the enterprise state."""
        self.state = state

    def setting(self) -> tuple[str, str] | None:
        """The claim name (dotted for a nested claim) and the required value, or None."""
        name = self.state.state(STATE_CLAIM)
        return (name, self.state.state(STATE_VALUE)) if name else None

    def configure(self, name: str, value: str) -> None:
        """Sets the claim; the caller has checked the second step.

        Raises:
            EnterpriseError: `bad-claim` for an empty or oversized name or value.
        """
        if not (0 < len(name) <= MAX_TEXT and 0 < len(value.strip()) <= MAX_TEXT) or any(
            ch.isspace() for ch in name
        ):
            raise EnterpriseError("bad-claim", "Give a claim name and the value it must carry.")
        self.state.set_state(STATE_CLAIM, name)
        self.state.set_state(STATE_VALUE, value)

    def clear(self) -> None:
        """Turns the check off."""
        self.state.set_state(STATE_CLAIM, "")
        self.state.set_state(STATE_VALUE, "")

    @classmethod
    def carries(cls, claims: Mapping[str, Any], name: str, value: str) -> bool:
        """Whether the claim (dotted path) equals the value or lists it."""
        found: Any = claims
        for part in name.split("."):
            if not isinstance(found, Mapping) or part not in found:
                return False
            found = found[part]
        if isinstance(found, list):
            return value in found
        return isinstance(found, str) and found == value

    @classmethod
    def judge_claims(cls, wanted: tuple[str, str] | None, claims: Mapping[str, Any]) -> str:
        """`off`, `present` or `missing` from claims already in hand."""
        if wanted is None:
            return OFF
        return PRESENT if cls.carries(claims, *wanted) else MISSING

    @classmethod
    def judge(
        cls,
        wanted: tuple[str, str] | None,
        provider: EnterpriseProvider,
        config: dict[str, Any],
        claims: Mapping[str, Any],
        access: object,
        deadline: float,
    ) -> str:
        """`off`, `present` or `missing`: the ID token first, then userinfo.

        Raises:
            EnterpriseError: When userinfo is needed and it cannot be asked or does not answer
                for the same subject; a failure is never `missing`.
        """
        found = cls.judge_claims(wanted, claims)
        if found != MISSING:
            return found
        if not isinstance(access, str) or not access:
            raise EnterpriseError("no-access-token", "The answer had no access token for userinfo.")
        info = provider.userinfo_claims(config, access, deadline, claims.get("sub"))
        return cls.judge_claims(wanted, info)
