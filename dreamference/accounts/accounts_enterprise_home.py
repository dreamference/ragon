"""Company sign-in for a per-account home at another origin (enterprise sign-in §3).

A home's browser cannot take the provider round trip: the callback and its cookie belong to the
primary's origin. The home instead opens a **home transaction**: a code bound to the hash of the
home's own server-side handle (a cookie only that browser holds) and to the home's origin. The
person completes it in the primary's browser: signs in there, in any way the primary allows, checks
the code and the requesting home, and approves it with the ordinary device approval. The home then
fetches the token set once, with its handle and from its origin. The code lives five minutes, is
taken once, and a wrong handle, a wrong origin, a denial or an expiry yields nothing. The home's
server matches the live user to the account it serves before it sets any session.

The routes are loopback-only like the rest of `/internal/enterprise/`.
"""

import hashlib
from typing import Any, Final

from dreamference.accounts.accounts_device import POLL_INTERVAL_S, AccountsDevice
from dreamference.accounts.accounts_enterprise_enforcement import AccountsEnterpriseEnforcement
from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_flow import PEER_HEADER, RATE_LIMITED
from dreamference.accounts.accounts_enterprise_limiter import LIMIT_HOME_TAKE, LIMIT_START
from dreamference.accounts.accounts_enterprise_member_flow import AccountsEnterpriseMemberFlow

HOME_START_PATH: Final[str] = "/internal/enterprise/home/start"
HOME_TAKE_PATH: Final[str] = "/internal/enterprise/home/take"
MIN_HANDLE: Final[int] = 24


class AccountsEnterpriseHome:
    """The home transaction over the device table."""

    def __init__(self, flow: AccountsEnterpriseMemberFlow, device: AccountsDevice) -> None:
        """Binds the transaction to the company flow (limiter, session opener) and the table."""
        self.flow = flow
        self.device = device

    @classmethod
    def digest(cls, handle: str) -> str:
        """The stored form of a handle: the table never holds it."""
        return hashlib.sha256(handle.encode()).hexdigest()

    def refusal(self, error: EnterpriseError) -> tuple[int, dict[str, Any]]:
        """The answer for a refusal; a rate limit is 429."""
        status = 429 if error.code == RATE_LIMITED else 400
        return status, {"error": error.code, "error_description": str(error)}

    def start_route(self, headers: dict[str, str], fields: dict[str, Any]) -> tuple[int, dict]:
        """`POST /internal/enterprise/home/start {handle, origin}` -> the code to enter at the primary."""
        handle, origin = self.flow.text(fields, "handle"), self.flow.text(fields, "origin")
        try:
            self.flow.limited(LIMIT_START, headers.get(PEER_HEADER, ""))
            self.flow.require_on()
            if len(handle) < MIN_HANDLE or not origin:
                raise EnterpriseError("invalid", "A home needs its handle and origin.")
        except EnterpriseError as error:
            return self.refusal(error)
        entry = self.device.start_home(self.digest(handle), origin)
        return 200, {
            "user_code": self.device.display_code(entry.user_code),
            "verification_uri": self.device.verification_uri,
            "expires_in": int(entry.expires_at - self.device.clock()),
            "interval": POLL_INTERVAL_S,
        }

    def take_route(self, headers: dict[str, str], fields: dict[str, Any]) -> tuple[int, dict]:
        """`POST /internal/enterprise/home/take {handle, origin}`: pending, refused, or the token set once."""
        handle, origin = self.flow.text(fields, "handle"), self.flow.text(fields, "origin")
        try:
            self.flow.limited(LIMIT_HOME_TAKE, headers.get(PEER_HEADER, ""))
        except EnterpriseError as error:
            return self.refusal(error)
        word, entry = self.device.take_home(self.digest(handle), origin)
        if entry is not None and AccountsEnterpriseEnforcement.home_cancelled(
            self.flow.state.accounts, entry.created_at
        ):
            word, entry = "invalid_grant", None  # Off, or opened before a step back (§5)
        if entry is None or entry.user is None:
            return 400, {"error": word, "error_description": f"The home sign-in answered {word}."}
        user = self.flow.state.accounts.user_by_id(entry.user)
        if user is None or user.get("service"):
            return 400, {"error": "invalid_grant", "error_description": "Sign in again."}
        # Approved from a company session: recorded as one, so an unlink ends it like any other.
        # Approved from a password session (Optional, or an admin): a password session (§5).
        return 200, (
            self.flow.company_session(user) if entry.company else self.flow.open_session(user)
        )
