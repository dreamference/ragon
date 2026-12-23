"""The browser's authorization-code round trip with the customer's provider (spec §3).

`ragon web` owns the two browser addresses (`/auth/enterprise/start` and
`/auth/enterprise/callback`) and the cookie; it passes each step here over loopback, under
`/internal/enterprise/`, which neither the gate, the web proxy nor a secondary forwards. A
transaction has one of two purposes:

* `test`: started with the one-time ticket `ragon-admin node sso test` prints. A pass activates
  the staged configuration. It never makes an account, changes a role or opens a session.
* `signin`: asks `EnterpriseIdentity` for the local user and, for one, opens an ordinary
  session when that browser asks, once. Tokens are never in a URL.
"""

import base64
import hashlib
import secrets
import time
from collections.abc import Callable, Mapping
from typing import Any, Final

from dreamference.accounts.accounts_enterprise_assignment import MISSING, EnterpriseAssignment
from dreamference.accounts.accounts_enterprise_enforcement import AccountsEnterpriseEnforcement
from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_http import BUDGET_S, EnterpriseHttp
from dreamference.accounts.accounts_enterprise_identity import EnterpriseIdentity
from dreamference.accounts.accounts_enterprise_limiter import (
    LIMIT_CALLBACK,
    LIMIT_START,
    EnterpriseLimiter,
)
from dreamference.accounts.accounts_enterprise_provider import PROVIDER_IO_SCOPE, EnterpriseProvider
from dreamference.accounts.accounts_enterprise_refusal import EnterpriseRefusal
from dreamference.accounts.accounts_enterprise_store import (
    MODE_OFF,
    SLOT_ACTIVE,
    SLOT_STAGED,
    TRANSACTION_LIFETIME_S,
    AccountsEnterpriseStore,
)
from dreamference.accounts.accounts_source import AccountsSource
from dreamference.config.airgapped_resolver import AirgappedResolver

PURPOSE_TEST: Final[str] = "test"
PURPOSE_SIGNIN: Final[str] = "signin"
START_PATH: Final[str] = "/internal/enterprise/start"
CALLBACK_PATH: Final[str] = "/internal/enterprise/callback"
HANDOFF_PATH: Final[str] = "/internal/enterprise/handoff"
REDIRECT_PATH: Final[str] = "/auth/enterprise/callback"
# Where a finished sign-in may send the browser; nothing else is accepted.
RETURN_TARGETS: Final[tuple[str, ...]] = (
    "/signin?company=1",
    "/device?company=1",
    "/?company=1",
)
CLIENT_ID_WEB: Final[str] = "ragon-web"
MACHINE: Final[str] = "browser"
CANCELLED: Final[str] = "access_denied"
RATE_LIMITED: Final[str] = "rate-limited"
ID_TOKEN: Final[str] = "id_token"
AIRGAPPED_OFF: Final[str] = "off"
SHOWN_ENDS: Final[int] = 2

# (user) -> the token set of a new session
OpenSession = Callable[[dict[str, Any]], dict[str, Any]]


class AccountsEnterpriseFlow:
    """Starts and finishes sign-in transactions for one primary."""

    def __init__(
        self,
        state: AccountsEnterpriseStore,
        open_session: OpenSession,
        provider: EnterpriseProvider | None = None,
        identity: EnterpriseIdentity | None = None,
        limiter: EnterpriseLimiter | None = None,
    ) -> None:
        """Binds the flow to its state and to the hooks (`identity`, `limiter`)."""
        self.state = state
        self.open_session = open_session
        self.provider = provider or EnterpriseProvider(EnterpriseHttp(self.airgapped))
        self.identity = identity or EnterpriseIdentity()
        self.limiter = limiter or EnterpriseLimiter()
        self.assignment = EnterpriseAssignment(state)

    @classmethod
    def airgapped(cls) -> bool:
        """Air-gap mode, as `ragon` resolves it."""
        return AirgappedResolver.level() != AIRGAPPED_OFF

    @classmethod
    def redirect_uri(cls, config: Mapping[str, Any], primary_name: str) -> str:
        """The one callback: the configured web origin, or the primary's `ragon web`."""
        origin = config.get("web_origin") or f"https://{primary_name}.local:3100"
        return origin.rstrip("/") + REDIRECT_PATH

    def usable(self, slot: str, revision: int | None = None) -> dict[str, Any]:
        """A revision that may be used: complete, approved and, when named, still current."""
        config = self.state.config(slot)
        if config is None or (revision is not None and config["revision"] != revision):
            raise EnterpriseError("changed", "The company sign-in settings changed; start again.")
        if not config["approved"] or not config["client_id"] or not config["sealed_secret"]:
            raise EnterpriseError("not-configured", "Company sign-in is not fully configured.")
        return config

    def require_on(self) -> None:
        """Refused while company sign-in is off."""
        if self.state.mode() == MODE_OFF:
            raise EnterpriseError("off", "Company sign-in is not switched on.")

    def limited(self, point: str, source: str) -> None:
        """Asks the limiter before anything is looked up or contacted."""
        wait = self.limiter.admit(point, source)
        if wait > 0:
            raise EnterpriseError(RATE_LIMITED, f"Too many attempts; try again in {wait} s.", wait)

    @classmethod
    def source_of(cls, headers: dict[str, str]) -> str:
        """The source the service resolved for this request (spec §6.1)."""
        return headers.get(":source") or AccountsSource.of(headers)

    @classmethod
    def refusal(cls, status: int, error: EnterpriseError) -> tuple[int, dict]:
        """A refused call's answer; a limited one also says when to try again."""
        retry = {"retry_after": error.wait} if error.wait else {}
        return status, {"error": error.code, "error_description": str(error), **retry}

    # ----- start ----------------------------------------------------------------------------

    def start(
        self, purpose: str, source: str, ticket: str = "", return_to: str = ""
    ) -> dict[str, Any]:
        """Creates a transaction.

        Args:
            purpose: `signin`, or `test` with its ticket.
            source: The browser's address, for the limiter.
            ticket: The one-time test ticket.
            return_to: A registered return target; empty for the first one.

        Returns:
            dict[str, Any]: `authorization_url`, the browser `handle` for its cookie and the
            cookie's `max_age`.
        """
        self.limited(LIMIT_START, source)
        target = return_to or RETURN_TARGETS[0]
        if target not in RETURN_TARGETS:
            raise EnterpriseError("return-target", "That return address is not registered.")
        ticket_hash = None
        if purpose == PURPOSE_TEST:
            revision = self.state.use_ticket(ticket) if ticket else None
            if revision is None:
                raise EnterpriseError("ticket", "The test link is used or has expired.")
            config = self.usable(SLOT_STAGED if self.state.config(SLOT_STAGED) else SLOT_ACTIVE,
                                 revision)  # fmt: skip
            ticket_hash = self.state.digest(ticket)
        elif purpose == PURPOSE_SIGNIN:
            self.require_on()
            config = self.usable(SLOT_ACTIVE)
        else:
            raise EnterpriseError("purpose", "Unknown sign-in purpose.")
        made = self.state.begin(purpose, config["revision"], target, ticket_hash)
        return self.send_to_provider(config, made)

    def send_to_provider(
        self, config: dict[str, Any], made: dict[str, str], max_age: int | None = None
    ) -> dict[str, Any]:
        """The redirect of a begun transaction, with its browser handle.

        Args:
            config: The revision the transaction uses.
            made: What `begin` made.
            max_age: 0 asks the provider for a fresh authentication.

        Returns:
            dict[str, Any]: As `start`.
        """
        endpoint = config["endpoints"]["authorization_endpoint"]
        if self.airgapped():
            EnterpriseHttp.require_local_destination(endpoint)
        challenge = (
            base64.urlsafe_b64encode(hashlib.sha256(made["verifier"].encode()).digest())
            .decode()
            .rstrip("=")
        )
        url = self.provider.authorization_url(
            endpoint,
            config["client_id"],
            self.redirect_uri(config, self.state.accounts.primary_name),
            made["state"],
            made["nonce"],
            challenge,
        )
        return {
            "authorization_url": url if max_age is None else f"{url}&max_age={max_age:d}",
            "handle": made["handle"],
            "max_age": TRANSACTION_LIFETIME_S,
        }

    # ----- callback -------------------------------------------------------------------------

    def callback(self, fields: dict[str, str], handle: str, source: str) -> dict[str, Any]:
        """Finishes a transaction; it is consumed whatever the answer is.

        Args:
            fields: The callback's `state`, `code`, `error` and `iss`.
            handle: The browser handle from the cookie.
            source: The browser's address, for the limiter.

        Returns:
            dict[str, Any]: `ok`, `purpose`, `reason`, `message`, `return_to` and, for a
            passed test, the masked `identity`.
        """
        purpose = PURPOSE_SIGNIN
        transaction: dict[str, Any] | None = None
        try:
            self.limited(LIMIT_CALLBACK, source)
            transaction = self.state.consume(fields.get("state", ""))
            if transaction is None:
                raise EnterpriseError("unknown-state", "This sign-in was used or has expired.")
            purpose = transaction["purpose"]
            answer = self.finish(transaction, fields, handle)
        except EnterpriseError as error:
            answer = {"ok": False, "reason": error.code, "message": str(error)}
            if error.wait:
                answer["retry_after"] = error.wait
        answer = {"purpose": purpose, "return_to": RETURN_TARGETS[0], **answer}
        self.audit(purpose, answer.get("username", "-"), "ok" if answer["ok"] else answer["reason"])
        answer.pop("username", None)
        if purpose == PURPOSE_TEST and transaction is not None:
            self.state.record_test(
                transaction["ticket_hash"],
                {name: answer.get(name) for name in ("ok", "reason", "message", "identity")},
            )
        return answer

    def audit(self, purpose: str, username: str, result: str) -> None:
        """The journal's line: who, which step and a reason code; never a payload."""
        self.state.accounts.audit(f"oidc-{purpose}", username, "web", result)

    def finish(
        self, transaction: dict[str, Any], fields: dict[str, str], handle: str
    ) -> dict[str, Any]:
        """The checks and the exchange of a consumed transaction."""
        if not handle or not secrets.compare_digest(
            self.state.digest(handle), transaction["handle_hash"]
        ):
            raise EnterpriseError("wrong-browser", "This sign-in was started in another browser.")
        purpose = transaction["purpose"]
        config = self._callback_config(purpose, transaction["revision"])
        if fields.get("error"):
            code = "cancelled" if fields["error"] == CANCELLED else "provider-error"
            raise EnterpriseError(code, "The provider did not complete the sign-in.")
        if fields.get("iss") and fields["iss"] != config["issuer"]:
            raise EnterpriseError("wrong-issuer", "The answer came from another issuer.")
        if not fields.get("code"):
            raise EnterpriseError("no-code", "The provider sent no code.")
        deadline = time.monotonic() + BUDGET_S
        secret = self.state.client_secret(config)
        policy = self._provider_policy()
        tokens = self.provider.token_request(
            config,
            secret,
            {
                "grant_type": "authorization_code",
                "code": fields["code"],
                "redirect_uri": self.redirect_uri(config, self.state.accounts.primary_name),
                "code_verifier": transaction["verifier"],
            },
            deadline,
        )
        claims = self.provider.validate_id_token(
            tokens.get("id_token"), config, transaction["nonce"], deadline
        )
        refresh = tokens.get("refresh_token")
        refresh = refresh if isinstance(refresh, str) and refresh else ""
        assignment = self.assignment.setting()
        found = EnterpriseAssignment.judge(
            assignment,
            self.provider,
            config,
            claims,
            tokens.get("access_token"),
            deadline,
        )
        self._check_provider_policy(purpose, config, assignment, policy)
        if purpose == PURPOSE_TEST:
            result = self.finish_test(config, secret, claims, refresh, deadline)
            result["identity"]["assignment"] = found
            return result
        if found == MISSING:
            raise EnterpriseError(
                "unassigned", "This company account is not assigned to Ragon at the provider."
            )
        return self.finish_signin(transaction, config, claims, refresh, handle)

    def _callback_config(self, purpose: str, revision: int) -> dict[str, Any]:
        if purpose != PURPOSE_TEST:
            self.require_on()
            return self.usable(SLOT_ACTIVE, revision)
        slot = SLOT_STAGED if self.state.config(SLOT_STAGED) else SLOT_ACTIVE
        return self.usable(slot, revision)

    def _provider_policy(self) -> int | None:
        if PROVIDER_IO_SCOPE.get() is None:
            return None
        return AccountsEnterpriseEnforcement.revision(self.state.accounts)

    def _check_provider_policy(
        self,
        purpose: str,
        config: dict[str, Any],
        assignment: tuple[str, str] | None,
        policy: int | None,
    ) -> None:
        if policy is None:
            return
        if (
            config != self._callback_config(purpose, config["revision"])
            or assignment != self.assignment.setting()
            or policy != self._provider_policy()
        ):
            raise EnterpriseError("changed", "The company sign-in settings changed; start again.")

    def finish_test(
        self,
        config: dict[str, Any],
        secret: str,
        claims: dict[str, Any],
        refresh: str,
        deadline: float,
    ) -> dict[str, Any]:
        """One provider refresh proves offline access; then the tested revision is the active one."""
        if not refresh:
            raise EnterpriseError(
                "no-refresh-token",
                "The provider issued no refresh token: allow offline_access for this client.",
            )
        assignment = self.assignment.setting()
        policy = self._provider_policy()
        renewed = self.provider.token_request(
            config, secret, {"grant_type": "refresh_token", "refresh_token": refresh}, deadline
        )
        if ID_TOKEN in renewed:
            again = self.provider.validate_id_token(renewed["id_token"], config, None, deadline)
            subject = again["sub"]
        else:
            subject = self.provider.userinfo_subject(
                config, str(renewed.get("access_token", "")), deadline
            )
        if subject != claims["sub"]:
            raise EnterpriseError("subject-changed", "The refresh named another person.")
        self._check_provider_policy(PURPOSE_TEST, config, assignment, policy)
        if not self.state.activate(config):
            raise EnterpriseError("changed", "The settings changed during the test; test again.")
        return {
            "ok": True,
            "reason": "ok",
            "message": "The test passed.",
            "identity": {"issuer": config["issuer"], "subject": self.mask(claims["sub"])},
        }

    def finish_signin(
        self,
        transaction: dict[str, Any],
        config: Mapping[str, Any],
        claims: dict[str, Any],
        refresh: str,
        handle: str,
    ) -> dict[str, Any]:
        """Notes the local user; this browser then fetches an ordinary session, once."""
        user = self.identity.resolve_user(claims["iss"], claims["sub"], claims)
        if isinstance(user, EnterpriseRefusal):
            return {"ok": False, "reason": user.code, "message": user.message}
        if user.get("service"):
            return {"ok": False, "reason": "service-account", "message": "Not a person's account."}
        if refresh:
            self.identity.store_provider_refresh(claims["iss"], claims["sub"], refresh)
        self.state.keep_handoff(handle, str(user["user_id"]))
        return {
            "ok": True,
            "reason": "ok",
            "message": "Signed in.",
            "return_to": transaction["return_to"],
            "username": user["username"],
        }

    @classmethod
    def mask(cls, subject: str) -> str:
        """A subject as it may be shown: its ends only."""
        return (
            f"{subject[:SHOWN_ENDS]}…{subject[-SHOWN_ENDS:]}"
            if len(subject) > SHOWN_ENDS * 2
            else "…"
        )

    # ----- the routes `ragon web` calls -------------------------------------------------------

    def start_route(self, headers: dict[str, str], fields: dict[str, Any]) -> tuple[int, dict]:
        """`POST /internal/enterprise/start`."""
        try:
            return 200, self.start(
                self.text(fields, "purpose") or PURPOSE_SIGNIN,
                self.source_of(headers),
                self.text(fields, "ticket"),
                self.text(fields, "return_to"),
            )
        except EnterpriseError as error:
            self.audit("start", "-", error.code)
            status = 429 if error.code == RATE_LIMITED else 400
            return self.refusal(status, error)

    def callback_route(self, headers: dict[str, str], fields: dict[str, Any]) -> tuple[int, dict]:
        """`POST /internal/enterprise/callback`: the query arrives as a body, never in a URL."""
        query = {name: self.text(fields, name) for name in ("state", "code", "error", "iss")}
        return 200, self.callback(query, self.text(fields, "handle"), self.source_of(headers))

    def handoff_route(self, headers: dict[str, str], fields: dict[str, Any]) -> tuple[int, dict]:
        """`POST /internal/enterprise/handoff`: opens the session of a finished sign-in, once."""
        del headers
        user_id = self.state.take_handoff(self.text(fields, "handle"))
        accounts = self.state.accounts
        user = None if user_id is None else accounts.user_by_id(user_id)
        if user is None:
            return 400, {"error": "invalid_grant", "error_description": "Sign in again."}
        return 200, self.open_session(user)

    @classmethod
    def text(cls, fields: dict[str, Any], name: str) -> str:
        """A string field, else empty."""
        value = fields.get(name)
        return value if isinstance(value, str) else ""
