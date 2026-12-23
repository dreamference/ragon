"""What the limiter adds to the primary's routes (enterprise auth spec §6.1).

The rate-limit answers, the pinned-member check behind a secondary's forwarded address, and
the signed-in admin's view of the locked accounts.
"""

from typing import TYPE_CHECKING, Any, Final

from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_limiter import PAIRING
from dreamference.accounts.accounts_store import ROLE_ADMIN
from dreamference.node.node_pairing import NodePairing

if TYPE_CHECKING:
    from dreamference.accounts.accounts_oauth import AccountsOauth, Answer

LOCKS_PATH: Final[str] = "/internal/admin/locks"
RATE_LIMITED_STATUS: Final[int] = 429
GET: Final[str] = "GET"
NOT_VALID: Final[str] = "That pairing code is not valid."


class AccountsLimitRoutes:
    """Limiter answers and routes over one `AccountsOauth`."""

    def __init__(self, oauth: "AccountsOauth") -> None:
        """Binds to the primary's handler."""
        self.oauth = oauth

    def member_key(self, key: str) -> bool:
        """Whether a node key belongs to a pinned member: a live service key of a paired node.

        Registration of a node's service account is open (AUTH open question 10), so the key
        alone is not enough: an admin must also have paired the node here.
        """
        user = self.oauth.store.verify_key(key)
        if user is None or not user["service"]:
            return False
        return any(
            self.oauth.store.service_name(str(record.get("node", ""))) == user["username"]
            for record in NodePairing.paired()
        )

    def sign_in(
        self, source: str, username: str, password: str
    ) -> tuple[dict[str, Any] | None, int]:
        """A password check under the limits.

        Returns:
            tuple[dict[str, Any] | None, int]: The user, or None with the seconds to wait (0 for
                a plain wrong password; nothing is checked while there is a wait).
        """
        limiter = self.oauth.limiter
        wait = limiter.password_wait(source, username)
        if wait:
            return None, wait
        store = self.oauth.store
        # A first password is set only from this machine, as in the browser check.
        user = store.verify_password(
            username, password, client="ragon", may_set=store.loopback_source(source)
        )
        if user is None:
            limiter.password_failed(source, username)
        else:
            limiter.password_succeeded(username)
        return user, 0

    def signup(self, source: str) -> "Answer | None":
        """Admits one account creation, else its 429."""
        wait = self.oauth.limiter.signup_wait(source)
        return self.too_many(wait) if wait else None

    def redeem(self, source: str, code: str, kind: str, identity: str) -> "Answer":
        """A pairing code's redemption under the limits."""
        wait = self.oauth.limiter.code_wait(source, PAIRING)
        if wait:
            return self.after(self.oauth.api_error(400, "invalid_code", NOT_VALID), wait)
        try:
            return 200, {}, self.oauth.bindings.redeem(code, kind, identity)
        except AccountsError as error:
            self.oauth.limiter.code_failed(source, PAIRING)
            return self.oauth.api_error(400, "invalid_code", str(error))

    def too_many(self, wait: int) -> "Answer":
        """The 429 of a rate limit, with `Retry-After`."""
        answer = self.oauth.api_error(RATE_LIMITED_STATUS, "rate_limited", "Too many requests.")
        return self.after(answer, wait)

    @classmethod
    def after(cls, answer: "Answer", wait: int) -> "Answer":
        """A protocol's own refusal, unchanged in shape, with `Retry-After`."""
        return answer[0], {**answer[1], "Retry-After": str(wait)}, answer[2]

    def locks(self, headers: dict[str, str], body: bytes) -> "Answer":
        """Lists the locked accounts, or clears one, for a signed-in admin."""
        found = self.oauth.caller(headers, allow_admin_key=True)
        if found is None:
            return self.oauth.unauthorized()
        user = found[0]
        if user["service"] or user["role"] != ROLE_ADMIN:
            return self.oauth.api_error(403, "forbidden", "Administrator required.")
        if headers[":method"] == GET:
            if not self.oauth.shared_throttle:
                return 200, {}, {"locks": self.oauth.limiter.locks()}
            locks = {}
            for (name,) in self.oauth.store.db.execute(
                "SELECT username_lower FROM users WHERE removed IS NULL AND service = 0"
            ):
                if wait := self.oauth.store.shared_password_lock(name):
                    locks[name] = wait
            return 200, {}, {"locks": locks}
        name = (self.oauth.parse_body(headers, body) or {}).get("username")
        if not isinstance(name, str) or not name:
            return self.oauth.api_error(400, "invalid_request", "Send the username.")
        self.oauth.limiter.unlock(name)
        if self.oauth.shared_throttle:
            with self.oauth.store.db:
                self.oauth.unlocks.clear_shared(name)
        self.oauth.store.audit("unlock", name, "admin-api", "ok")
        return 200, {}, {"unlocked": True}
