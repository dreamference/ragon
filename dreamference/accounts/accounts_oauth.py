"""The primary's OAuth and account routes (specs/DREAMFERENCE_AUTH.md §5.1-§5.4, §5.6, §9, §10).

A pure handler: method, path, headers and body in; status, headers and JSON body out. The HTTP
server around it is `AccountsService`. `/oauth/*` errors use RFC 6749's shape (`error`,
`error_description`); `/ragon/v1/*` errors use the vendor's shape of §10. No answer and no log line
carries a password, a token or a key, and a sign-in failure never says which half was wrong.
"""

import base64
import binascii
import contextlib
import hmac
import json
import re
import sqlite3
import urllib.parse
from collections.abc import Callable
from http import HTTPStatus
from typing import Any, Final

from dreamference.accounts.accounts_bindings import MAX_PAGE, AccountsBindings
from dreamference.accounts.accounts_control_watch import AccountsControlWatch
from dreamference.accounts.accounts_device import GRANT_AUTH_CODE, GRANT_DEVICE, AccountsDevice
from dreamference.accounts.accounts_enterprise_enforcement import (
    APPROVAL_REFUSED_CODE,
    CREATION_REFUSED_CODE,
    USE_COMPANY,
    USE_COMPANY_TO_APPROVE,
)
from dreamference.accounts.accounts_enterprise_enforcement import (
    AccountsEnterpriseEnforcement as Enforcement,
)
from dreamference.accounts.accounts_enterprise_flow import (
    CALLBACK_PATH,
    HANDOFF_PATH,
    START_PATH,
)
from dreamference.accounts.accounts_enterprise_home import (
    HOME_START_PATH,
    HOME_TAKE_PATH,
    AccountsEnterpriseHome,
)
from dreamference.accounts.accounts_enterprise_member_flow import (
    FIRST_PATH,
    METHODS_PATH,
    MODE_PATH,
    AccountsEnterpriseMemberFlow,
)
from dreamference.accounts.accounts_enterprise_rate import EnterpriseRate
from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore
from dreamference.accounts.accounts_error import AccountsError
from dreamference.accounts.accounts_forgejo_client import CLIENT_ID_PREFIX, AccountsForgejoClient
from dreamference.accounts.accounts_invite_routes import AccountsInviteRoutes
from dreamference.accounts.accounts_jwt import ACCESS_LIFETIME_S, RAGON_AUTH_CLAIM, AccountsJwt
from dreamference.accounts.accounts_limit_routes import LOCKS_PATH, AccountsLimitRoutes
from dreamference.accounts.accounts_limiter import DEVICE, AccountsLimiter
from dreamference.accounts.accounts_limiter import LOCKED as LIMIT_LOCKED
from dreamference.accounts.accounts_plugin_mirror import AccountsPluginMirror
from dreamference.accounts.accounts_remote_policy import (
    FEEDBACK_PATH,
    SITE_ROLE,
    UPDATE_PATH,
    AccountsRemotePolicy,
)
from dreamference.accounts.accounts_scim import ROOT as SCIM_ROOT
from dreamference.accounts.accounts_scim import AccountsScim
from dreamference.accounts.accounts_source import (
    LOCAL_HEADER,
    LOCAL_MARK,
    LOCAL_SOURCE,
    AccountsSource,
)
from dreamference.accounts.accounts_step_up import (
    CHANGE_TEXT,
    LOCKED,
    MUST_CHANGE,
    NO_PASSWORD,
    OK,
    AccountsStepUp,
)
from dreamference.accounts.accounts_step_up import (
    TEXT as STEP_UP_TEXT,
)
from dreamference.accounts.accounts_store import (
    KEY_PREFIX,
    MAX_ADMIN_KEY_LIFE,
    PUBLIC_WEB_MACHINE,
    ROLE_ADMIN,
    AccountsStore,
)
from dreamference.accounts.accounts_unlocks import AccountsUnlocks
from dreamference.accounts.accounts_usage import AccountsUsage
from dreamference.accounts.accounts_user_admin import NAMED_PATH, AccountsUserAdmin
from dreamference.accounts.groups import GROUPS_FILE, AccountsGroups
from dreamference.accounts.lifecycle import AccountLifecycle
from dreamference.accounts.refresh_rotation import RefreshRotation
from dreamference.accounts.usage import WEB_CLIENT_ID, UsageCounters
from dreamference.node.join_transport import (
    PAIRING_APPROVE_PATH,
    PAIRING_COMPLETE_PATH,
    PAIRING_MESSENGER_PATH,
    PAIRING_PREPARE_PATH,
    PAIRING_REQUESTS_PATH,
    PAIRING_STATUS_PATH,
)
from dreamference.node.pairing_requests import PairingRequests

WEB_SURFACE: Final[str] = "web"
PASSWORD_SURFACE: Final[str] = "x-ragon-password-surface"
BROWSER_HOME: Final[str] = "browser_home"
SERVED_ACCOUNT: Final[str] = "served_account"
REMOTE_EMPTY_PASSWORD: Final[str] = (
    "An empty password works only on the node itself. Choose a new one there, "
    "or ask an administrator for a one-time password."
)
RETRY_AFTER: Final[str] = "Retry-After"
GRANT_PASSWORD: Final[str] = "password"
GRANT_REFRESH: Final[str] = "refresh_token"
GRANT_SESSION_REASON: Final[str] = "session_reason"
JSON_TYPE: Final[str] = "application/json"
RESERVED_CLIENT: Final[str] = WEB_CLIENT_ID


def reserved_lookalike(client_id: str) -> bool:
    """Whether a client id spells the reserved one differently (case, spaces): refused everywhere."""
    return client_id != RESERVED_CLIENT and client_id.strip().lower() == RESERVED_CLIENT


BEARER_REALM: Final[str] = 'Bearer realm="ragon"'
ME_PATH: Final[str] = "/ragon/v1/users/me"
PLACEMENT_GROUP_QUERY: Final[str] = "include=placement_group"
# The web and model-gate account proxies do not forward these loopback routes.
ADMIN_IDENTITY_PATH: Final[str] = "/internal/admin/identity"
ADMIN_KEYS_PATH: Final[str] = "/internal/admin/keys"
USERS_PATH: Final[str] = "/ragon/v1/users"
SIGNAL_KIND: Final[str] = "signal"
# Under sign-in-methods: tells the launcher to send the password with the Signal pairing request.
SIGNAL_PASSWORD_CAPABILITY: Final[str] = "signal_pairing_password"
BINDINGS_PATH: Final[str] = "/ragon/v1/bindings"
NODES_PATH: Final[str] = "/ragon/v1/nodes"
USAGE_PATH: Final[str] = "/ragon/v1/usage"
SETUP_PATH: Final[str] = "/ragon/v1/setup"
FORGEJO_CLIENTS_PATH: Final[str] = NODES_PATH + "/forgejo"
AUTHORIZE_PATH: Final[str] = "/oauth/authorize"
# The login page on the primary's `ragon web` that serves Forgejo's authorization step (§14.4).
WEB_PORT_ON_PRIMARY: Final[int] = 3100
# The page Codex's device client tells a person to open, `{issuer}/codex/device`.
DEVICE_PAGE_PATH: Final[str] = "/codex/device"
SECRET_HASH: Final[re.Pattern[str]] = re.compile(r"^[0-9a-f]{64}$")
# The one redirect URI a node's Forgejo may register: its `ragon` source's callback behind the
# node's own `ragon web` (`http(s)://<name>.local:3100/forge/user/oauth2/ragon/callback`, <name>
# one DNS label). Anything else (another host, port or path, userinfo, a query) is refused (§14.2).
FORGEJO_CALLBACK: Final[re.Pattern[str]] = re.compile(
    r"https?://[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?\.local:3100"
    r"/forge/user/oauth2/ragon/callback"
)
BASIC_SCHEME: Final[str] = "basic"
RESPONSE_TYPE_CODE: Final[str] = "code"
CHALLENGE_S256: Final[str] = "S256"
QUERY_MARK: Final[str] = "?"
DECISION_DENY: Final[str] = "deny"
# `LOCAL_HEADER` is set by the gate, only for a peer on the node's own loopback (it drops any
# copy a client sends): the first account is made on the node itself (AUTH §8.6).
MAX_DAYS: Final[int] = 366
NODE_ID: Final[re.Pattern[str]] = re.compile(r"^[0-9a-fA-F-]{8,64}$")
SESSION_PATH: Final[re.Pattern[str]] = re.compile(r"^/ragon/v1/users/me/sessions/(\d+)$")
ADMIN_KEY_NAME: Final[re.Pattern[str]] = re.compile(r"[a-z0-9][a-z0-9-]{0,62}")
KEY_HASH: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{64}")
KEY_PATH: Final[re.Pattern[str]] = re.compile(r"^/ragon/v1/users/me/keys/([^/]+)$")
# A key named only `.` or `..` as a URL can carry it, as Admin's own route has it: a client's URL
# library folds the dots away. No key name has a `~`.
DOT_NAMES: Final[dict[str, str]] = {"~1": ".", "~2": ".."}
# A self-minted key's name: the characters `/apikey` sends (slash.rs `name_ok`), no escaping.
# A name made only of dots is refused: browsers normalise `.` and `..` out of the revoke path.
KEY_NAME: Final[re.Pattern[str]] = re.compile(r"^(?!\.+$)[A-Za-z0-9._-]{1,64}$")
DEFAULT_KEY_NAME: Final[str] = "default"
# Parameter names that carry a credential: never accepted in a URL (§10).
SECRET_PARAMS: Final[frozenset[str]] = frozenset(
    {
        "password",
        "new_password",
        "refresh_token",
        "access_token",
        "id_token",
        "token",
        "api_key",
        "api-key",
        "key",
    }
)
TRUE_WORDS: Final[frozenset[str]] = frozenset({"1", "true", "yes", "on"})
SIGNIN_FAILED: Final[str] = "The username or the password is wrong."
BEARER_SCHEME: Final[str] = "bearer"
GET: Final[str] = "GET"
POST: Final[str] = "POST"
DELETE: Final[str] = "DELETE"

Answer = tuple[int, dict[str, str], Any]
Route = Callable[[dict[str, str], bytes], Answer]


class AccountsOauth:
    """Answers `/oauth/*`, `/.well-known/*` and `/ragon/v1/users*` for one primary."""

    def __init__(  # noqa: PLR0913 - service options have independent defaults
        self,
        store: AccountsStore,
        signer: AccountsJwt,
        log: Callable[[str], None] | None = None,
        device: AccountsDevice | None = None,
        on_first: Callable[[], None] | None = None,
        limiter: AccountsLimiter | None = None,
        *,
        shared_throttle: bool = False,
    ) -> None:
        """Binds the handler to its store and signer.

        Args:
            store: The account store.
            signer: The primary's token signer (it knows the node id and the primary's name).
            log: Receives operational lines (never a secret); defaults to nowhere.
            device: The table of device and authorization codes; one is made when absent.
            on_first: Runs once the node's first account exists (it makes the node the primary).
            limiter: The legacy sign-in lockout and other rate limits; created when None.
            shared_throttle: Use the same stored password throttle for every password client.
        """
        self.store = store
        self.shared_throttle = shared_throttle
        self.signer = signer
        self.log = log or (lambda _line: None)
        self.on_first = on_first or (lambda: None)
        issuer = signer.issuer.rstrip("/")
        web = urllib.parse.urlsplit(issuer)
        self.web_root = f"{web.scheme}://{web.hostname}:{WEB_PORT_ON_PRIMARY}"
        self.device = device or AccountsDevice(
            issuer, f"{self.web_root}/device", forgejo=store.forgejo_client
        )
        self.unlocks = AccountsUnlocks(store)
        self.unlocks.reset_locks()
        self.limiter = limiter or AccountsLimiter(
            store.audit, unlocks=self.unlocks.count, lock_note=self.unlocks.note_lock
        )
        self.limits = AccountsLimitRoutes(self)
        self.device.on_cancel = lambda: store.audit(DEVICE, "-", "-", LIMIT_LOCKED)
        self.remote_policy = AccountsRemotePolicy(self)
        self.bindings = AccountsBindings(store)
        self.step_up = AccountsStepUp(store, log=self.log)
        self.usage = AccountsUsage(store)
        self.usage_counters = UsageCounters(store)
        self.rotation = RefreshRotation(store)
        self.plugins = AccountsPluginMirror(self)
        self.pairing = PairingRequests(store)
        # The fixed routes: path -> (the methods allowed, the answer).
        self.routes: dict[str, tuple[tuple[str, ...], Route]] = {
            "/.well-known/jwks.json": ((GET,), lambda _h, _b: (200, {}, self.signer.jwks())),
            "/.well-known/openid-configuration": (
                (GET,),
                lambda _h, _b: (200, {}, self.discovery()),
            ),
            "/oauth/browser/session": ((POST, DELETE), self.browser_session),
            "/oauth/token": ((POST,), self.token),
            AUTHORIZE_PATH: ((GET,), lambda headers, _b: self.authorize_redirect(headers)),
            AUTHORIZE_PATH + "/info": ((GET,), lambda headers, _b: self.authorize_info(headers)),
            AUTHORIZE_PATH + "/approve": ((POST,), self.authorize_approve),
            "/oauth/device/approve": ((POST,), self.device_approve),
            "/oauth/revoke": ((POST,), self.revoke),
            "/oauth/userinfo": ((GET, POST), lambda headers, _b: self.userinfo(headers)),
            "/api/accounts/deviceauth/usercode": ((POST,), self.codex_usercode),
            "/api/accounts/deviceauth/token": ((POST,), self.codex_poll),
            DEVICE_PAGE_PATH: ((GET,), self.codex_device_page),
            "/oauth/device/code": ((POST,), self.standard_code),
            USERS_PATH: ((GET, POST), self.users_root),
            ADMIN_IDENTITY_PATH: ((GET,), lambda headers, _body: self.admin_identity(headers)),
            ADMIN_KEYS_PATH: ((GET, POST, DELETE), self.admin_keys),
            LOCKS_PATH: ((GET, DELETE), self.limits.locks),
            SETUP_PATH: ((GET,), lambda headers, _b: (200, {}, self.setup(headers))),
            FEEDBACK_PATH: ((GET, POST), self.remote_policy.feedback_route),
            UPDATE_PATH: ((GET, POST), self.remote_policy.update_route),
            NODES_PATH: ((POST,), self.register_node),
            PAIRING_REQUESTS_PATH: ((GET, POST, DELETE), self.pairing_queue),
            PAIRING_STATUS_PATH: ((POST,), self.pairing_status),
            PAIRING_APPROVE_PATH: ((POST,), self.pairing_approve),
            PAIRING_PREPARE_PATH: ((POST,), self.pairing_completion),
            PAIRING_COMPLETE_PATH: ((POST,), self.pairing_completion),
            PAIRING_MESSENGER_PATH: ((POST,), self.pairing_messenger),
            FORGEJO_CLIENTS_PATH: ((POST,), self.register_forgejo),
            BINDINGS_PATH: ((GET, POST), self.bindings_root),
            BINDINGS_PATH + "/redeem": ((POST,), self.redeem_binding),
            USAGE_PATH: ((GET,), self.usage_read),
            "/internal/usage/web-sessions": ((POST,), self.web_session_usage),
            USAGE_PATH + "/unauthenticated": ((GET, POST), self.usage_unauthenticated),
        }
        # An administrator's read-only watch of a remote-control host (ruling S23).
        self.control_watch = AccountsControlWatch(self)
        self.routes.update(self.control_watch.routes())
        # The page behind an invite or reset link.
        self.routes.update(AccountsInviteRoutes(self).routes())
        # Company sign-in; `enterprise.identity` is where other work plugs in.
        self.enterprise = AccountsEnterpriseMemberFlow(
            AccountsEnterpriseStore(store),
            lambda user: self.new_session(user, "ragon-web", "browser"),
            caller=self.caller,
            step_up=self.step_up,
        )
        self.enterprise.limiter = EnterpriseRate(self.limiter)
        self.scim = AccountsScim(self.enterprise.state)
        self.routes[FIRST_PATH] = ((POST,), self.enterprise_route(self.enterprise.first_route))
        self.home = AccountsEnterpriseHome(self.enterprise, self.device)
        self.routes[HOME_START_PATH] = ((POST,), self.enterprise_route(self.home.start_route))
        self.routes[HOME_TAKE_PATH] = ((POST,), self.enterprise_route(self.home.take_route))
        self.routes["/oauth/device/lookup"] = ((POST,), self.device_lookup)
        self.routes[MODE_PATH] = ((POST,), self.enterprise_route(self.enterprise.mode_route))
        self.routes[METHODS_PATH] = ((GET, DELETE), self.sign_in_methods)
        self.device.cancelled = self.enterprise.links.cancelled
        for path, step in (
            (START_PATH, self.enterprise.start_route),
            (CALLBACK_PATH, self.enterprise.callback_route),
            (HANDOFF_PATH, self.enterprise.handoff_route),
        ):
            self.routes[path] = ((POST,), self.enterprise_route(step))

    def enterprise_route(self, step: Callable[[dict[str, str], dict], tuple[int, dict]]) -> Route:
        """A loopback enterprise route: a JSON body in, a JSON answer out."""

        def answer(headers: dict[str, str], body: bytes) -> Answer:
            status, document = step(headers, self.parse_body(headers, body) or {})
            wait = document.get("retry_after")
            return (
                self.limits.after((status, {}, document), wait) if wait else (status, {}, document)
            )

        return answer

    def sign_in_methods(self, headers: dict[str, str], body: bytes) -> Answer:
        """`/ragon/v1/users/me/sign-in-methods`, with this surface's error shape."""
        status, document = self.enterprise.methods_route(
            headers, self.parse_body(headers, body) or {}
        )
        if status == HTTPStatus.OK:
            if headers.get(":method") == GET:
                document[SIGNAL_PASSWORD_CAPABILITY] = True
            return status, {}, document
        if status == HTTPStatus.UNAUTHORIZED:
            return self.unauthorized()
        return self.api_error(status, document["code"], document["message"])

    # ----- shapes -------------------------------------------------------------------------

    @classmethod
    def oauth_error(cls, status: int, code: str, description: str) -> Answer:
        """An RFC 6749 error answer."""
        return status, {}, {"error": code, "error_description": description}

    @classmethod
    def api_error(cls, status: int, code: str, message: str) -> Answer:
        """A §10 error answer; a 401 carries `WWW-Authenticate`."""
        headers = {"WWW-Authenticate": BEARER_REALM} if status == HTTPStatus.UNAUTHORIZED else {}
        body = {
            "error": {
                "message": message,
                "type": "invalid_request_error",
                "param": None,
                "code": code,
            }
        }
        return status, headers, body

    @classmethod
    def unauthorized(cls) -> Answer:
        """The §10 401 for a missing, invalid, expired or revoked credential."""
        return cls.api_error(401, "invalid_api_key", "Incorrect API key provided.")

    @classmethod
    def parse_body(cls, headers: dict[str, str], body: bytes) -> dict[str, Any] | None:
        """Reads a JSON or form-encoded body into a flat dict.

        Args:
            headers: The request headers, names lower-case.
            body: The raw body.

        Returns:
            dict[str, Any] | None: The fields (an empty value kept), or None when unreadable.
        """
        kind = headers.get("content-type", "").split(";", 1)[0].strip().lower()
        try:
            text = body.decode("utf-8")
        except UnicodeDecodeError:
            return None
        if kind == JSON_TYPE or (not kind and text.lstrip().startswith("{")):
            try:
                parsed = json.loads(text) if text.strip() else {}
            except ValueError:
                return None
            return parsed if isinstance(parsed, dict) else None
        pairs = urllib.parse.parse_qsl(text, keep_blank_values=True)
        return dict(pairs)

    @classmethod
    def query_has_secret(cls, path: str) -> bool:
        """True when the URL's query names a credential parameter (§10)."""
        query = urllib.parse.urlsplit(path).query
        names = {name.lower() for name, _ in urllib.parse.parse_qsl(query, keep_blank_values=True)}
        return bool(names & SECRET_PARAMS)

    @classmethod
    def is_true(cls, value: object) -> bool:
        """Reads a flag sent as JSON true or as a form word."""
        return value is True or (isinstance(value, str) and value.strip().lower() in TRUE_WORDS)

    # ----- tokens -------------------------------------------------------------------------

    def token_set(
        self,
        user: dict[str, Any],
        client_id: str,
        machine: str,
        session_id: int,
        refresh_token: str,
    ) -> dict[str, Any]:
        """The answer of every successful grant (§5.4)."""
        claims = self.signer.claims(user, client_id, session_id, machine)
        if client_id.startswith(CLIENT_ID_PREFIX):
            claims.update(self.forgejo_claims(user))
        token = self.signer.sign(claims)
        return {
            "id_token": token,
            "access_token": token,
            "refresh_token": refresh_token,
            "expires_in": ACCESS_LIFETIME_S,
            "token_type": "Bearer",
        }

    def new_session(self, user: dict[str, Any], client_id: str, machine: str) -> dict[str, Any]:
        """Opens a session for the user and answers its token set."""
        refresh, session_id = self.store.open_session(user["username"], client_id, machine)
        self.sample_usage(user["user_id"])
        return self.token_set(user, client_id, machine, session_id, refresh)

    def sample_usage(self, user_id: str | None = None) -> None:
        """Observes account peaks without failing an already committed sign-in or key change."""
        try:
            self.usage_counters.sample(user_id)
        except sqlite3.Error as error:
            self.store.db.rollback()
            self.log(f"usage sample will retry: {type(error).__name__}")

    # ----- routing ------------------------------------------------------------------------

    def handle(self, method: str, path: str, headers: dict[str, str], body: bytes) -> Answer:
        """Answers one request.

        Args:
            method: The HTTP method.
            path: The request target, query included.
            headers: The headers, names lower-case.
            body: The raw body.

        Returns:
            Answer: Status, extra headers and the JSON body.
        """
        target = urllib.parse.urlsplit(path)
        route = target.path.rstrip("/") or "/"
        if route == SCIM_ROOT or route.startswith(SCIM_ROOT + "/"):
            return self.scim.handle(method, target, headers.get("authorization", ""), body)
        if self.query_has_secret(path):
            return self.unauthorized()
        # Pseudo-headers (as HTTP/2 has them, so no real header collides) carry what a route needs.
        headers = {
            **headers,
            ":method": method,
            ":query": target.query,
            ":path": route,
        }
        headers[":source"] = AccountsSource.of(headers, self.limits.member_key)
        fixed = self.routes.get(route)
        if fixed is not None:
            return self._answer_fixed(route, fixed, method, headers, body)
        if route.startswith(BINDINGS_PATH + "/"):
            return self.only(method, DELETE) or self.remove_binding(
                headers, route[len(BINDINGS_PATH) + 1 :]
            )
        if route == ME_PATH or route.startswith((ME_PATH + "/", NAMED_PATH)):
            named = route.startswith(NAMED_PATH)
            handler = AccountsUserAdmin(self).handle if named else self.me
            return handler(method, route, headers, body)
        return (
            self.plugins.handle(method, route, headers)
            if AccountsPluginMirror.handles(route)
            else self.api_error(404, "unknown_url", f"Unknown path {route}.")
        )

    def _answer_fixed(
        self,
        route: str,
        fixed: tuple[tuple[str, ...], Route],
        method: str,
        headers: dict[str, str],
        body: bytes,
    ) -> Answer:
        pairing_route = route in (
            PAIRING_REQUESTS_PATH,
            PAIRING_STATUS_PATH,
            PAIRING_APPROVE_PATH,
            PAIRING_PREPARE_PATH,
            PAIRING_COMPLETE_PATH,
            PAIRING_MESSENGER_PATH,
        )
        if pairing_route and not self.pairing.enabled():
            return self.api_error(404, "unknown_url", "Node pairing requests are unavailable.")
        allowed, answer = fixed
        return self.only(method, *allowed) or answer(headers, body)

    @classmethod
    def only(cls, method: str, *allowed: str) -> Answer | None:
        """A 405 unless the method is one of `allowed`."""
        if method in allowed:
            return None
        status, headers, body = cls.api_error(
            405, "method_not_allowed", f"{method} is not allowed here."
        )
        return status, {**headers, "Allow": ", ".join(allowed)}, body

    def discovery(self) -> dict[str, Any]:
        """The OpenID Connect discovery document."""
        issuer = self.signer.issuer
        return {
            "issuer": issuer,
            "authorization_endpoint": f"{self.web_root}{AUTHORIZE_PATH}",
            "token_endpoint": f"{issuer}/oauth/token",
            "revocation_endpoint": f"{issuer}/oauth/revoke",
            "userinfo_endpoint": f"{issuer}/oauth/userinfo",
            "jwks_uri": f"{issuer}/.well-known/jwks.json",
            "grant_types_supported": [
                GRANT_PASSWORD,
                GRANT_REFRESH,
                GRANT_DEVICE,
                GRANT_AUTH_CODE,
            ],
            "device_authorization_endpoint": f"{issuer}/oauth/device/code",
            "response_types_supported": ["code"],
            "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": ["RS256"],
            "token_endpoint_auth_methods_supported": [
                "none",
                "client_secret_basic",
                "client_secret_post",
            ],
            "scopes_supported": ["openid", "profile", "email", "offline_access"],
            "claims_supported": ["sub", "email", "name", "preferred_username", "nickname"],
        }

    # ----- /oauth/token -------------------------------------------------------------------

    def token(self, headers: dict[str, str], body: bytes) -> Answer:
        """The grants of §5.4, form-encoded or JSON."""
        fields = self.parse_body(headers, body)
        if fields is None:
            return self.oauth_error(400, "invalid_request", "The body is not JSON or a form.")
        basic = self.basic_client(headers)
        if basic is not None:  # client_secret_basic (RFC 6749 §2.3.1), as Forgejo sends it
            fields.setdefault("client_id", basic[0])
            fields.setdefault("client_secret", basic[1])
        grant = fields.get("grant_type")
        source = headers.get(":source", LOCAL_SOURCE)
        if grant == GRANT_PASSWORD and PASSWORD_SURFACE in headers:
            # This mark can only restrict a grant. The relay supplies it from its connection.
            fields["surface"] = "web"
            if headers[PASSWORD_SURFACE] != WEB_SURFACE:
                source = "unknown"
        handlers = {
            GRANT_PASSWORD: lambda sent: self.password_grant(sent, source, request_headers=headers),
            GRANT_REFRESH: self.refresh_grant,
            GRANT_SESSION_REASON: self.session_reason_grant,
            GRANT_DEVICE: self.device_code_grant,
            GRANT_AUTH_CODE: self.auth_code_grant,
        }
        if grant in handlers:
            return handlers[grant](fields)
        if not grant:
            return self.oauth_error(400, "invalid_request", "grant_type is missing.")
        return self.oauth_error(400, "unsupported_grant_type", "This grant type is not supported.")

    @classmethod
    def text_fields(cls, fields: dict[str, Any], *names: str) -> list[str] | None:
        """The named fields as strings, or None when one is missing or not a string."""
        values = [fields.get(name) for name in names]
        if any(not isinstance(value, str) for value in values):
            return None
        return [str(value) for value in values]

    def browser_session(self, headers: dict[str, str], _body: bytes) -> Answer:
        """Checks only the web device cookie, returning no OAuth credentials."""
        cookie = self.credential(headers)
        account = (
            self.store.browser_account(cookie, revoke=headers.get(":method") == DELETE)
            if cookie
            else None
        )
        return (200, {}, {"user_id": account}) if account else self.unauthorized()

    def password_grant(
        self,
        fields: dict[str, Any],
        source: str = LOCAL_SOURCE,
        *,
        request_headers: dict[str, str] | None = None,
    ) -> Answer:
        """Signs in with a username and password (possibly empty); `create` makes the account."""
        values = self.text_fields(fields, "username", "password", "client_id")
        if values is None or reserved_lookalike(values[2]):
            return self.oauth_error(
                400, "invalid_request", "username, password and a valid client_id are required."
            )
        username, password, client_id = values
        if not password and (
            fields.get("machine") == PUBLIC_WEB_MACHINE or not self.store.loopback_source(source)
        ):
            return self.oauth_error(400, "invalid_grant", REMOTE_EMPTY_PASSWORD)
        if request_headers is not None and self.is_true(fields.get("create")):
            refused = self.first_account_refused(request_headers)
            if refused is not None:
                return self.oauth_error(403, "first_account_on_node", refused)
        browser_or_desktop = client_id == RESERVED_CLIENT or fields.get("surface") in (
            "desktop",
            "web",
        )
        answer = self._password_session(
            fields, source, username, password, client_id, browser_or_desktop
        )
        if browser_or_desktop or self.shared_throttle:
            status, headers, result = answer
            outcome = "ok" if status == HTTPStatus.OK else result.get("error", "refused")
            self.store.audit(
                "signin",
                username,
                "web" if browser_or_desktop else "ragon",
                "rate-limited" if RETRY_AFTER in headers else outcome,
            )
        return answer

    def _password_session(
        self,
        fields: dict[str, Any],
        source: str,
        username: str,
        password: str,
        client_id: str,
        browser_or_desktop: bool,
    ) -> Answer:
        """Applies account policy before issuing a session for this client."""
        machine = str(fields.get("machine") or "")
        if self.is_true(fields.get("create")):
            refused = self.create_for_grant(source, username, password)
            if refused is not None:
                return refused
        if self.shared_throttle:
            user, wait = self.store.password_sign_in(username, password, source, shared=True)
        elif browser_or_desktop:
            user, wait = self.store.browser_password(username, password, source)
        else:
            user, wait = self.limits.sign_in(source, username, password)
        said = (
            SIGNIN_FAILED
            if user is None
            else Enforcement.password_refused(self.store, user, client_id)
        )
        if user is None or said:
            refusal = self.oauth_error(400, "invalid_grant", said or SIGNIN_FAILED)
            return self.limits.after(refusal, wait) if wait else refusal
        return self._finish_password_session(fields, user, client_id, machine, empty=not password)

    def _finish_password_session(
        self,
        fields: dict[str, Any],
        user: dict[str, Any],
        client_id: str,
        machine: str,
        *,
        empty: bool,
    ) -> Answer:
        """Applies the served-account and password-change rules before issuing tokens."""
        enrolling = client_id == RESERVED_CLIENT and BROWSER_HOME in fields
        if enrolling and (
            fields[BROWSER_HOME] != user["user_id"] or self.is_true(fields.get("create"))
        ):
            return self.oauth_error(HTTPStatus.FORBIDDEN, "wrong_account", SIGNIN_FAILED)
        if empty and (
            fields.get("surface") == WEB_SURFACE or SERVED_ACCOUNT in fields or enrolling
        ):
            served = fields.get(SERVED_ACCOUNT, fields.get(BROWSER_HOME))
            if client_id != RESERVED_CLIENT or served != user["user_id"]:
                return self.oauth_error(HTTPStatus.FORBIDDEN, "wrong_account", SIGNIN_FAILED)
        if user["must_change"]:
            changed = self.change_required(user, fields.get("new_password"), empty=empty)
            if isinstance(changed, tuple):
                return changed
            user = changed
        if not enrolling and not empty:
            return 200, {}, self.new_session(user, client_id, machine)
        session_machine = "Browser" if enrolling else machine
        try:
            refresh, sid = self.store.open_session(
                user["username"], client_id, session_machine, expected_user_id=user["user_id"]
            )
        except AccountsError:
            return self.oauth_error(HTTPStatus.FORBIDDEN, "wrong_account", SIGNIN_FAILED)
        tokens = self.token_set(user, client_id, session_machine, sid, refresh)
        if enrolling:
            tokens["browser_cookie"] = self.store.remember_browser(sid, user["user_id"])
        self.sample_usage(user["user_id"])
        return 200, {}, tokens

    def change_required(
        self, user: dict[str, Any], new_password: object, *, empty: bool = False
    ) -> "Answer | dict[str, Any]":
        """The new-password step of a must-change account (reset, below policy or empty password).

        Returns:
            The 400 `password_change_required` answer while no `new_password` came, an error answer
            when it is refused, else the user with the flag cleared.
        """
        if not isinstance(new_password, str):
            return (
                400,
                {},
                {
                    "error": "password_change_required",
                    "error_description": "Choose a new password to sign in.",
                },
            )
        try:
            self.store.set_password(
                user["username"], new_password, empty_user_id=user["user_id"] if empty else None
            )
        except AccountsError as error:
            return self.oauth_error(400, "invalid_request", str(error))
        return {**user, "must_change": False}

    def create_for_grant(self, source: str, username: str, password: str) -> Answer | None:
        """The account a password grant with `create` makes first; None once it exists."""
        limited = self.limits.signup(source) or (
            self.oauth_error(400, "invalid_grant", USE_COMPANY)
            if Enforcement.creation_refused(self.store, username, "ragon")
            else None
        )
        if limited:
            return limited
        first = self.store.first_account_open()
        try:
            self.store.create_user(username, password)
        except AccountsError as error:
            return self.oauth_error(400, "invalid_request", str(error))
        if first:
            self.first_made()
        return None

    def session_reason_grant(self, fields: dict[str, Any]) -> Answer:
        """Answers only the end reason proved by the refresh credential (CHAT SW-4)."""
        token = fields.get("refresh_token")
        reason = (
            self.store.session_end_reason(token, rotating=True)
            if isinstance(token, str) and token
            else None
        )
        headers = {"Cache-Control": "no-store"}
        if reason is None:
            return 404, headers, {}
        return 200, headers, {"reason": reason}

    def refresh_grant(self, fields: dict[str, Any]) -> Answer:
        """Codex's refresh: a new access and id token and a successor refresh token (rotation)."""
        values = self.text_fields(fields, "refresh_token")
        if values is None or not values[0]:
            return self.oauth_error(400, "invalid_request", "refresh_token is required.")
        client_id = fields.get("client_id")

        def client_of(session_client: str) -> str:
            return client_id if isinstance(client_id, str) and client_id else session_client

        def accept(session_client: str) -> bool:
            # Only ragon web's own password grant opens a ragon-web session. Checked before the
            # token rotates, so a refused refresh does not spend it.
            client = client_of(session_client)
            return not reserved_lookalike(client) and not (
                client == RESERVED_CLIENT and session_client != RESERVED_CLIENT
            )

        session = self.rotation.redeem(values[0], accept)
        if session is None:
            self.store.audit("refresh", "-", "ragon", "invalid_grant")
            return self.oauth_error(400, "invalid_grant", "The refresh token is not valid.")
        client = client_of(session["client_id"])
        answer = self.token_set(
            session["user"],
            client,
            session["machine"],
            session["session_id"],
            session["refresh_token"],
        )
        return 200, {}, answer

    # ----- device authorization (§5.5) ----------------------------------------------------

    def reserved_client_refused(self) -> Answer:
        """The device flow never opens a session for the client ragon web signs in with."""
        return self.oauth_error(
            400, "unauthorized_client", "This client cannot use the device flow."
        )

    def codex_usercode(self, headers: dict[str, str], body: bytes) -> Answer:
        """Codex's `POST /api/accounts/deviceauth/usercode`."""
        fields = self.parse_body(headers, body)
        values = None if fields is None else self.text_fields(fields, "client_id")
        if values is None:
            return self.oauth_error(400, "invalid_request", "client_id is required.")
        if values[0] == RESERVED_CLIENT or reserved_lookalike(values[0]):
            return self.reserved_client_refused()
        wait = self.limiter.device_start_wait(headers.get(":source", LOCAL_SOURCE))
        if wait:
            return self.limits.too_many(wait)
        return 200, {}, self.device.codex_usercode(values[0])

    def codex_device_page(self, _headers: dict[str, str], _body: bytes) -> Answer:
        """`GET /codex/device`: the page Codex names, on the primary's `ragon web` (AUTH §5.5)."""
        return 302, {"Location": self.device.verification_uri}, {}

    def codex_poll(self, headers: dict[str, str], body: bytes) -> Answer:
        """Codex's `POST /api/accounts/deviceauth/token`: 403 while pending."""
        fields = self.parse_body(headers, body)
        values = None if fields is None else self.text_fields(fields, "device_auth_id", "user_code")
        if values is None:
            return self.oauth_error(400, "invalid_request", "device_auth_id and user_code needed.")
        status, answer = self.device.codex_poll(values[0], values[1])
        return status, {}, answer

    def standard_code(self, headers: dict[str, str], body: bytes) -> Answer:
        """RFC 8628's `POST /oauth/device/code`."""
        fields = self.parse_body(headers, body)
        values = None if fields is None else self.text_fields(fields, "client_id")
        if values is None:
            return self.oauth_error(400, "invalid_request", "client_id is required.")
        if values[0] == RESERVED_CLIENT or reserved_lookalike(values[0]):
            return self.reserved_client_refused()
        return 200, {}, self.device.standard_code(values[0])

    def device_code_grant(self, fields: dict[str, Any]) -> Answer:
        """The device-code grant: the RFC's pending words, then the token set."""
        values = self.text_fields(fields, "device_code", "client_id")
        if values is None:
            return self.oauth_error(400, "invalid_request", "device_code and client_id needed.")
        if values[1] == RESERVED_CLIENT or reserved_lookalike(values[1]):
            return self.reserved_client_refused()
        word, entry = self.device.device_grant(values[0], values[1])
        if entry is None or entry.user is None:
            return self.oauth_error(400, word, f"The device sign-in answered {word}.")
        user = self.store.user_by_id(entry.user)
        if user is None:
            return self.oauth_error(400, "invalid_grant", "The account no longer exists.")
        return 200, {}, self.new_session(user, entry.client_id, entry.machine)

    def auth_code_grant(self, fields: dict[str, Any]) -> Answer:
        """The authorization-code grant: Codex's device client and the Forgejo client only."""
        values = self.text_fields(fields, "code", "redirect_uri", "client_id")
        if values is None:
            return self.oauth_error(
                400, "invalid_request", "code, redirect_uri and client_id are required."
            )
        verifier = fields.get("code_verifier")
        secret = fields.get("client_secret")
        error, row = self.device.redeem(
            values[0],
            values[2],
            values[1],
            verifier if isinstance(verifier, str) else "",
            secret if isinstance(secret, str) else "",
        )
        if row is None:
            return self.oauth_error(400, "invalid_grant", error or "The code is not valid.")
        user = self.store.user_by_id(row.user)
        if user is None:
            return self.oauth_error(400, "invalid_grant", "The account no longer exists.")
        return 200, {}, self.new_session(user, row.client_id, row.machine)

    # ----- /oauth/revoke ------------------------------------------------------------------

    def revoke(self, headers: dict[str, str], body: bytes) -> Answer:
        """RFC 7009 with Codex's body: a refresh or access token ends its session."""
        fields = self.parse_body(headers, body)
        token = None if fields is None else fields.get("token")
        if not isinstance(token, str) or not token:
            return self.oauth_error(400, "invalid_request", "token is required.")
        claims = self.signer.verify(token)
        if claims is not None:
            sid = claims.get(RAGON_AUTH_CLAIM, {}).get("sid")
            if isinstance(sid, int):
                self.store.revoke_sessions(str(claims.get("sub")), sid, reason="signed_out")
        else:
            self.store.revoke_refresh_token(token, rotating=True)
        self.store.audit("revoke", "-", "ragon", "ok")
        return 200, {}, {}

    # ----- bearer -------------------------------------------------------------------------

    @classmethod
    def credential(cls, headers: dict[str, str]) -> str | None:
        """The credential of `Authorization: Bearer` or `api-key`, if any."""
        auth = headers.get("authorization", "")
        scheme, _, value = auth.partition(" ")
        if scheme.lower() == BEARER_SCHEME and value.strip():
            return value.strip()
        key = headers.get("api-key", "").strip()
        return key or None

    def caller(
        self, headers: dict[str, str], *, allow_admin_key: bool = False
    ) -> tuple[dict[str, Any], int | None] | None:
        """The signed-in user and their session id (None for an API key), or None."""
        credential = self.credential(headers)
        if credential is None:
            return None
        if credential.startswith(KEY_PREFIX):
            user = self.store.verify_key(credential, allow_admin=allow_admin_key)
            return None if user is None else (user, None)
        claims = self.signer.verify(credential)
        if claims is None:
            return None
        sid = claims.get(RAGON_AUTH_CLAIM, {}).get("sid")
        user_id = str(claims.get("sub"))
        if not isinstance(sid, int) or not self.store.session_alive(sid, user_id):
            return None
        user = self.store.user_by_id(user_id)
        return None if user is None else (user, sid)

    def userinfo(self, headers: dict[str, str]) -> Answer:
        """OpenID Connect userinfo for the bearer of a token."""
        found = self.caller(headers)
        if found is None:
            return self.unauthorized()
        user = found[0]
        info: dict[str, Any] = {
            "sub": user["user_id"],
            "email": user["username"],
            "name": user["username"],
            "preferred_username": user["username"],
        }
        if user.get("key_ref"):  # An API key's reference: the gate counts the key's usage by it.
            info["key_ref"] = user["key_ref"]
        credential = self.credential(headers) or ""
        claims = None if credential.startswith(KEY_PREFIX) else self.signer.verify(credential)
        if claims is not None and str(claims.get("aud", "")).startswith(CLIENT_ID_PREFIX):
            info.update(self.forgejo_claims(user))
        if headers.get(":query") == PLACEMENT_GROUP_QUERY:
            groups = AccountsGroups(self.store.path.with_name(GROUPS_FILE))
            with contextlib.suppress(AccountsError, OSError):
                info["placement_group"] = groups.group_of(user["username"])
        return 200, {}, info

    def forgejo_claims(self, user: dict[str, Any]) -> dict[str, Any]:
        """The claims Forgejo needs to link a user: a mail-shaped email and a nickname.

        Forgejo refuses an account whose email is not an address, and names the account from
        `nickname` (`[oauth2_client] USERNAME = nickname` in its app.ini).
        """
        return {
            "email": f"{user['username']}@{self.store.primary_name}.local",
            "nickname": user["username"],
        }

    @classmethod
    def basic_client(cls, headers: dict[str, str]) -> tuple[str, str] | None:
        """The client id and secret of an `Authorization: Basic` header, if it carries one."""
        value = headers.get("authorization", "")
        scheme, _, encoded = value.partition(" ")
        if scheme.lower() != BASIC_SCHEME or not encoded.strip():
            return None
        try:
            decoded = base64.b64decode(encoded.strip(), validate=True).decode("utf-8")
        except (binascii.Error, UnicodeDecodeError):
            return None
        client_id, colon, secret = decoded.partition(":")
        if not colon:
            return None
        return urllib.parse.unquote_plus(client_id), urllib.parse.unquote_plus(secret)

    # ----- the browser steps `ragon web` forwards -----------------------------------------

    def authorize_redirect(self, headers: dict[str, str]) -> Answer:
        """`GET /oauth/authorize`: sends the browser to the sign-in page on `ragon web`."""
        query = headers.get(":query", "")
        target = f"{self.web_root}{AUTHORIZE_PATH}" + (f"?{query}" if query else "")
        return 302, {"Location": target}, {}

    def authorize_info(self, headers: dict[str, str]) -> Answer:
        """`GET /oauth/authorize/info`: identifies a registered client only when verified."""
        params = dict(urllib.parse.parse_qsl(headers.get(":query", ""), keep_blank_values=True))
        client_id = params.get("client_id", "")
        redirect_uri = params.get("redirect_uri", "")
        forgejo = self.device.forgejo_client(client_id) if client_id else None
        if forgejo is None or not redirect_uri or not forgejo.allows(redirect_uri):
            return 200, {}, {"verified": False}
        host = urllib.parse.urlsplit(redirect_uri).hostname or ""
        return 200, {}, {"verified": True, "application": "Forgejo", "host": host}

    def signed_in_person(self, headers: dict[str, str]) -> dict[str, Any] | None:
        """The signed-in person (a session, not an API key or a node's service account)."""
        found = self.caller(headers)
        if found is None or found[1] is None or found[0]["service"]:
            return None
        return found[0]

    def session_of(self, headers: dict[str, str]) -> int | None:
        """The caller's session id (None for a key or no credential)."""
        found = self.caller(headers)
        return None if found is None else found[1]

    def authorize_approve(self, headers: dict[str, str], body: bytes) -> Answer:
        """`POST /oauth/authorize/approve`: the signed-in user lets a Forgejo client in.

        `ragon web` forwards the sign-in page's query here as the user and sends the browser
        to the `redirect_to` of the answer.
        """
        user = self.signed_in_person(headers)
        refused = user is not None and Enforcement.approval_refused(
            self.store, user, self.session_of(headers), "forgejo"
        )
        if user is None or refused:
            return (
                self.oauth_error(403, APPROVAL_REFUSED_CODE, USE_COMPANY_TO_APPROVE)
                if refused
                else self.unauthorized()
            )
        fields = self.parse_body(headers, body) or {}
        client_id = fields.get("client_id")
        redirect_uri = fields.get("redirect_uri")
        if not isinstance(client_id, str) or not isinstance(redirect_uri, str):
            return self.oauth_error(
                400, "invalid_request", "client_id and redirect_uri are required."
            )
        if fields.get("response_type", RESPONSE_TYPE_CODE) != RESPONSE_TYPE_CODE:
            return self.oauth_error(400, "unsupported_response_type", "Only code is supported.")
        challenge = fields.get("code_challenge") or ""
        method = fields.get("code_challenge_method") or (CHALLENGE_S256 if challenge else "")
        if not isinstance(challenge, str) or (challenge and method != CHALLENGE_S256):
            return self.oauth_error(400, "invalid_request", "Only the S256 challenge is supported.")
        code = self.device.issue_forgejo_code(user["user_id"], client_id, redirect_uri, challenge)
        if code is None:
            return self.oauth_error(400, "invalid_client", "Unknown client or redirect URI.")
        params = {"code": code}
        state = fields.get("state")
        if isinstance(state, str) and state:
            params["state"] = state
        joiner = "&" if QUERY_MARK in redirect_uri else QUERY_MARK
        return 200, {}, {"redirect_to": redirect_uri + joiner + urllib.parse.urlencode(params)}

    def device_lookup(self, headers: dict[str, str], body: bytes) -> Answer:
        """`POST /oauth/device/lookup`: what a signed-in approver may check before deciding.

        Only the client, where it asks from and since when; a wrong code counts with approval's.
        """
        user = self.signed_in_person(headers)
        if user is None:
            return self.unauthorized()
        source = headers.get(":source", LOCAL_SOURCE)
        wait = self.limiter.code_wait(source, DEVICE)
        if wait:
            blocked = self.api_error(429, "slow_down", "Too many wrong codes; try again later.")
            return self.limits.after(blocked, wait)
        fields = self.parse_body(headers, body) or {}
        user_code = fields.get("user_code")
        found = self.device.describe(user_code) if isinstance(user_code, str) else None
        if found is None:
            self.limiter.code_failed(source, DEVICE)
            return self.api_error(400, "invalid_grant", "The code is unknown or has expired.")
        return 200, {}, found

    def device_approve(self, headers: dict[str, str], body: bytes) -> Answer:
        """`POST /oauth/device/approve`: the signed-in user approves a device code."""
        user, session = self.signed_in_person(headers), self.session_of(headers)
        refused = user is not None and Enforcement.approval_refused(
            self.store, user, session, "device"
        )
        if user is None or refused:
            return (
                self.api_error(403, APPROVAL_REFUSED_CODE, USE_COMPANY_TO_APPROVE)
                if refused
                else self.unauthorized()
            )
        fields = self.parse_body(headers, body) or {}
        user_code = fields.get("user_code")
        if not isinstance(user_code, str) or not user_code.strip():
            return self.api_error(400, "invalid_request", "Send the user_code.")
        source = headers.get(":source", LOCAL_SOURCE)
        unknown = self.api_error(400, "invalid_grant", "The code is unknown or has expired.")
        wait = self.limiter.code_wait(source, DEVICE)
        if wait:
            return self.limits.after(unknown, wait)
        denied = fields.get("decision") == DECISION_DENY
        code = user_code.strip()
        company = Enforcement.company_session(self.store, session)
        decided = (
            self.device.deny(code)
            if denied
            else self.device.approve(code, user["user_id"], company=company)
        )
        if not decided:
            self.limiter.code_failed(source, DEVICE)
            return unknown
        if denied:
            return 200, {}, {"approved": False, "denied": True}
        return 200, {}, {"approved": True}

    # ----- /ragon/v1/users ----------------------------------------------------------------

    def users_root(self, headers: dict[str, str], body: bytes) -> Answer:
        """`GET /ragon/v1/users` lists users for admins; `POST` creates an account (§5.4, §5.6)."""
        if headers.get(":method") == GET:
            found = self.caller(headers)
            if found is None:
                return self.unauthorized()
            user = found[0]
            if user["service"] or user["role"] != ROLE_ADMIN:
                return self.api_error(403, "forbidden", "Only an admin may list users.")
            return 200, {}, {"users": self.store.list_users()}
        return self.create(headers, body)

    def create(self, headers: dict[str, str], body: bytes) -> Answer:
        """Creates an account and answers the token set of a password grant (§5.4)."""
        fields = self.parse_body(headers, body)
        values = None if fields is None else self.text_fields(fields, "username", "password")
        if fields is None or values is None:
            return self.api_error(
                400, "invalid_request", "username and password are required (JSON)."
            )
        username, password = values
        refused = self.first_account_refused(headers)
        if refused is not None:
            return self.api_error(403, "first_account_on_node", refused)
        limited = self.limits.signup(headers.get(":source", LOCAL_SOURCE)) or (
            self.api_error(403, CREATION_REFUSED_CODE, USE_COMPANY)
            if Enforcement.creation_refused(self.store, username, "ragon")
            else None
        )
        if limited:
            return limited
        first = self.store.first_account_open()
        try:
            user = self.store.create_user(username, password)
        except AccountsError as error:
            return self.api_error(400, "invalid_request", str(error))
        if first:
            self.first_made()
        client_id = str(fields.get("client_id") or "ragon")
        machine = str(fields.get("machine") or "")
        return 200, {}, self.new_session(user, client_id, machine)

    # ----- the first account (§8.6) ------------------------------------------------------------

    @classmethod
    def is_local(cls, headers: dict[str, str]) -> bool:
        """Whether the gate marked the request as coming from the node's own loopback."""
        return headers.get(LOCAL_HEADER, "").strip() == LOCAL_MARK

    def setup(self, headers: dict[str, str]) -> dict[str, Any]:
        """`GET /ragon/v1/setup`: whether the node still needs its first account.

        `local` says whether this caller may make it (it is on the node itself).
        """
        open_for_first = self.store.first_account_open()
        local = self.is_local(headers)
        return {
            "setup": open_for_first,
            # This service is the accounts gate: a caller of /setup is always on a node with accounts.
            # `local` only says the caller is the node's own loopback, whatever the accounts state.
            "accounts": True,
            "password_login": True,
            "local": local,
            "create_account": local if open_for_first else not Enforcement.required(self.store),
            "node": self.store.primary_name,
            # The desktop and the terminal show the company choice only when it can be started.
            "company": self.enterprise.company_on(),
        }

    def first_account_refused(self, headers: dict[str, str]) -> str | None:
        """The plain refusal when the first account is asked for from another machine, else None."""
        if not self.store.first_account_open() or self.is_local(headers):
            return None
        node = self.store.primary_name
        return (
            f"{node} has no accounts yet. Its first account is made on {node} itself: "
            f"run ragon in a terminal there, or ragon-admin node user add <name>."
        )

    def first_made(self) -> None:
        """Runs `on_first` after the node's first account; a failure is logged, never raised."""
        try:
            self.on_first()
        except Exception as error:  # noqa: BLE001 - the account exists; the rest is logged
            self.log(
                f"first account: could not make this node the primary ({type(error).__name__})"
            )

    def me(self, method: str, route: str, headers: dict[str, str], body: bytes) -> Answer:
        """The signed-in user's own routes."""
        found = self.caller(headers)
        if found is None:
            return self.unauthorized()
        user, sid = found
        binding = re.fullmatch(r"/ragon/v1/users/me/sessions/binding-([0-9a-f]{16})", route)
        if binding:
            return self.only(method, DELETE) or self.remove_binding(headers, binding[1])
        match = SESSION_PATH.match(route)
        if match:
            return self.only(method, DELETE) or self.end_session(user, int(match.group(1)))
        match = KEY_PATH.match(route)
        if match:
            name = urllib.parse.unquote(match.group(1))
            name = DOT_NAMES.get(name, name)
            return self.only(method, DELETE) or self.revoke_own_key(user, name)
        actions: dict[str, dict[str, Callable[[], Answer]]] = {
            ME_PATH: {
                GET: lambda: (
                    200,
                    {},
                    {
                        **self.profile(user),
                        "binding_verified": sid is None
                        and self.bindings.verified(
                            self.credential(headers) or "", user["user_id"], user["role"]
                        ),
                    },
                ),
                DELETE: lambda: self.delete_account(user),
            },
            ME_PATH + "/password": {POST: lambda: self.change_password(user, headers, body)},
            ME_PATH + "/step-up": {POST: lambda: self.step_up_check(user, sid, headers, body)},
            ME_PATH + "/sessions": {
                GET: lambda: (200, {}, {"sessions": self.session_list(user, sid)}),
                DELETE: lambda: self.end_all_sessions(user),
            },
            ME_PATH + "/keys": {
                GET: lambda: (200, {}, {"keys": self.own_keys(user["user_id"])}),
                POST: lambda: self.mint_own_key(user, headers, body),
            },
            ME_PATH + "/usage": {
                GET: lambda: (
                    200,
                    {},
                    {"usage": self.usage.for_user(user["username"], self.days_param(headers))},
                ),
            },
        }
        methods = actions.get(route)
        if methods is None:
            return self.api_error(404, "unknown_url", f"Unknown path {route}.")
        action = methods.get(method)
        return action() if action else (self.only(method, *methods) or self.unauthorized())

    def admin_identity(self, headers: dict[str, str]) -> Answer:
        """Resolves a live Admin caller, including a scoped key."""
        found = self.caller(headers, allow_admin_key=True)
        if found is None:
            return self.unauthorized()
        user, _ = found
        return (
            200,
            {},
            {
                **self.profile(user),
                "service": user["service"],
                "admin_key": user.get("admin_key", False),
            },
        )

    def admin_keys(self, headers: dict[str, str], body: bytes) -> Answer:
        """Manages the signed-in admin's scoped credentials on behalf of the primary."""
        found = self.caller(headers)
        if found is None:
            return self.unauthorized()
        user, sid = found
        if sid is None or user["service"] or user["role"] != ROLE_ADMIN:
            return self.api_error(403, "forbidden", "An active admin session is required.")
        if headers[":method"] == GET:
            return 200, {}, {"hashes": self.store.admin_key_hashes(user["user_id"])}
        fields = self.parse_body(headers, body) or {}
        if headers[":method"] == DELETE:
            return self.revoke_admin_key(user, fields.get("hash"))
        return self.mint_admin_key(user["user_id"], sid, fields)

    def revoke_admin_key(self, user: dict[str, Any], key_hash: object) -> Answer:
        """Revokes only the scoped credential identified by this hash and caller."""
        if not isinstance(key_hash, str) or not KEY_HASH.fullmatch(key_hash):
            return self.api_error(400, "invalid_request", "Expected an admin key hash.")
        if not self.store.revoke_admin_key(user["user_id"], key_hash):
            return self.api_error(404, "key_not_found", "No such admin key.")
        self.store.audit("revoke", user["username"], "admin-api", "ok")
        return 200, {}, {"revoked": 1}

    def mint_admin_key(self, user_id: str, sid: int, fields: dict[str, Any]) -> Answer:
        """Mints a scoped credential for this session and returns the value once."""
        name, life = fields.get("name"), fields.get("life")
        if (
            not isinstance(name, str)
            or not ADMIN_KEY_NAME.fullmatch(name)
            or type(life) is not int
            or not 0 < life <= MAX_ADMIN_KEY_LIFE
        ):
            return self.api_error(
                400, "invalid_request", "Expected a name and a valid key lifetime."
            )
        try:
            key = self.store.mint_admin_key(user_id, sid, name, life)
        except AccountsError as error:
            return self.api_error(409, "admin_key_refused", str(error))
        return 200, {"Cache-Control": "no-store"}, {"key": key}

    def own_keys(self, user_id: str) -> list[dict[str, Any]]:
        """The user's live keys; a key this node's gate counted has its `usage` by day (CL-47)."""
        from dreamference.vllm_server.model_gate_key_usage import ModelGateKeyUsage

        rows = self.store.keys(user_id)
        if counted := ModelGateKeyUsage.of_node():
            references = self.store.key_references(user_id)
            for row in rows:
                if usage := counted.get(references.get(row["name"], "")):
                    row["usage"] = usage
        return rows

    def mint_own_key(self, user: dict[str, Any], headers: dict[str, str], body: bytes) -> Answer:
        """`POST /ragon/v1/users/me/keys` (`/apikey new [name]`): a key of the caller's, shown once.

        A node's service account gets its key at pin time only. A missing or empty name is
        `default`, as `ragon-admin node user key` has it.
        """
        if user["service"]:
            return self.api_error(403, "forbidden", "A node's service account cannot mint keys.")
        fields = self.parse_body(headers, body)
        name = (fields or {}).get("name") or DEFAULT_KEY_NAME
        if fields is None or not isinstance(name, str) or not KEY_NAME.match(name):
            return self.api_error(
                400, "invalid_request", "A key name is 1 to 64 letters, digits, '.', '_' or '-'."
            )
        try:
            key = self.store.mint_key(user["username"], name, client="ragon")
        except AccountsError as error:
            return self.api_error(409, "key_exists", str(error))
        self.sample_usage(user["user_id"])
        return 200, {}, {"name": name, "key": key}

    def revoke_own_key(self, user: dict[str, Any], name: str) -> Answer:
        """`DELETE /ragon/v1/users/me/keys/<name>`: one of the caller's own live keys."""
        try:
            self.store.revoke_key(user["username"], name, client="ragon")
        except AccountsError:
            return self.api_error(404, "key_not_found", "No such key.")
        return 200, {}, {"revoked": 1}

    def end_session(self, user: dict[str, Any], session_id: int) -> Answer:
        """`DELETE /ragon/v1/users/me/sessions/<id>`: one of the caller's own sessions."""
        if not self.store.revoke_sessions(user["user_id"], session_id, reason="signed_out"):
            return self.api_error(404, "session_not_found", "No such session.")
        self.store.audit("revoke", user["username"], "ragon", "ok")
        return 200, {}, {"revoked": 1}

    def end_all_sessions(self, user: dict[str, Any]) -> Answer:
        """`DELETE /ragon/v1/users/me/sessions` (`ragon logout --all`): every session of the caller."""
        revoked = self.store.revoke_sessions(user["user_id"], reason="signed_out")
        self.store.audit("revoke", user["username"], "ragon", f"all:{revoked}")
        return 200, {}, {"revoked": revoked}

    def profile(self, user: dict[str, Any]) -> dict[str, Any]:
        """`GET /ragon/v1/users/me`."""
        primary = self.store.primary_name
        return {
            "username": user["username"],
            "user_id": user["user_id"],
            "role": user["role"],
            "email": f"{user['username']}@{primary}.local",
            "primary_name": primary,
            "must_change": user["must_change"],
            "has_password": self.step_up.has_password(user["username"]),
            **({"key_name": user["key_name"]} if user.get("key_name") else {}),
            **({"key_ref": user["key_ref"]} if user.get("key_ref") else {}),
        }

    def session_list(self, user: dict[str, Any], current: int | None) -> list[dict[str, Any]]:
        """The user's live sessions, the caller's own marked."""
        return [
            {**session, "current": session["id"] == current}
            for session in self.store.sessions(user["user_id"])
        ] + [
            {**binding, "id": f"binding-{binding['id']}"}
            for binding in self.bindings.list(user["user_id"])
        ]

    def step_up_check(
        self, user: dict[str, Any], sid: int | None, headers: dict[str, str], body: bytes
    ) -> Answer:
        """`POST /ragon/v1/users/me/step-up`: the admin's password typed again (ADMIN_UI §10).

        Answers `{"ok": true}` or an error: 403 for a wrong password, an account with none or an
        API key, 429 after five wrong ones within ten minutes.
        """
        if sid is None or user["role"] != ROLE_ADMIN:
            return self.api_error(
                403, "step_up_refused", STEP_UP_TEXT["accounts.stepUp.notForKeys"]
            )
        fields = self.parse_body(headers, body)
        typed = None if fields is None else fields.get("password")
        if not isinstance(typed, str):
            return self.api_error(400, "invalid_request", "password is required.")
        return self.step_up_refused(user["username"], typed) or (200, {}, {"ok": True})

    def step_up_refused(self, username: str, typed: str) -> Answer | None:
        """The refusal of a password typed again, or None when it is right."""
        result = self.step_up.check(username, typed)
        if result == OK:
            return None
        refusals = {
            LOCKED: (429, "step_up_locked", STEP_UP_TEXT["accounts.stepUp.locked"]),
            NO_PASSWORD: (403, "no_password", STEP_UP_TEXT["accounts.stepUp.noPassword"]),
            MUST_CHANGE: (403, "password_change_required", CHANGE_TEXT),
        }
        status, code, text = refusals.get(
            result, (403, "invalid_password", STEP_UP_TEXT["accounts.stepUp.wrong"])
        )
        return self.api_error(status, code, text)

    def change_password(self, user: dict[str, Any], headers: dict[str, str], body: bytes) -> Answer:
        """`{current, new}`; an empty current password works only on loopback."""
        fields = self.parse_body(headers, body)
        values = None if fields is None else self.text_fields(fields, "current", "new")
        if values is None:
            return self.api_error(400, "invalid_request", "current and new are required.")
        current, new = values
        if not current and not self.store.loopback_source(headers.get(":source", LOCAL_SOURCE)):
            return self.api_error(HTTPStatus.FORBIDDEN, "invalid_password", REMOTE_EMPTY_PASSWORD)
        if not self.step_up.has_credential(user["username"]):
            return self.api_error(403, "no_password", STEP_UP_TEXT["accounts.stepUp.noPassword"])
        if (
            self.store.verify_password(user["username"], current, client="ragon", may_set=True)
            is None
        ):
            return self.api_error(403, "invalid_password", "The current password is wrong.")
        try:
            self.store.set_password(
                user["username"], new, empty_user_id=user["user_id"] if not current else None
            )
        except AccountsError as error:
            return self.api_error(400, "invalid_request", str(error))
        return 200, {}, {"changed": True}

    def delete_account(self, user: dict[str, Any]) -> Answer:
        """`DELETE /ragon/v1/users/me`; the last admin cannot leave."""
        try:
            result = AccountLifecycle(self.store).start_removal(
                user["username"], "self", erase_id=user["user_id"]
            )
        except AccountsError as error:
            return self.api_error(409, "last_admin", str(error))
        pending = result["erasurePending"]
        return (
            (202 if pending else 200),
            {},
            {
                "deleted": True,
                "erasurePending": pending,
                "message": result["message"],
            },
        )

    # ----- /ragon/v1/bindings, /nodes, /usage (§5.6, §9, §14.1) ------------------------------

    def bindings_root(self, headers: dict[str, str], body: bytes) -> Answer:
        """`GET /ragon/v1/bindings` lists the caller's bindings; `POST` makes a pairing code."""
        found = self.caller(headers)
        if found is None:
            return self.unauthorized()
        user = found[0]
        if headers.get(":method") == GET:
            return self.list_bindings(user["user_id"], headers.get(":query", ""))
        fields = self.parse_body(headers, body)
        if fields is None:
            return self.api_error(400, "invalid_request", "The body is not valid.")
        kind = str(fields.get("chat_kind"))
        if kind == SIGNAL_KIND:
            refusal = self.signal_pairing_refusal(user, found[1], fields.get("password"))
            if refusal is not None:
                return refusal
        try:
            return 200, {}, self.bindings.create_code(user["user_id"], kind)
        except AccountsError as error:
            return self.api_error(400, "invalid_request", str(error))

    def list_bindings(self, user_id: str, query: str) -> Answer:
        """All of the user's bindings, or with `limit` one page and the `next` one's `after`."""
        asked = dict(urllib.parse.parse_qsl(query, keep_blank_values=True))
        limit, after = asked.get("limit"), asked.get("after")
        if limit is None and after is None:
            return 200, {}, {"bindings": self.bindings.list(user_id)}
        if limit is None or not re.fullmatch("[0-9]{1,4}", limit) or not 0 < int(limit) <= MAX_PAGE:
            return self.api_error(400, "invalid_request", f"limit is a number up to {MAX_PAGE}.")
        try:
            page, mark = self.bindings.page(user_id, int(limit), after)
        except AccountsError as error:
            return self.api_error(400, "invalid_request", str(error))
        return 200, {}, {"bindings": page} | ({} if mark is None else {"next": mark})

    def signal_pairing_refusal(
        self, user: dict[str, Any], session_id: int | None, password: object
    ) -> Answer | None:
        """Check the signed-in person and their password before issuing a Signal code."""
        if session_id is None or user["service"]:
            return self.api_error(
                403, "forbidden", "Sign in with a personal account to pair Signal."
            )
        if not user["has_password"] and password is None:
            self.enterprise.links.mark_review()
            link = self.enterprise.links.link_for_user(user["user_id"])
            if link is not None and not link["review"] and link["suspended"] is None:
                return None
        if not isinstance(password, str) or not password:
            return self.api_error(
                400,
                "password_required",
                "Enter your password again to pair Signal. "
                "If you were not asked for it, run `ragon update` on that machine.",
            )
        result = self.step_up.check(user["username"], password)
        if result == OK and not user["must_change"]:
            said = Enforcement.password_refused(self.store, user, "ragon-cli")
            if said:
                return self.api_error(403, "company_signin_required", said)
            return None
        refusals = {
            LOCKED: (429, "step_up_locked", STEP_UP_TEXT["accounts.stepUp.locked"]),
            MUST_CHANGE: (
                403,
                "password_change_required",
                "Change your password before pairing Signal.",
            ),
        }
        status, code, message = refusals.get(
            MUST_CHANGE if result == OK else result,
            (403, "invalid_password", STEP_UP_TEXT["accounts.stepUp.wrong"]),
        )
        return self.api_error(status, code, message)

    def redeem_binding(self, headers: dict[str, str], body: bytes) -> Answer:
        """`POST /ragon/v1/bindings/redeem`: a bridge, with its node's service key, binds a chat."""
        found = self.caller(headers)
        if found is None:
            return self.unauthorized()
        if not found[0]["service"]:
            return self.api_error(403, "forbidden", "Only a node's service key may redeem a code.")
        fields = self.parse_body(headers, body)
        if fields is None:
            return self.api_error(400, "invalid_request", "The body is not valid.")
        code, kind, identity = (fields.get(n) for n in ("code", "chat_kind", "chat_identity"))
        if not isinstance(code, str) or not isinstance(identity, str):
            return self.api_error(400, "invalid_request", "Send code, chat_kind and chat_identity.")
        source = headers.get(":source", LOCAL_SOURCE)
        return self.limits.redeem(source, code, str(kind), identity)

    def remove_binding(self, headers: dict[str, str], binding_id: str) -> Answer:
        """`DELETE /ragon/v1/bindings/<id>`: removes one of the caller's bindings."""
        found = self.caller(headers)
        if found is None:
            return self.unauthorized()
        try:
            removed = self.bindings.remove(found[0]["user_id"], binding_id)
        except AccountsError as error:
            return self.api_error(409, "binding_conflict", str(error))
        if not removed:
            return self.api_error(404, "not_found", "No such binding.")
        return 200, {}, {"deleted": True}

    def _pairing_admin(self, headers: dict[str, str]) -> tuple[str, int] | None:
        caller = self.caller(headers)
        if caller is not None:
            user, session = caller
            user_id = str(user["user_id"])
            if session is not None and self.pairing.admin(user_id, session) is not None:
                return user_id, session
        return None

    def pairing_queue(self, headers: dict[str, str], body: bytes) -> Answer:
        """Receives a new secondary request or displays the queue to a signed-in admin."""
        if headers[":method"] == GET:
            if self._pairing_admin(headers) is None:
                return self.api_error(403, "forbidden", "An admin session is required.")
            return HTTPStatus.OK, {}, self.pairing.pending()
        fields = self.parse_body(headers, body) or {}
        if headers[":method"] == DELETE:
            if self.pairing.cancel(fields.get("receipt")):
                return HTTPStatus.OK, {}, {"status": "cancelled"}
            return self.api_error(404, "request_missing", "The pairing request is unavailable.")
        status, answer = self.pairing.submit(fields)
        if answer:
            return status, {}, answer
        return self.api_error(status, "request_refused", "The pairing request was refused.")

    def pairing_status(self, headers: dict[str, str], body: bytes) -> Answer:
        """Returns the status of an unexpired request to its submitting secondary."""
        fields = self.parse_body(headers, body) or {}
        answer = self.pairing.status(fields.get("receipt"))
        if answer is None:
            return self.api_error(404, "request_missing", "The pairing request is unavailable.")
        return HTTPStatus.OK, {}, answer

    def pairing_approve(self, headers: dict[str, str], body: bytes) -> Answer:
        """Records the signed-in admin's decision and authorizes the submitted key once."""
        actor = self._pairing_admin(headers)
        if actor is None:
            return self.api_error(403, "forbidden", "An admin session is required.")
        fields = self.parse_body(headers, body) or {}
        status = self.pairing.approve(fields.get("id"), *actor)
        if status != HTTPStatus.OK:
            return self.api_error(
                status, "approval_refused", "The pairing request was not approved."
            )
        return status, {}, {"status": "approved", "id": fields["id"]}

    def pairing_completion(self, headers: dict[str, str], body: bytes) -> Answer:
        """Prepares or completes an exact, receipt-bound approved pairing."""
        fields = self.parse_body(headers, body) or {}
        if headers[":path"] == PAIRING_PREPARE_PATH:
            status, answer = self.pairing.prepare_completion(fields)
        else:
            status, answer = self.pairing.complete(fields)
        if answer:
            return status, {}, answer
        return self.api_error(status, "completion_refused", "The pairing could not be completed.")

    def pairing_messenger(self, headers: dict[str, str], body: bytes) -> Answer:
        """Lists requests or records a decision for a currently bound admin messenger."""
        fields = self.parse_body(headers, body) or {}
        credential = self.credential(headers) or ""

        def actor() -> tuple[str, str] | None:
            admin = self.bindings.pairing_admin(
                credential, fields.get("kind"), fields.get("identity")
            )
            return (str(admin["user_id"]), str(admin["username"])) if admin else None

        request_id = fields.get("id")
        if request_id is None:
            requests = self.pairing.pending(authorize=lambda: actor() is not None)
            if requests:
                return HTTPStatus.OK, {}, requests
            return self.api_error(403, "forbidden", "An admin messenger binding is required.")

        status = self.pairing.approve_as(request_id, actor)
        if status != HTTPStatus.OK:
            return self.api_error(
                status, "approval_refused", "The pairing request was not approved."
            )
        return status, {}, {"status": "approved", "id": request_id}

    def register_node(self, headers: dict[str, str], body: bytes) -> Answer:
        """`POST /ragon/v1/nodes`: creates a node's service account; a key only the first time.

        Open at pin time by design (AUTH open question 10); the account is a service account
        with no password anyone knows, and the admin may remove it.
        """
        fields = self.parse_body(headers, body)
        node_id = fields.get("node_id") if fields else None
        site_request = fields is not None and SITE_ROLE in fields
        if not isinstance(node_id, str) or not (
            NODE_ID.fullmatch(node_id) or (site_request and node_id == self.signer.node_id)
        ):
            return self.api_error(400, "invalid_request", "Send the node's node_id.")
        if fields is not None and site_request:
            return self.remote_policy.register(headers, fields, node_id)
        name, key = self.store.register_node_account(node_id)
        answer: dict[str, Any] = {"username": name, "created": key is not None}
        if key is not None:
            answer["key"] = key
        return (200 if key is None else 201), {}, answer

    def register_forgejo(self, headers: dict[str, str], body: bytes) -> Answer:
        """`POST /ragon/v1/nodes/forgejo`: records a node's Forgejo OAuth client (§14.2, §14.4).

        An admin registers it (§14.2): a service key is not enough, since anyone on the LAN can
        get one for a fresh node id. The record names exactly one redirect URI, the node's
        Forgejo callback (`FORGEJO_CALLBACK`). The body holds the SHA-256 of the secret, never the
        secret; a repeat with the same record changes nothing.
        """
        found = self.caller(headers)
        if found is None:
            return self.unauthorized()
        user = found[0]
        if user["role"] != ROLE_ADMIN:
            return self.api_error(403, "forbidden", "Only an admin registers a node's Forgejo.")
        fields = self.parse_body(headers, body) or {}
        node_id = fields.get("node_id")
        if not isinstance(node_id, str) or not NODE_ID.match(node_id):
            return self.api_error(400, "invalid_request", "Send the node's node_id.")
        secret_hash = fields.get("secret_hash")
        uris = fields.get("redirect_uris")
        if not isinstance(secret_hash, str) or not SECRET_HASH.match(secret_hash):
            return self.api_error(400, "invalid_request", "secret_hash is the SHA-256 in hex.")
        if (
            not isinstance(uris, list)
            or len(uris) != 1
            or not isinstance(uris[0], str)
            or not FORGEJO_CALLBACK.fullmatch(uris[0])
        ):
            return self.api_error(
                400,
                "invalid_request",
                "redirect_uris is the node's Forgejo callback, "
                "http(s)://<name>.local:3100/forge/user/oauth2/ragon/callback.",
            )
        client = AccountsForgejoClient(CLIENT_ID_PREFIX + node_id, secret_hash, tuple(uris))
        changed = self.store.put_forgejo_client(node_id, client)
        return 200, {}, {"client_id": client.client_id, "changed": changed}

    def usage_read(self, headers: dict[str, str], body: bytes) -> Answer:
        """`GET /ragon/v1/usage?days=N`: the caller's own rows; an admin's are every user's."""
        found = self.caller(headers)
        if found is None:
            return self.unauthorized()
        user = found[0]
        days = self.days_param(headers)
        rows = (
            self.store.usage(days)
            if user["role"] == ROLE_ADMIN
            else self.usage.for_user(user["username"], days)
        )
        return 200, {}, {"usage": rows}

    def web_session_usage(self, headers: dict[str, str], body: bytes) -> Answer:
        """Accepts a counts-only observation from the local public web listener."""
        from dreamference.node.service_key import ServiceKey

        local_key = ServiceKey.read()
        credential = self.credential(headers)
        if (
            not local_key
            or not credential
            or not hmac.compare_digest(credential.encode(), local_key.encode())
        ):
            return self.unauthorized()
        caller = self.caller(headers)
        if caller is None or not caller[0]["service"]:
            return self.unauthorized()
        session = self.rotation.live_credential(headers.get("x-ragon-web-session", ""))
        if (
            session is None
            or session["client_id"] != RESERVED_CLIENT
            or session["machine"] != PUBLIC_WEB_MACHINE
            or session["service"]
        ):
            return self.unauthorized()
        fields = self.parse_body(headers, body)
        if fields is None or set(fields) != {"sessions"}:
            return self.api_error(400, "invalid_request", "Send only the web session count.")
        try:
            self.usage_counters.note_public_web_sessions(session["user_id"], fields["sessions"])
        except AccountsError as error:
            return self.api_error(400, "invalid_request", str(error))
        return 200, {}, {}

    def usage_unauthenticated(self, headers: dict[str, str], body: bytes) -> Answer:
        """A node's daily unauthenticated counts (POST) and the admin's read of them (GET)."""
        found = self.caller(headers)
        if found is None:
            return self.unauthorized()
        user = found[0]
        if headers.get(":method") == GET:
            if user["role"] != ROLE_ADMIN:
                return self.api_error(403, "forbidden", "Only an admin reads these counts.")
            return (
                200,
                {},
                {"unauthenticated": self.usage.unauthenticated(self.days_param(headers))},
            )
        if not user["service"] and user["role"] != ROLE_ADMIN:
            return self.api_error(403, "forbidden", "Only a node's service key sends counts.")
        return self.receive_counts(user["username"], headers, body)

    def receive_counts(self, node: str, headers: dict[str, str], body: bytes) -> Answer:
        """Stores the counts a node sent for one day."""
        fields = self.parse_body(headers, body)
        counts = fields.get("counts") if fields else None
        day = fields.get("day") if fields else None
        if not isinstance(counts, list) or not isinstance(day, str):
            return self.api_error(400, "invalid_request", "Send day and counts.")
        try:
            stored = self.usage.add_unauthenticated(node, day, counts)
        except AccountsError as error:
            return self.api_error(400, "invalid_request", str(error))
        return 200, {}, {"stored": stored}

    @classmethod
    def days_param(cls, headers: dict[str, str]) -> int:
        """The `days` of the request, 7 when absent."""
        query = dict(urllib.parse.parse_qsl(headers.get(":query", "")))
        raw = query.get("days", "7")
        return int(raw) if raw.isdigit() and 0 < int(raw) <= MAX_DAYS else 7
