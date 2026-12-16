"""The primary's token signer (specs/DREAMFERENCE_AUTH.md §5.2, §5.3, §9).

RS256 keys, PEM files mode 0600 beside the account store (`AccountsKeySet`: current, next and
retiring), the first created on first use. The access token and the id token carry the same claims, under the names
Codex reads (`login/src/token_data.rs`). Nothing here ever logs a key or a token.
"""

import base64
import json
import time
from collections.abc import Callable
from pathlib import Path
from typing import Any, Final

from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.asymmetric import padding, rsa

from dreamference.accounts.accounts_key_set import KEY_BITS as KEY_BITS
from dreamference.accounts.accounts_key_set import KEY_MODE as KEY_MODE
from dreamference.accounts.accounts_key_set import AccountsKeySet

ACCESS_LIFETIME_S: Final[int] = 3600
KEY_FILE: Final[str] = "signing-key.pem"
ALGORITHM: Final[str] = "RS256"
OPENAI_AUTH_CLAIM: Final[str] = "https://api.openai.com/auth"
RAGON_AUTH_CLAIM: Final[str] = "https://ragon.dev/auth"
JWT_PARTS: Final[int] = 3


class AccountsJwt:
    """Signs and checks the primary's JWTs and publishes its key as a JWKS."""

    # False for the Admin envelope signer (`AccountsEnvelopeJwt`): its key never rolls over.
    ROLLING = True

    def __init__(
        self,
        key_path: Path,
        issuer: str,
        node_id: str = "",
        primary_name: str = "",
        clock: Callable[[], float] = time.time,
        journal: Callable[[str], None] | None = None,
    ) -> None:
        """Loads the key set, creating the first key (mode 0600) when there is none yet.

        Args:
            key_path: The PEM file of the current private key; the next and retiring keys and the
                timetable sit beside it (`AccountsKeySet`).
            issuer: The primary's issuer URL, `https://<primary>.local:8000`.
            node_id: The primary's node id (the `org` claim).
            primary_name: The primary's name.
            clock: Seconds since the epoch, for the rollover's timetable.
            journal: Receives the rollover's audit lines.
        """
        self.key_path = key_path
        self.issuer = issuer
        self.node_id = node_id
        self.primary_name = primary_name
        self.keyset = AccountsKeySet(key_path, clock, journal, rolling=self.ROLLING)

    @property
    def key(self) -> rsa.RSAPrivateKey:
        """The private key that signs now."""
        private = self.keyset.signing().private
        if private is None:
            raise ValueError("The signing key has no private part.")
        return private

    @property
    def public(self) -> rsa.RSAPublicKey:
        """The public half of the key that signs now."""
        return self.keyset.signing().public

    @property
    def kid(self) -> str:
        """The key id of the key that signs now."""
        return self.keyset.signing().kid

    @staticmethod
    def b64url(data: bytes) -> str:
        """Encodes base64url without padding, as JWTs do."""
        return base64.urlsafe_b64encode(data).decode("ascii").rstrip("=")

    @staticmethod
    def b64url_decode(text: str) -> bytes:
        """Decodes base64url with or without padding."""
        return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))

    def claims(
        self,
        user: dict[str, Any],
        client_id: str,
        session_id: int,
        machine: str,
        now: int | None = None,
    ) -> dict[str, Any]:
        """Builds the claims of §5.3, plus `sid` (the session) under the Ragon claim.

        Args:
            user: The user, as the store returns it.
            client_id: The grant's client.
            session_id: The refresh token's session.
            machine: The machine name of the session.
            now: The issue time; defaults to the clock.

        Returns:
            dict[str, Any]: The claims.
        """
        issued = int(time.time()) if now is None else int(now)
        uid = user["user_id"]
        return {
            "iss": self.issuer,
            "sub": uid,
            "aud": client_id,
            "iat": issued,
            "exp": issued + ACCESS_LIFETIME_S,
            "email": user["username"],
            "name": user["username"],
            "preferred_username": user["username"],
            OPENAI_AUTH_CLAIM: {
                "chatgpt_plan_type": user["role"],
                "chatgpt_user_id": uid,
                "chatgpt_account_id": uid,
                "user_id": uid,
            },
            RAGON_AUTH_CLAIM: {
                "org": self.node_id,
                "primary_name": self.primary_name,
                "machine": machine,
                "sid": session_id,
            },
        }

    def sign(self, claims: dict[str, Any]) -> str:
        """Signs the claims as a compact RS256 JWT."""
        current = self.keyset.signing()
        header = {"alg": ALGORITHM, "typ": "JWT", "kid": current.kid}
        signing_input = ".".join(
            self.b64url(json.dumps(part, separators=(",", ":")).encode())
            for part in (header, claims)
        )
        if current.private is None:
            raise ValueError("The signing key has no private part.")
        signature = current.private.sign(
            signing_input.encode(), padding.PKCS1v15(), hashes.SHA256()
        )
        return f"{signing_input}.{self.b64url(signature)}"

    def verify(self, token: str, now: int | None = None) -> dict[str, Any] | None:
        """Checks a JWT's signature, algorithm, issuer and expiry.

        Args:
            token: The compact JWT.
            now: The time to check `exp` against; defaults to the clock.

        Returns:
            dict[str, Any] | None: Its claims, or None for anything not valid now.
        """
        parts = token.split(".")
        try:
            if len(parts) != JWT_PARTS:
                raise ValueError("not a compact JWT")
            header = json.loads(self.b64url_decode(parts[0]))
            claims = json.loads(self.b64url_decode(parts[1]))
            signature = self.b64url_decode(parts[2])
        except ValueError:
            return None
        if not isinstance(header, dict) or header.get("alg") != ALGORITHM:
            return None
        if not isinstance(claims, dict) or claims.get("iss") != self.issuer:
            return None
        if not self.signed_by_listed(header, f"{parts[0]}.{parts[1]}".encode(), signature):
            return None
        clock = int(time.time()) if now is None else now
        exp = claims.get("exp")
        if not isinstance(exp, int) or exp <= clock:
            return None
        return claims

    def signed_by_listed(self, header: dict[str, Any], message: bytes, signature: bytes) -> bool:
        """Whether a listed key (current, next or retiring) made the signature.

        The header's `kid` picks the key; a token without one is tried against each.
        """
        kid = header.get("kid")
        for listed in self.keyset.listed():
            if kid is not None and listed.kid != kid:
                continue
            try:
                listed.public.verify(signature, message, padding.PKCS1v15(), hashes.SHA256())
            except InvalidSignature:
                continue
            return True
        return False

    def jwks(self) -> dict[str, Any]:
        """Returns the listed public keys as a JWK Set, for `/.well-known/jwks.json`."""

        def as_b64(value: int) -> str:
            return self.b64url(value.to_bytes((value.bit_length() + 7) // 8, "big"))

        keys = []
        for listed in self.keyset.listed():
            numbers = listed.public.public_numbers()
            keys.append(
                {
                    "kty": "RSA",
                    "use": "sig",
                    "alg": ALGORITHM,
                    "kid": listed.kid,
                    "n": as_b64(numbers.n),
                    "e": as_b64(numbers.e),
                }
            )
        return {"keys": keys}
