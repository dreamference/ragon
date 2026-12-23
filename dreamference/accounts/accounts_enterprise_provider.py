"""The OpenID Connect side of enterprise sign-in: discovery, token calls, keys and ID tokens.

Every URL contacted is either the discovery document of the exact configured issuer or one of the
endpoints an operator approved. An ID token is accepted only with an RS256 signature by a key of
the configured JWKS, checked by the same code as the primary's own tokens
(`AccountsJwt.verified_claims`), and with the exact issuer, audience, subject and nonce
(specs/DREAMFERENCE_ENTERPRISE_AUTH.md §3.3).
"""

import base64
import json
import math
import time
import urllib.parse
from collections.abc import Callable
from contextlib import AbstractContextManager, nullcontext
from contextvars import ContextVar
from typing import Any, Final

from cryptography.hazmat.primitives.asymmetric import rsa

from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_http import BUDGET_S, Transport
from dreamference.accounts.accounts_jwt import AccountsJwt

DISCOVERY_SUFFIX: Final[str] = "/.well-known/openid-configuration"
ENDPOINTS: Final[tuple[str, ...]] = (
    "authorization_endpoint",
    "token_endpoint",
    "userinfo_endpoint",
    "jwks_uri",
)
SKEW_S: Final[int] = 60
SCOPES: Final[str] = "openid offline_access profile"
JWKS_CACHE_S: Final[float] = 3600.0
JWKS_MIN_INTERVAL_S: Final[float] = 60.0
MAX_KEYS: Final[int] = 16
MIN_RSA_BITS: Final[int] = 2048
MAX_SUBJECT: Final[int] = 255
HTTP_OK: Final[int] = 200
HTTP_TOO_MANY: Final[int] = 429
HTTP_SERVER_ERROR: Final[int] = 500
FORM: Final[str] = "application/x-www-form-urlencoded"
USERINFO_MARK: Final[str] = "@"
KEY_TYPE: Final[str] = "RSA"
KEY_USE: Final[str] = "sig"
KEY_ALGORITHM: Final[str] = "RS256"
CLAIM_AZP: Final[str] = "azp"
CLAIM_NBF: Final[str] = "nbf"
SPACE: Final[str] = " "
SCHEME: Final[str] = "https"
PROVIDER_IO_SCOPE: Final[ContextVar[Callable[[], AbstractContextManager[None]] | None]] = (
    ContextVar("provider_io_scope", default=None)
)


class EnterpriseProvider:
    """Talks to the one configured provider; keeps its signing keys for an hour."""

    def __init__(self, transport: Transport, clock: Callable[[], float] | None = None) -> None:
        """Binds the HTTP transport and the clock."""
        self.transport = transport
        self.clock = clock or time.time
        # (jwks_uri, ca) -> (fetched at, kid -> key)
        self.cache: dict[tuple[str, str], tuple[float, dict[str, rsa.RSAPublicKey]]] = {}

    @classmethod
    def check_url(cls, url: str, what: str) -> str:
        """An exact HTTPS URL: a host, and no credentials, query, fragment or wildcard."""
        refused = EnterpriseError(
            "bad-url",
            f"The {what} must be an https URL without credentials, query, fragment or wildcard.",
        )
        if not isinstance(url, str) or url != url.strip() or any(c <= SPACE for c in url):
            raise refused
        try:
            parts = urllib.parse.urlsplit(url)
            _ = parts.port
        except ValueError as error:
            raise refused from error
        if (
            parts.scheme != SCHEME
            or not parts.hostname
            or USERINFO_MARK in parts.netloc
            or any(mark in url for mark in "?#*\\")
        ):
            raise refused
        return url

    def call(
        self,
        method: str,
        url: str,
        ca_pem: str,
        deadline: float | None = None,
        headers: dict[str, str] | None = None,
        body: bytes | None = None,
    ) -> tuple[int, dict[str, Any]]:
        """One request whose answer must be a JSON object."""
        scope = PROVIDER_IO_SCOPE.get()
        with scope() if scope else nullcontext():
            status, raw = self.transport(
                method,
                url,
                {"Accept": "application/json", **(headers or {})},
                body,
                ca_pem,
                deadline if deadline is not None else time.monotonic() + BUDGET_S,
            )
        try:
            answer = json.loads(raw)
        except (ValueError, UnicodeDecodeError) as error:
            raise EnterpriseError("provider-answer", "The provider did not answer JSON.") from error
        if not isinstance(answer, dict):
            raise EnterpriseError("provider-answer", "The provider did not answer a JSON object.")
        return status, answer

    def discover(self, issuer: str, ca_pem: str) -> dict[str, str]:
        """Reads the issuer's discovery document and returns its four endpoints, unapproved."""
        self.check_url(issuer, "issuer")
        status, document = self.call("GET", issuer.rstrip("/") + DISCOVERY_SUFFIX, ca_pem)
        if status != HTTP_OK:
            raise EnterpriseError("discovery", f"Discovery answered HTTP {status}.")
        if document.get("issuer") != issuer:
            raise EnterpriseError(
                "discovery-issuer",
                "The discovery document names another issuer than the configured one.",
            )
        for field, needed in (
            ("code_challenge_methods_supported", "S256"),
            ("token_endpoint_auth_methods_supported", "client_secret_basic"),
            ("id_token_signing_alg_values_supported", "RS256"),
        ):
            offered = document.get(field)
            if isinstance(offered, list) and needed not in offered:
                raise EnterpriseError("discovery", f"The provider does not offer {needed}.")
        return {name: self.check_url(document.get(name, ""), name) for name in ENDPOINTS}

    @classmethod
    def authorization_url(
        cls,
        endpoint: str,
        client_id: str,
        redirect_uri: str,
        state: str,
        nonce: str,
        challenge: str,
    ) -> str:
        """The redirect that starts the code flow."""
        query = {
            "response_type": "code",
            "client_id": client_id,
            "redirect_uri": redirect_uri,
            "scope": SCOPES,
            "state": state,
            "nonce": nonce,
            "code_challenge": challenge,
            "code_challenge_method": "S256",
        }
        return f"{endpoint}?{urllib.parse.urlencode(query)}"

    def token_request(
        self,
        settings: dict[str, Any],
        secret: str,
        fields: dict[str, str],
        deadline: float,
    ) -> dict[str, Any]:
        """A grant at the token endpoint, authenticated with client_secret_basic."""
        pair = ":".join(
            urllib.parse.quote_plus(part) for part in (settings["client_id"], secret)
        ).encode()
        status, answer = self.call(
            "POST",
            settings["endpoints"]["token_endpoint"],
            settings["ca"],
            deadline,
            {
                "Authorization": "Basic " + base64.b64encode(pair).decode(),
                "Content-Type": FORM,
            },
            urllib.parse.urlencode(fields).encode(),
        )
        if status != HTTP_OK:
            known = ("invalid_grant", "invalid_client", "unauthorized_client", "invalid_request")
            error = answer.get("error")
            # A 429 or a 5xx is the provider's trouble, whatever its body says.
            trouble = status == HTTP_TOO_MANY or status >= HTTP_SERVER_ERROR
            code = error if error in known and not trouble else "token-refused"
            raise EnterpriseError(code, f"The provider refused the token request ({code}).")
        return answer

    def userinfo_subject(
        self, settings: dict[str, Any], access_token: str, deadline: float
    ) -> str | None:
        """The `sub` the userinfo endpoint names for an access token."""
        status, answer = self.call(
            "GET",
            settings["endpoints"]["userinfo_endpoint"],
            settings["ca"],
            deadline,
            {"Authorization": f"Bearer {access_token}"},
        )
        return answer.get("sub") if status == HTTP_OK else None

    def userinfo_claims(
        self,
        settings: dict[str, Any],
        access_token: str,
        deadline: float,
        expected_sub: str | None = None,
    ) -> dict[str, Any]:
        """What the userinfo endpoint says about an access token.

        Raises:
            EnterpriseError: On any answer but a 200 with a `sub`, or when `expected_sub` is
                given and the `sub` differs (OIDC Core 5.3.2): that is the provider's trouble,
                never a verdict on the person.
        """
        status, answer = self.call(
            "GET",
            settings["endpoints"]["userinfo_endpoint"],
            settings["ca"],
            deadline,
            {"Authorization": f"Bearer {access_token}"},
        )
        subject = answer.get("sub")
        if status != HTTP_OK or not isinstance(subject, str) or not subject:
            raise EnterpriseError("userinfo", "Userinfo did not answer with a subject.")
        if expected_sub is not None and subject != expected_sub:
            raise EnterpriseError("userinfo", "Userinfo named another subject than the ID token.")
        return answer

    def keys(
        self, settings: dict[str, Any], deadline: float, wanted: str | None
    ) -> dict[str, rsa.RSAPublicKey]:
        """The provider's RS256 keys, fetched again once for an unknown key id.

        A fetch is at most one a minute, so tokens naming made-up keys cannot drive requests.
        """
        where = (settings["endpoints"]["jwks_uri"], settings["ca"])
        now = self.clock()
        cached = self.cache.get(where)
        if cached is not None:
            age = now - cached[0]
            known = wanted is None or wanted in cached[1]
            if (known and age < JWKS_CACHE_S) or (not known and age < JWKS_MIN_INTERVAL_S):
                return cached[1]
        status, answer = self.call("GET", where[0], where[1], deadline)
        entries = answer.get("keys")
        if status != HTTP_OK or not isinstance(entries, list):
            raise EnterpriseError("jwks", "The provider's signing keys could not be read.")
        found = self.parse_keys(entries)
        self.cache[where] = (now, found)
        return found

    @classmethod
    def parse_keys(cls, entries: list[Any]) -> dict[str, rsa.RSAPublicKey]:
        """The RSA signing keys of a JWK set, by key id."""
        found: dict[str, rsa.RSAPublicKey] = {}
        for entry in entries[:MAX_KEYS]:
            if (
                not isinstance(entry, dict)
                or entry.get("kty") != KEY_TYPE
                or entry.get("use", KEY_USE) != KEY_USE
                or entry.get("alg", KEY_ALGORITHM) != KEY_ALGORITHM
            ):
                continue
            try:
                modulus = int.from_bytes(AccountsJwt.b64url_decode(entry["n"]), "big")
                exponent = int.from_bytes(AccountsJwt.b64url_decode(entry["e"]), "big")
                key = rsa.RSAPublicNumbers(exponent, modulus).public_key()
            except (KeyError, TypeError, ValueError):
                continue
            if key.key_size >= MIN_RSA_BITS:
                found[str(entry.get("kid", ""))] = key
        return found

    def validate_id_token(
        self,
        token: object,
        settings: dict[str, Any],
        nonce: str | None,
        deadline: float,
    ) -> dict[str, Any]:
        """The claims of an ID token that is valid for this provider, client and transaction."""
        if not isinstance(token, str):
            raise EnterpriseError("no-id-token", "The provider sent no ID token.")

        def pick(header: dict[str, Any]) -> rsa.RSAPublicKey | None:
            kid = header.get("kid")
            if kid is not None and not isinstance(kid, str):
                return None
            found = self.keys(settings, deadline, kid)
            if kid is None:
                return next(iter(found.values())) if len(found) == 1 else None
            return found.get(kid)

        claims = AccountsJwt.verified_claims(token, pick)
        if claims is None:
            raise EnterpriseError("signature", "The ID token's signature is not valid.")
        self.check_claims(claims, settings, nonce)
        return claims

    def check_claims(
        self, claims: dict[str, Any], settings: dict[str, Any], nonce: str | None
    ) -> None:
        """Issuer, audience, authorized party, subject, nonce and times."""
        client_id = settings["client_id"]

        def refuse(code: str) -> EnterpriseError:
            return EnterpriseError(code, f"The ID token was refused ({code}).")

        if claims.get("iss") != settings["issuer"]:
            raise refuse("wrong-issuer")
        if claims.get("aud") not in (client_id, [client_id]):
            raise refuse("wrong-audience")
        if CLAIM_AZP in claims and claims[CLAIM_AZP] != client_id:
            raise refuse("wrong-authorized-party")
        subject = claims.get("sub")
        if not isinstance(subject, str) or not subject or len(subject) > MAX_SUBJECT:
            raise refuse("no-subject")
        if nonce is not None and claims.get("nonce") != nonce:
            raise refuse("wrong-nonce")
        self.check_times(claims)

    def check_times(self, claims: dict[str, Any]) -> None:
        """`exp`, `iat` and `nbf`, with 60 s of skew either way."""
        now = self.clock()

        def moment(name: str) -> float:
            value = claims.get(name)
            if (
                isinstance(value, bool)
                or not isinstance(value, int | float)
                or not math.isfinite(value)
            ):
                raise EnterpriseError(f"no-{name}", f"The ID token has no usable {name}.")
            return float(value)

        if moment("exp") <= now - SKEW_S:
            raise EnterpriseError("expired", "The ID token has expired.")
        if moment("iat") > now + SKEW_S or (
            CLAIM_NBF in claims and moment(CLAIM_NBF) > now + SKEW_S
        ):
            raise EnterpriseError("not-yet-valid", "The ID token is from the future.")
