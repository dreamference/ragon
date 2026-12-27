"""What `ragon web`'s page behind an invite or reset link asks (admin UI spec T21, RQ-27.1).

Two loopback routes that the gate and the web server's account relay never pass on. The secret
comes in the body, so no URL, log or referrer holds it, and wrong ones are limited per source as
wrong device codes are (enterprise auth spec §6.1).
"""

from collections.abc import Callable
from http import HTTPStatus
from typing import TYPE_CHECKING, Any, Final

from dreamference.accounts.accounts_invite_error import AccountsInviteError
from dreamference.accounts.invites import INVALID, KIND_INVITE, NAME_TAKEN, TEXT, AccountsInvites

if TYPE_CHECKING:
    from dreamference.accounts.accounts_oauth import AccountsOauth, Answer, Route

OPEN_PATH: Final[str] = "/internal/invite/open"
REDEEM_PATH: Final[str] = "/internal/invite/redeem"
POST: Final[str] = "POST"
INVITE: Final[str] = "invite"
Step = Callable[[dict[str, str]], dict[str, Any]]
# A taken name counts too: an invite is no way to find out who has an account here.
COUNTED: Final[tuple[str, ...]] = (INVALID, NAME_TAKEN)


class AccountsInviteRoutes:
    """The two routes over one `AccountsOauth`."""

    def __init__(self, oauth: "AccountsOauth") -> None:
        """Binds to the primary's handler."""
        self.oauth = oauth
        self.invites = AccountsInvites(oauth.store)

    def routes(self) -> "dict[str, tuple[tuple[str, ...], Route]]":
        """The routes for `AccountsOauth.routes`."""
        return {
            OPEN_PATH: ((POST,), lambda headers, body: self._answer(headers, body, self._open)),
            REDEEM_PATH: ((POST,), lambda headers, body: self._answer(headers, body, self._redeem)),
        }

    def _answer(self, headers: dict[str, str], body: bytes, step: Step) -> "Answer":
        """One step under the limits; every refusal has a code."""
        source = headers[":source"]
        wait = self.oauth.limiter.code_wait(source, INVITE)
        if wait:
            return self.oauth.limits.too_many(wait)
        sent = self.oauth.parse_body(headers, body) or {}
        fields = {
            name: value if isinstance(value := sent.get(name), str) else ""
            for name in ("secret", "username", "password")
        }
        try:
            return HTTPStatus.OK, {}, step(fields)
        except AccountsInviteError as error:
            if error.code in COUNTED:
                self.oauth.limiter.code_failed(source, INVITE)
            return self.oauth.api_error(HTTPStatus.BAD_REQUEST, error.code, str(error))

    def _open(self, fields: dict[str, str]) -> dict[str, Any]:
        """Which form to show: the kind only, never whom the link is for."""
        kind = self.invites.kind_of(fields["secret"])
        if kind is None:
            raise AccountsInviteError(INVALID, TEXT["invite.invalid"])
        return {"kind": kind}

    def _redeem(self, fields: dict[str, str]) -> dict[str, Any]:
        """Makes the account, or sets the new password; who it was is told only now."""
        secret, password = fields["secret"], fields["password"]
        if self._open(fields)["kind"] == KIND_INVITE:
            user = self.invites.redeem(secret, fields["username"], password)
        else:
            user = self.invites.redeem_reset(secret, password)
        return {"username": user["username"], "user_id": user["user_id"]}
