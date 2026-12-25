"""The gate's credential check (specs/DREAMFERENCE_AUTH.md §10).

Executed inside the gate's container beside `model_gate_service.py`, so it uses the standard
library only: the RS256 check is the RSA public operation and a PKCS#1 v1.5 comparison on `int`s.

A model request carries `Authorization: Bearer <token or key>` or `api-key: <key>`, never the URL.
A JWT is verified here (signature against the primary's JWKS, `exp`, `iss`), then the accounts
service says whether the session, or the key, is still valid (`/oauth/userinfo`); that answer is
kept 60 s, keyed by the SHA-256 of the credential, so a revoked token stops being served within a
minute while a response already streaming finishes. A request with no credential is served and
counted while `auth_enforce` is false (the default), and refused when it is true.
"""

import asyncio
import base64
import hashlib
import hmac
import json
import sys
import time
import urllib.parse
from pathlib import Path
from typing import Any, Final

UPDATE_PATH: Final[str] = "/ragon/v1/update-policy"
AUTH_FILE: Final[str] = "auth.json"
# Who the node is, written by `ModelGate.write_node_info` beside `auth.json`.
NODE_FILE: Final[str] = "node.json"
CACHE_TTL_S: Final[float] = 60.0
CACHE_LIMIT: Final[int] = 4096
KEY_PREFIX: Final[str] = "sk-ragon-"
# A cloud task's own token (`model_gate_cloud.MODEL_TOKEN_PREFIX`): no account's credential. The
# gate knows it on the model calls only, before this check; here it is always invalid.
TASK_TOKEN_PREFIX: Final[str] = "ragon-task-"
BEARER_REALM: Final[str] = 'Bearer realm="ragon"'
JWT_PARTS: Final[int] = 3
ALGORITHM: Final[str] = "RS256"
OPENAI_AUTH_CLAIM: Final[str] = "https://api.openai.com/auth"
RAGON_AUTH_CLAIM: Final[str] = "https://ragon.dev/auth"
LOOKUP_TIMEOUT_S: Final[float] = 5.0
UPDATE_LIMIT: Final[int] = 8192
ANSWER_LIMIT: Final[int] = 512 * 1024
HTTP_OK: Final[int] = 200
HTTP_UNAUTHORIZED: Final[int] = 401
# SHA-256's DigestInfo prefix (RFC 8017 §9.2, note 1).
SHA256_PREFIX: Final[bytes] = bytes.fromhex("3031300d060960864801650304020105000420")
URL_CREDENTIAL_NAMES: Final[frozenset[str]] = frozenset(
    {
        "api_key",
        "api-key",
        "apikey",
        "key",
        "token",
        "access_token",
        "id_token",
        "bearer",
        "authorization",
        "auth",
    }
)
# Routes that stay open at 1.0 (§10): the model list and the probes.
OPEN_PATHS: Final[tuple[str, ...]] = ("/v1/models",)
# An escaped `%`: a path that holds one is decoded twice by some parsers.
ENCODED_PERCENT: Final[str] = "%25"

# The engine's own read-only probes: the health checks, the metrics readers, and the model's name
# and inputs, which the launcher asks without a sign-in. None tells a key or a launch setting. Every
# other path the gate would pass to the engine needs a sign-in when sign-in is required.
OPEN_ENGINE_PATHS: Final[tuple[str, ...]] = (
    "/health",
    "/metrics",
    "/get_model_info",
    "/model_info",
)

INVALID_BODY: Final[dict[str, Any]] = {
    "error": {
        "message": "Incorrect API key provided.",
        "type": "invalid_request_error",
        "param": None,
        "code": "invalid_api_key",
    }
}
SIGN_IN_BODY: Final[dict[str, Any]] = {
    "error": {
        "message": "Sign in with ragon login.",
        "type": "invalid_request_error",
        "param": None,
        "code": "invalid_api_key",
    }
}
UNREACHABLE_BODY: Final[dict[str, Any]] = {
    "error": {
        "message": "authentication server unreachable",
        "type": "invalid_request_error",
        "param": None,
        "code": "invalid_api_key",
    }
}

# What `check` answers in `verdict`.
BEARER_SCHEME: Final[str] = "bearer"
CLIENT_KIND_PUNCTUATION: Final[str] = "-_."
KEY_TYPE: Final[str] = "RSA"
SERVE: Final[str] = "serve"
REFUSE: Final[str] = "refuse"


class ModelGateAuth:
    """The §10 check for one gate."""

    def __init__(self, state_dir: str, accounts: tuple[str, int]) -> None:
        """Set up the check.

        Args:
            state_dir: The gate's state folder (`auth.json` lives there).
            accounts: The accounts service's address (the primary's).
        """
        self.state_dir = state_dir
        self.accounts = accounts
        self.cache: dict[str, tuple[float, dict[str, Any] | None]] = {}
        self.jwks: tuple[float, dict[str, Any], str] | None = None
        # When a key id the kept set lacked last made a re-read (monotonic seconds).
        self.unknown_kid_at = float("-inf")
        self.unauthenticated: dict[tuple[str, str, str], int] = {}
        # The last `enforce` read from `auth.json`; None while none was.
        self.enforced: bool | None = None
        self.damage_logged = False

    # -- the rules -----------------------------------------------------------------------------

    def enforce(self) -> bool:
        """Whether a request with no credential is refused (`[node] auth_enforce`, default false).

        Read on every request. A file that is there and does not say keeps the last value read, and
        enforces when there is none; without a file it is off, unless it was read as on before.
        """
        path = Path(self.state_dir) / AUTH_FILE
        data = None
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except FileNotFoundError:
            if not path.is_symlink():  # A link to nowhere is a damaged file, not an absent one.
                return self.enforced is True
        except (OSError, ValueError, RecursionError):
            pass
        value = data.get("enforce") if isinstance(data, dict) else None
        if isinstance(value, bool):
            self.enforced = value
            self.damage_logged = False
            return value
        enforced = self.enforced is not False
        if not self.damage_logged:
            self.damage_logged = True
            print(  # noqa: T201 - the container's log on stderr
                f"model gate: {AUTH_FILE} cannot be read; requests without a credential are "
                f"{'refused' if enforced else 'served, as before'}. `ragon-admin server start` "
                "writes it again.",
                file=sys.stderr,
                flush=True,
            )
        return enforced

    @classmethod
    def gated(cls, method: str, path: str) -> bool:
        """Whether a request needs the check: a model route, not the open model list."""
        route = path.rstrip("/") or "/"
        if not route.startswith("/v1/"):
            return False
        return not (
            method in ("GET", "HEAD")
            and any(route == p or route.startswith(p + "/") for p in OPEN_PATHS)
        )

    @classmethod
    def is_open(cls, method: str, path: str) -> bool:
        """Whether a request is served without a sign-in also when sign-in is required.

        A closed list, compared as the path was sent: another spelling (`//health`, `/%68ealth`,
        `/HEALTH`) is not on it, and a `..` below the model list leads out of it, however often it
        was encoded.
        """
        if method not in ("GET", "HEAD"):
            return False
        route = path.rstrip("/")
        if route in OPEN_ENGINE_PATHS:
            return True
        if not route.startswith("/v1/") or cls.gated(method, path):
            return False
        return ENCODED_PERCENT not in route and {".."}.isdisjoint(
            urllib.parse.unquote(route).replace("\\", "/").split("/")
        )

    @classmethod
    def url_has_credential(cls, head: bytes) -> bool:
        """Whether the request target's query carries a credential (never logged, always 401)."""
        line = head.split(b"\r\n", 1)[0].decode("latin-1")
        parts = line.split(" ")
        if len(parts) < 2 or "?" not in parts[1]:  # noqa: PLR2004 - method and target
            return False
        query = parts[1].split("?", 1)[1].split("#", 1)[0]
        for pair in query.split("&"):
            name = pair.partition("=")[0].replace("%2D", "-").replace("%2d", "-").lower()
            if name in URL_CREDENTIAL_NAMES:
                return True
        return False

    @classmethod
    def credential(cls, headers: list[tuple[bytes, bytes]]) -> str | None:
        """The bearer or `api-key` value, or None when the request carries neither."""
        values = dict(headers)
        auth = values.get(b"authorization", b"").decode("latin-1").strip()
        if auth:
            scheme, _, token = auth.partition(" ")
            if scheme.lower() == BEARER_SCHEME and token.strip():
                return token.strip()
            return auth  # a malformed header is a credential, and an invalid one
        key = values.get(b"api-key", b"").decode("latin-1").strip()
        return key or None

    @classmethod
    def client_kind(cls, headers: list[tuple[bytes, bytes]]) -> str:
        """A short label for the client: `originator`, else the User-Agent's product."""
        values = dict(headers)
        text = values.get(b"originator", b"") or values.get(b"user-agent", b"")
        word = text.decode("latin-1").split("/", 1)[0].split(" ", 1)[0].strip().lower()
        kept = "".join(c for c in word if c.isalnum() or c in CLIENT_KIND_PUNCTUATION)[:32]
        return kept or "unknown"

    @classmethod
    def b64url_decode(cls, text: str) -> bytes:
        """Base64url without padding."""
        return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))

    @classmethod
    def verify_jwt(
        cls, token: str, jwks: dict[str, Any], issuer: str, now: float | None = None
    ) -> dict[str, Any] | None:
        """Checks a JWT's RS256 signature, `iss` and `exp` locally.

        Args:
            token: The compact JWT.
            jwks: The primary's JWK Set.
            issuer: The issuer the claims must name.
            now: The clock; defaults to the time.

        Returns:
            dict[str, Any] | None: The claims, or None for anything not valid now.
        """
        parts = token.split(".")
        decoded = cls.decode_jwt(parts, issuer, time.time() if now is None else now)
        if decoded is None:
            return None
        header, claims, signature = decoded
        for jwk in jwks.get("keys", []):
            if not isinstance(jwk, dict) or jwk.get("kty") != KEY_TYPE:
                continue
            if header.get("kid") and jwk.get("kid") not in (None, header.get("kid")):
                continue
            if cls.rsa_ok(jwk, f"{parts[0]}.{parts[1]}".encode(), signature):
                return claims
        return None

    @classmethod
    def decode_jwt(
        cls, parts: list[str], issuer: str, clock: float
    ) -> tuple[dict[str, Any], dict[str, Any], bytes] | None:
        """Decodes a JWT's parts and checks `alg`, `iss` and `exp`; None when any fails."""
        if len(parts) != JWT_PARTS:
            return None
        try:
            header = json.loads(cls.b64url_decode(parts[0]))
            claims = json.loads(cls.b64url_decode(parts[1]))
            signature = cls.b64url_decode(parts[2])
        except (ValueError, RecursionError):
            return None
        if not isinstance(header, dict) or header.get("alg") != ALGORITHM:
            return None
        if not isinstance(claims, dict) or claims.get("iss") != issuer:
            return None
        exp = claims.get("exp")
        if not isinstance(exp, int) or isinstance(exp, bool) or exp <= clock:
            return None
        return header, claims, signature

    @classmethod
    def rsa_ok(cls, jwk: dict[str, Any], message: bytes, signature: bytes) -> bool:
        """RSASSA-PKCS1-v1_5 with SHA-256, by the public operation."""
        try:
            n = int.from_bytes(cls.b64url_decode(str(jwk["n"])), "big")
            e = int.from_bytes(cls.b64url_decode(str(jwk["e"])), "big")
        except (KeyError, ValueError):
            return False
        size = (n.bit_length() + 7) // 8
        if n <= 0 or len(signature) != size:
            return False
        recovered = pow(int.from_bytes(signature, "big"), e, n).to_bytes(size, "big")
        digest = SHA256_PREFIX + hashlib.sha256(message).digest()
        padding = size - len(digest) - 3
        if padding < 8:  # noqa: PLR2004 - RFC 8017 minimum
            return False
        expected = b"\x00\x01" + b"\xff" * padding + b"\x00" + digest
        return hmac.compare_digest(recovered, expected)

    @classmethod
    def headers_match(cls, claims: dict[str, Any], headers: list[tuple[bytes, bytes]]) -> bool:
        """`ChatGPT-Account-ID` and `OpenAI-Organization`, when sent, must match the token."""
        values = dict(headers)
        account = values.get(b"chatgpt-account-id", b"").decode("latin-1").strip()
        org = values.get(b"openai-organization", b"").decode("latin-1").strip()
        openai = claims.get(OPENAI_AUTH_CLAIM)
        ragon = claims.get(RAGON_AUTH_CLAIM)
        if account:
            expected = openai.get("chatgpt_account_id") if isinstance(openai, dict) else None
            if account != expected:
                return False
        if org:
            expected_org = ragon.get("org") if isinstance(ragon, dict) else None
            if org != expected_org:
                return False
        return True

    # -- the primary ---------------------------------------------------------------------------

    async def fetch(self, target: str, bearer: str | None = None) -> tuple[int, Any]:
        """One GET to the accounts service: `(status, JSON body or None)`; raises OSError if down."""
        extra = f"Authorization: Bearer {bearer}\r\n" if bearer else ""
        request = (
            f"GET {target} HTTP/1.1\r\nHost: accounts\r\n{extra}Accept: application/json\r\n"
            "Connection: close\r\n\r\n"
        ).encode("latin-1")

        async def run() -> bytes:
            reader, writer = await asyncio.open_connection(*self.accounts)
            try:
                writer.write(request)
                await writer.drain()
                # The update switch's answer is a small status, headers included.
                limit = UPDATE_LIMIT if target == UPDATE_PATH else ANSWER_LIMIT
                try:
                    await reader.readexactly(limit + 1)
                except asyncio.IncompleteReadError as end:
                    return end.partial
                raise OSError("accounts service answer too large")
            finally:
                writer.close()

        try:
            raw = await asyncio.wait_for(run(), LOOKUP_TIMEOUT_S)
        except TimeoutError as error:
            raise OSError("accounts service timed out") from error
        head, _, body = raw.partition(b"\r\n\r\n")
        try:
            status = int(head.split(b" ", 2)[1])
        except (IndexError, ValueError) as error:
            raise OSError("accounts service answered nothing usable") from error
        try:
            return status, json.loads(body)
        except (ValueError, RecursionError):
            return status, None

    @classmethod
    def token_kid(cls, token: str) -> str | None:
        """The `kid` of a JWT's header, or None."""
        try:
            header = json.loads(cls.b64url_decode(token.split(".")[0]))
        except (ValueError, RecursionError):
            return None
        kid = header.get("kid") if isinstance(header, dict) else None
        return kid if isinstance(kid, str) and kid.isascii() and len(kid) <= 64 else None  # noqa: PLR2004

    async def keys(self, token: str = "") -> tuple[dict[str, Any], str]:
        """The primary's JWKS and issuer, kept 60 s; raises OSError when unreachable.

        A re-read after the 60 s names the token's key id (`?kid=`) when the kept set lacks it:
        a secondary's accounts service re-reads the primary's key set on a key id it does not hold.
        """
        now = time.monotonic()
        kid = self.token_kid(token) if token else None
        # Only a held set can lack a key id: the first read is an ordinary one.
        unknown = bool(kid) and self.jwks is not None
        if unknown and self.jwks is not None:
            unknown = not any(k.get("kid") == kid for k in self.jwks[1].get("keys", []))
        fresh = self.jwks is not None and now - self.jwks[0] < CACHE_TTL_S
        if (
            self.jwks is not None
            and fresh
            and not (unknown and now - self.unknown_kid_at >= CACHE_TTL_S)
        ):
            # A key id the kept set lacks is re-read inside the cache too (a client that replaced
            # its access token after a rotate-and-retire must not wait out the 60 s), bounded to
            # one such read a minute so made-up key ids cost nothing.
            return self.jwks[1], self.jwks[2]
        target = "/.well-known/jwks.json"
        if unknown and kid:
            self.unknown_kid_at = now
            target += "?kid=" + urllib.parse.quote(kid, safe="")
        status, jwks = await self.fetch(target)
        _, config = await self.fetch("/.well-known/openid-configuration")
        issuer = config.get("issuer") if isinstance(config, dict) else None
        if status != HTTP_OK or not isinstance(jwks, dict) or not isinstance(issuer, str):
            raise OSError("accounts service has no keys")
        self.jwks = (now, jwks, issuer)
        return jwks, issuer

    def forwarding(self) -> bool:
        """True on a secondary: its accounts service already keeps each live answer 60 s (§7).

        Read per request from `node.json` in the gate's state folder (`ModelGate.node_info`
        writes `secondary`, and rewrites it when the role changes): the gate runs in its own
        container, with no access to the node's settings.
        """
        try:
            data = json.loads((Path(self.state_dir) / NODE_FILE).read_text())
        except (OSError, ValueError, RecursionError):
            return False
        return isinstance(data, dict) and data.get("secondary") is True

    @classmethod
    def user_of(cls, body: dict[str, Any], claims: dict[str, Any] | None) -> dict[str, Any] | None:
        """The user a userinfo answer names, with an API key's reference as `key`, or None."""
        subject = body.get("sub")
        if not (isinstance(subject, str) and subject.strip() and subject.isprintable()):
            return None
        name = body.get("preferred_username") or body.get("email") or body.get("name")
        user = {"name": str(name or subject), "sub": subject, "claims": claims}
        group = body.get("placement_group")
        if isinstance(group, str):
            user["placement_group"] = group
        if body.get("key_ref"):
            user["key"] = body["key_ref"]
        return user

    async def lookup(self, bearer: str, *, placement_group: bool = False) -> dict[str, Any] | None:
        """The live answer for a credential: its user, or None when invalid; cached 60 s.

        On a secondary the gate keeps nothing itself: a second 60 s here on top of the
        service's would let a revoked credential live up to two minutes (§7 says one).
        Cloud submissions bypass the cache to read current group membership.

        Raises:
            OSError: The accounts service is unreachable and the credential is not cached.
        """
        digest = hashlib.sha256(bearer.encode("latin-1", "replace")).hexdigest()
        now = time.monotonic()
        keep = not self.forwarding()
        if not keep:
            self.cache.clear()
        hit = self.cache.get(digest)
        if not placement_group and hit is not None and now - hit[0] < CACHE_TTL_S:
            if not self.ended(hit[1]):
                return hit[1]
            self.remember(digest, now, None)
            return None
        claims: dict[str, Any] | None = None
        if not bearer.startswith(KEY_PREFIX):
            jwks, issuer = await self.keys(bearer)
            claims = self.verify_jwt(bearer, jwks, issuer)
            if claims is None:
                if keep:
                    self.remember(digest, now, None)
                return None
        path = "/oauth/userinfo?include=placement_group" if placement_group else "/oauth/userinfo"
        status, body = await self.fetch(path, bearer)
        user: dict[str, Any] | None = None
        if status == HTTP_OK and isinstance(body, dict):
            user = self.user_of(body, claims)
        elif status != HTTP_UNAUTHORIZED:
            raise OSError(f"accounts service answered {status}")
        if keep and not placement_group:
            self.remember(digest, now, user)
        return user

    @classmethod
    def ended(cls, user: dict[str, Any] | None) -> bool:
        """Whether a kept user came with a token that has expired since."""
        claims = user["claims"] if user is not None else None
        return claims is not None and claims["exp"] <= time.time()

    def remember(self, digest: str, now: float, user: dict[str, Any] | None) -> None:
        """Stores one answer, dropping the oldest when the cache is full."""
        if len(self.cache) >= CACHE_LIMIT:
            self.cache.pop(next(iter(self.cache)))
        self.cache[digest] = (now, user)

    # -- the decision --------------------------------------------------------------------------

    async def check(
        self, head: bytes, method: str, path: str, headers: list[tuple[bytes, bytes]]
    ) -> dict[str, Any]:
        """Decides one request.

        Args:
            head: The raw request head (for the URL check).
            method: The method.
            path: The path without its query.
            headers: The parsed headers, names lowercased.

        Returns:
            dict[str, Any]: `verdict` (`serve` or `refuse`), `user` (a name, `-` for none), and
            `sub` for a validated credential (with `key`, an API key's reference), or `body` and `status` for a refusal.
        """
        if not self.gated(method, path) and (self.is_open(method, path) or not self.enforce()):
            return {"verdict": SERVE, "user": None, "credentialed": False}
        if self.url_has_credential(head):
            return self.refusal(401, INVALID_BODY)
        bearer = self.credential(headers)
        if bearer is None:
            if self.enforce():
                return self.refusal(401, SIGN_IN_BODY)
            return {"verdict": SERVE, "user": "-", "credentialed": False}
        return await self.check_credential(bearer, headers)

    async def check_credential(
        self, bearer: str, headers: list[tuple[bytes, bytes]], *, placement_group: bool = False
    ) -> dict[str, Any]:
        """Decides a request that carries a credential; a cloud task's token never is one here."""
        if bearer.startswith(TASK_TOKEN_PREFIX):
            return self.refusal(401, INVALID_BODY)
        try:
            user = (
                await self.lookup(bearer, placement_group=True)
                if placement_group
                else await self.lookup(bearer)
            )
        except OSError:
            return self.refusal(401, UNREACHABLE_BODY)
        if user is None:
            return self.refusal(401, INVALID_BODY)
        claims = user["claims"]
        if claims is not None and not self.headers_match(claims, headers):
            return self.refusal(401, INVALID_BODY)
        account = claims.get(OPENAI_AUTH_CLAIM) if claims is not None else None
        account_id = account.get("chatgpt_account_id") if isinstance(account, dict) else None
        answer = {
            "verdict": SERVE,
            "user": user["name"],
            "sub": user["sub"],
            "credentialed": True,
            "account_id": account_id if account_id == user["sub"] else None,
        }
        if user.get("key"):
            answer["key"] = user["key"]
        if placement_group:
            answer["placement_group"] = user.get("placement_group")
        return answer

    @classmethod
    def refusal(cls, status: int, body: dict[str, Any]) -> dict[str, Any]:
        """A refusal's record."""
        return {"verdict": REFUSE, "user": None, "status": status, "body": body}

    def count_unauthenticated(self, kind: str, source: str) -> int:
        """Counts a served request with no credential per day, client kind and source."""
        key = (time.strftime("%Y-%m-%d", time.gmtime()), kind, source)
        self.unauthenticated[key] = self.unauthenticated.get(key, 0) + 1
        return self.unauthenticated[key]
