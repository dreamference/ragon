"""Company sign-in for local accounts: first sign-in, linking and unlinking (spec §4.1).

The browser round trip is `AccountsEnterpriseFlow`'s. This adds what happens with a proven
identity, through `AccountsEnterpriseLinks`:

* a linked identity signs in to its account, and the session is noted as a company session;
* an unlinked one gets a **pending** first sign-in bound to its browser, and `ragon web` asks for
  the username (`/internal/enterprise/first`);
* a transaction of purpose `link` starts only for a signed-in session that typed its non-empty
  password, asks the provider for a fresh authentication (`max_age=0`) and checks `auth_time`
  against the start.

Nothing is ever matched by name or email.
"""

import urllib.parse
from collections.abc import Callable, Mapping
from typing import Any, Final

from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_flow import (
    RATE_LIMITED,
    AccountsEnterpriseFlow,
    OpenSession,
)
from dreamference.accounts.accounts_enterprise_limiter import LIMIT_START
from dreamference.accounts.accounts_enterprise_link_identity import EnterpriseLinkIdentity
from dreamference.accounts.accounts_enterprise_links import AccountsEnterpriseLinks
from dreamference.accounts.accounts_enterprise_provider import SKEW_S
from dreamference.accounts.accounts_enterprise_store import (
    MODE_OFF,
    SLOT_ACTIVE,
    TRANSACTION_LIFETIME_S,
    AccountsEnterpriseStore,
)
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_step_up import (
    CHANGE_TEXT,
    LOCKED,
    MUST_CHANGE,
    NO_PASSWORD,
    OK,
    AccountsStepUp,
)
from dreamference.accounts.accounts_store import ROLE_ADMIN

PURPOSE_LINK: Final[str] = "link"
FIRST_PATH: Final[str] = "/internal/enterprise/first"
MODE_PATH: Final[str] = "/internal/enterprise/mode"
METHODS_PATH: Final[str] = "/ragon/v1/users/me/sign-in-methods"
# Where `ragon web` sends a browser whose first sign-in waits for a username.
FIRST_RETURN: Final[str] = "/signin?company=new"
LINK_RETURN: Final[str] = "/signin?company=1"
UNLINKED: Final[str] = "no-link"
WRONG_ACCOUNT: Final[str] = "wrong-account"
WRONG_ACCOUNT_TEXT: Final[str] = "That company account is not the one this home serves."
NAME_TAKEN: Final[str] = "name-taken"
READ: Final[str] = "GET"

# (headers) -> (user, session id or None for an API key), or None
Caller = Callable[[dict[str, str]], tuple[dict[str, Any], int | None] | None]


class AccountsEnterpriseMemberFlow(AccountsEnterpriseFlow):
    """The flow of a primary whose identities are linked to accounts."""

    def __init__(
        self,
        state: AccountsEnterpriseStore,
        open_session: OpenSession,
        caller: Caller,
        step_up: AccountsStepUp,
    ) -> None:
        """Binds the flow to the links, the caller check and the password check.

        Args:
            state: The enterprise store.
            open_session: Opens an ordinary session for a user.
            caller: Who a request's credential is.
            step_up: Checks a password typed again, with its lock.
        """
        self.links = AccountsEnterpriseLinks(state)
        super().__init__(state, open_session, identity=EnterpriseLinkIdentity(self.links))
        self.caller = caller
        self.step_up = step_up

    def event(self, event: str, username: str, result: str = "ok") -> None:
        """A journal line with a reason code."""
        self.state.accounts.audit(event, username, "web", result)

    def finish_test(
        self,
        config: dict[str, Any],
        secret: str,
        claims: dict[str, Any],
        refresh: str,
        deadline: float,
    ) -> dict[str, Any]:
        """A test activates nothing while deny records were made with a lost key."""
        self.links.check_key()
        return super().finish_test(config, secret, claims, refresh, deadline)

    # ----- start of a linking ----------------------------------------------------------------

    def signed_in_person(self, headers: dict[str, str], password: str) -> tuple[dict, int]:
        """The session's user, once their non-empty password proved the local side.

        Raises:
            EnterpriseError: `unauthorized`, `no-password`, `locked`, `wrong-password` or `below-policy`.
        """
        user, session_id = self.caller(headers) or ({}, None)
        if session_id is None or user["service"]:
            raise EnterpriseError("unauthorized", "Sign in first.")
        result = self.step_up.check(user["username"], password)
        if result == NO_PASSWORD:
            raise EnterpriseError(
                "no-password",
                "This account has no password to prove it is yours: ask an admin for a"
                " temporary one.",
            )
        if result == LOCKED:
            raise EnterpriseError("locked", "Too many wrong passwords. Try again in ten minutes.")
        if result == MUST_CHANGE:
            raise EnterpriseError("below-policy", CHANGE_TEXT)
        if result != OK:
            raise EnterpriseError("wrong-password", "The password is wrong.")
        if reason := self.state.accounts.policy.problem(password, user["username"]):
            raise EnterpriseError("below-policy", f"Change your password first: {reason}")
        return user, session_id

    def start_link(self, headers: dict[str, str], password: str) -> dict[str, Any]:
        """A `link` transaction for the signed-in person (the local proof comes first)."""
        self.limited(LIMIT_START, self.source_of(headers))
        self.require_on()
        config = self.usable(SLOT_ACTIVE)
        user, session_id = self.signed_in_person(headers, password)
        self.links.mark_review()
        self.links.linkable(user["user_id"])
        made = self.state.begin(PURPOSE_LINK, config["revision"], LINK_RETURN, None)
        self.links.keep_link_request(made["state"], user["user_id"], session_id)
        self.event("oidc-link", user["username"], "started")
        return self.send_to_provider(config, made, max_age=0)

    def start_route(self, headers: dict[str, str], fields: dict[str, Any]) -> tuple[int, dict]:
        """`POST /internal/enterprise/start`, with `link` as a third purpose."""
        if self.text(fields, "purpose") != PURPOSE_LINK:
            return super().start_route(headers, fields)
        try:
            return 200, self.start_link(headers, self.text(fields, "password"))
        except EnterpriseError as error:
            self.event("oidc-link", "-", error.code)
            statuses = {"unauthorized": 401, "locked": 429, "rate-limited": 429,
                        "no-password": 403, "wrong-password": 403, "below-policy": 403}  # fmt: skip
            return self.refusal(statuses.get(error.code, 400), error)

    # ----- the proven identity ---------------------------------------------------------------

    def finish_signin(
        self,
        transaction: dict[str, Any],
        config: Mapping[str, Any],
        claims: dict[str, Any],
        refresh: str,
        handle: str,
    ) -> dict[str, Any]:
        """Signs a linked identity in, links it, or holds its first sign-in."""
        if transaction["purpose"] == PURPOSE_LINK:
            return self.finish_link(transaction, claims, refresh)
        answer = super().finish_signin(transaction, config, claims, refresh, handle)
        if answer["ok"] or answer["reason"] != UNLINKED:
            return answer
        self.links.check_key()
        self.links.refuse_new(claims["iss"], claims["sub"])
        self.usable(SLOT_ACTIVE, transaction["revision"])
        self.links.keep_pending(handle, claims, refresh, config, transaction["return_to"])
        return {
            "ok": True,
            "reason": "first-sign-in",
            "message": "Choose a username.",
            "return_to": FIRST_RETURN,
            "max_age": TRANSACTION_LIFETIME_S,
        }

    def finish_link(
        self, transaction: dict[str, Any], claims: dict[str, Any], refresh: str
    ) -> dict[str, Any]:
        """Links after a fresh authentication at the provider."""
        request = self.links.take_link_request(transaction["state_hash"])
        self.fresh(claims, request["started"])
        user = self.links.link(request, claims, refresh)
        return {
            "ok": True,
            "reason": "ok",
            "message": "Your company account is linked.",
            "username": user["username"],
        }

    def fresh(self, claims: Mapping[str, Any], started: float) -> None:
        """`auth_time` must be no older than the transaction, with the clock tolerance."""
        moment = claims.get("auth_time")
        if isinstance(moment, bool) or not isinstance(moment, (int, float)):
            raise EnterpriseError("no-auth-time", "The provider did not say when you signed in.")
        if moment < started - SKEW_S or moment > self.state.clock() + SKEW_S:
            raise EnterpriseError("stale-login", "Sign in at the provider again to link.")

    # ----- sessions --------------------------------------------------------------------------

    def company_session(self, user: dict[str, Any]) -> dict[str, Any]:
        """Opens a session and notes that the company account opened it."""
        tokens = self.open_session(user)
        session = self.state.accounts.session_for_refresh(tokens["refresh_token"])
        if session is not None:
            self.links.note_session(session["session_id"], user["user_id"])
        return tokens

    def web_session(self, user: dict[str, Any], home: str, *, company: bool) -> tuple[int, dict]:
        """Opens the session of a finished sign-in, for the web page of account `home` when named.

        Args:
            user: The person who signed in.
            home: The user id a `ragon web` serves, when its page asks to be opened too; else empty.
            company: Whether the company account opened the session.

        Returns:
            tuple[int, dict]: 200 with the token set, and with `home` its `browser_cookie`; 403
                without any session when the person is not the one `home` names.
        """
        if home and home != user["user_id"]:
            self.event("oidc-signin", user["username"], WRONG_ACCOUNT)
            return 403, {"error": WRONG_ACCOUNT, "error_description": WRONG_ACCOUNT_TEXT}
        tokens = self.company_session(user) if company else self.open_session(user)
        if home:
            accounts = self.state.accounts
            session = accounts.session_for_refresh(tokens["refresh_token"])
            if session is None:  # ended between the two calls: nothing to remember
                return 400, {"error": "invalid_grant", "error_description": "Sign in again."}
            tokens["browser_cookie"] = accounts.remember_browser(
                session["session_id"], user["user_id"]
            )
        return 200, tokens

    def handoff_route(self, headers: dict[str, str], fields: dict[str, Any]) -> tuple[int, dict]:
        """`POST /internal/enterprise/handoff {handle, browser_home?}`: the sign-in's session, once."""
        del headers
        user_id = self.state.take_handoff(self.text(fields, "handle"))
        user = None if user_id is None else self.state.accounts.user_by_id(user_id)
        if user is None:
            return 400, {"error": "invalid_grant", "error_description": "Sign in again."}
        if user["must_change"] and user["role"] == ROLE_ADMIN:
            # An admin owes a new local password before Admin opens (spec §6.3), company link or not.
            return 400, {"error": "password_change_required", "error_description": CHANGE_TEXT}
        return self.web_session(user, self.text(fields, "browser_home"), company=True)

    def company_on(self) -> bool:
        """Whether a person may start a company sign-in now: the mode is on and the provider set up."""
        try:
            if self.state.mode() == MODE_OFF:
                return False
            self.usable(SLOT_ACTIVE)
        except EnterpriseError:
            return False
        return True

    def is_home(self, host: str) -> bool:
        """Whether `host` (a `host:port`) is not the web origin the provider redirects back to.

        Such a page is a per-account home: it signs in by a home transaction, not the redirect.
        """
        config = self.state.config(SLOT_ACTIVE)
        if not host or config is None:
            return False
        redirect = self.redirect_uri(config, self.state.accounts.primary_name)
        # The default port is the same page with or without it (a browser's Host omits it).
        parts = urllib.parse.urlsplit(redirect)
        default = {"https": 443, "http": 80}.get(parts.scheme)
        try:
            theirs = urllib.parse.urlsplit(f"{parts.scheme}://{host}")
            return (parts.hostname, parts.port or default) != (
                theirs.hostname,
                theirs.port or default,
            )
        except ValueError:
            return True

    def mode_route(self, headers: dict[str, str], fields: dict[str, Any]) -> tuple[int, dict]:
        """`POST /internal/enterprise/mode {host}`: whether the login page shows the company button.

        It says nothing else about the configuration; `home` tells a per-account home at another
        origin to use the home transaction.
        """
        del headers
        enabled = self.company_on()
        return 200, {
            "enabled": enabled,
            "home": enabled and self.is_home(self.text(fields, "host")),
        }

    # ----- first sign-in ---------------------------------------------------------------------

    def first_route(self, headers: dict[str, str], fields: dict[str, Any]) -> tuple[int, dict]:
        """`POST /internal/enterprise/first`: what to show, or, with a username, the account."""
        handle = self.text(fields, "handle")
        username = self.text(fields, "username")
        try:
            # A taken name answers so, which would otherwise let names be guessed freely.
            self.limited(LIMIT_START, self.source_of(headers))
            self.require_on()
            if not username:
                pending = self.links.pending(handle)
                return 200, {name: pending[name] for name in ("label", "suggested", "return_to")}
            user, made = self.links.create_linked(handle, username)
        except EnterpriseError as error:
            if error.code == NAME_TAKEN:
                self.event("oidc-collision", username, error.code)
                return 409, {"error": error.code, "error_description": str(error)}
            self.event("oidc-jit", "-", error.code)
            return self.refusal(429 if error.code == RATE_LIMITED else 400, error)
        if made:
            self.event("oidc-jit", user["username"])
        self.event("oidc-signin", user["username"])
        return 200, self.company_session(user)

    # ----- the person's own sign-in methods --------------------------------------------------

    def methods(self, user: dict[str, Any]) -> dict[str, Any]:
        """What Account, Sign-in methods shows."""
        self.links.mark_review()
        link = self.links.link_for_user(user["user_id"])
        company = None
        if link is not None:
            company = {
                "issuer": link["iss"],
                "subject": self.mask(link["sub"]),
                "created": link["created"],
                "review": bool(link["review"]),
                "suspended": link["suspended"] is not None,
            }
        config = self.state.config(SLOT_ACTIVE)
        return {
            "password": self.step_up.has_password(user["username"]),
            "company": company,
            "label": "" if config is None else config["label"],
            "available": self.state.mode() != MODE_OFF and config is not None,
        }

    def methods_route(self, headers: dict[str, str], fields: dict[str, Any]) -> tuple[int, dict]:
        """`GET` shows the methods; `DELETE {password}` unlinks.

        Returns:
            tuple[int, dict]: 200 with the document, else the status with `code` and `message`.
        """
        found = self.caller(headers)
        if found is None:
            return 401, {"code": "unauthorized", "message": "Sign in first."}
        if found[1] is None or found[0]["service"]:
            return 403, {"code": "forbidden", "message": "A signed-in person's session is needed."}
        if headers.get(":method") == READ:
            return 200, self.methods(found[0])
        try:
            user, _ = self.signed_in_person(headers, self.text(fields, "password"))
            ended = self.links.unlink(user["user_id"])
        except (EnterpriseError, AccountsError) as error:
            code = error.code if isinstance(error, EnterpriseError) else "unlink-refused"
            self.event("oidc-unlink", found[0]["username"], code)
            return 429 if code == LOCKED else 403, {"code": code, "message": str(error)}
        self.event("oidc-unlink", user["username"])
        return 200, {"unlinked": True, "sessions_ended": ended}
