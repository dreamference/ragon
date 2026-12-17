"""An in-process OpenID Connect provider for the enterprise sign-in tests.

It stands where `EnterpriseHttp` does (a transport callable), signs with keys made per run and
checks what a real provider checks: the client secret, the redirect URI and the PKCE verifier.
"""

import base64
import hashlib
import json
import secrets
import urllib.parse

from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.asymmetric import padding, rsa

from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_jwt import AccountsJwt

ISSUER = "https://idp.test/realms/customer"
CLIENT_ID = "ragon-web-app"
NOW = 1_900_000_000.0


class Clock:
    """A clock the test moves."""

    def __init__(self) -> None:
        self.now = NOW

    def __call__(self) -> float:
        return self.now


class FakeProvider:
    """Discovery, keys, token and userinfo of one provider."""

    def __init__(self, clock: Clock, client_secret: str) -> None:
        self.clock = clock
        self.client_secret = client_secret
        self.subject = "subject-0001"
        self.calls: list[tuple[str, str]] = []
        self.codes: dict[str, dict[str, str]] = {}
        self.refresh_tokens: list[str] = []
        self.kid = "first"
        self.key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
        self.published = {self.kid: self.key}
        self.claim_changes: dict[str, object] = {}
        self.header_changes: dict[str, object] = {}
        self.discovery_changes: dict[str, object] = {}
        self.token_changes: dict[str, object] = {}
        self.fail: str = ""
        self.userinfo_subject: str | None = None

    def rotate(self, publish: bool = True) -> None:
        """A new signing key, published or not."""
        self.kid = secrets.token_hex(4)
        self.key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
        if publish:
            self.published = {self.kid: self.key}

    def authorize(self, url: str, **changes: str) -> dict[str, str]:
        """What a signed-in browser brings back from the authorization endpoint."""
        query = dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(url).query))
        code = secrets.token_urlsafe(24)
        self.codes[code] = query
        return {"code": code, "state": query["state"], **changes}

    def id_token(self, nonce: str | None) -> str:
        claims = {
            "iss": ISSUER,
            "sub": self.subject,
            "aud": CLIENT_ID,
            "iat": int(self.clock()),
            "exp": int(self.clock()) + 300,
            **({"nonce": nonce} if nonce else {}),
            **self.claim_changes,
        }
        claims = {name: value for name, value in claims.items() if value is not None}
        header = {"alg": "RS256", "kid": self.kid, **self.header_changes}
        signing = ".".join(
            AccountsJwt.b64url(json.dumps(part).encode()) for part in (header, claims)
        )
        signature = self.key.sign(signing.encode(), padding.PKCS1v15(), hashes.SHA256())
        return f"{signing}.{AccountsJwt.b64url(signature)}"

    def jwks(self) -> dict:
        keys = []
        for kid, key in self.published.items():
            numbers = key.public_key().public_numbers()
            keys.append(
                {
                    "kty": "RSA",
                    "use": "sig",
                    "kid": kid,
                    "n": AccountsJwt.b64url(numbers.n.to_bytes(256, "big")),
                    "e": AccountsJwt.b64url(numbers.e.to_bytes(3, "big")),
                }
            )
        return {"keys": keys}

    def discovery(self) -> dict:
        return {
            "issuer": ISSUER,
            "authorization_endpoint": ISSUER + "/auth",
            "token_endpoint": ISSUER + "/token",
            "userinfo_endpoint": ISSUER + "/userinfo",
            "jwks_uri": ISSUER + "/certs",
            "code_challenge_methods_supported": ["S256"],
            **self.discovery_changes,
        }

    def token(self, headers: dict[str, str], body: bytes) -> tuple[int, dict]:
        fields = dict(urllib.parse.parse_qsl(body.decode()))
        pair = base64.b64decode(headers["Authorization"].split()[1]).decode()
        client_id, secret = (urllib.parse.unquote_plus(part) for part in pair.split(":", 1))
        if (client_id, secret) != (CLIENT_ID, self.client_secret):
            return 401, {"error": "invalid_client"}
        nonce = None
        if fields["grant_type"] == "authorization_code":
            asked = self.codes.pop(fields["code"], None)
            digest = hashlib.sha256(fields["code_verifier"].encode()).digest()
            if (
                asked is None
                or asked["redirect_uri"] != fields["redirect_uri"]
                or asked["code_challenge"] != AccountsJwt.b64url(digest)
                or asked["code_challenge_method"] != "S256"
            ):
                return 400, {"error": "invalid_grant"}
            nonce = asked["nonce"]
        elif fields["refresh_token"] not in self.refresh_tokens:
            return 400, {"error": "invalid_grant"}
        refresh = "provider-refresh-" + secrets.token_urlsafe(24)
        self.refresh_tokens.append(refresh)
        answer = {
            "access_token": "provider-access-" + secrets.token_urlsafe(8),
            "refresh_token": refresh,
            "id_token": self.id_token(nonce),
            **self.token_changes,
        }
        return 200, {name: value for name, value in answer.items() if value is not None}

    def __call__(self, method, url, headers, body, ca_pem, deadline) -> tuple[int, bytes]:
        del ca_pem, deadline
        self.calls.append((method, url))
        name = url.rsplit("/", 1)[-1]
        if self.fail == name:
            raise EnterpriseError("provider-unreachable", "The provider could not be reached.")
        if name == "openid-configuration":
            status, answer = 200, self.discovery()
        elif name == "certs":
            status, answer = 200, self.jwks()
        elif name == "token":
            status, answer = self.token(headers, body)
        else:
            status, answer = 200, {"sub": self.userinfo_subject or self.subject}
        return status, json.dumps(answer).encode()
