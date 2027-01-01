"""An ACME client (RFC 8555) for the public page's name, HTTP-01 through the box (PW-23, PW-24, PW-26).

The node asks the authority for a certificate for its public name and proves control by answering
the HTTP-01 challenge itself: this module writes the answer into the challenge folder, `ragon web`
serves it on its port-80 listener (reached through the box's port 80 route, PW-12), and the box runs
no ACME client. The key, the CSR and the account stay on the node.

Everything fails closed: a directory with a non-https URL, an authorisation for another name, a
challenge that is not HTTP-01, a certificate for another name or another key, an order that goes
invalid or does not finish in time, an answer larger than a megabyte, a redirect: each ends the
attempt with `AcmeError` and nothing is installed.

The exchange goes through an `AcmeTransport`; the tests give it a stand-in authority and no socket is
opened. The real transport reaches only the https URLs the authority's own directory lists.
`obtain_certificate` refuses to start at `/airgapped on` and when the level cannot be read (PW-27).
"""

import base64
import hashlib
import json
import time
from collections.abc import Callable
from typing import Any, Final

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec, utils
from cryptography.x509.oid import NameOID

from dreamference.remote.remote_public_acme_error import AcmeError
from dreamference.remote.remote_public_acme_http import MAX_BODY
from dreamference.remote.remote_public_acme_issued import IssuedCertificate
from dreamference.remote.remote_public_acme_response import AcmeResponse
from dreamference.remote.remote_public_acme_transport import AcmeTransport
from dreamference.remote.remote_public_web_store import TOKEN, PublicWebStore, valid_name
from dreamference.remote.remote_settings import ACME_PRODUCTION, ACME_STAGING

POLL_ATTEMPTS: Final[int] = 30
POLL_PAUSE_S: Final[float] = 2.0
CLOCK_SKEW_S: Final[int] = 300
HTTP_OK: Final[int] = 200
HTTP_CREATED: Final[int] = 201
HTTP_BAD: Final[int] = 400
JOSE_TYPE: Final[str] = "application/jose+json"
PEM_CHAIN: Final[str] = "application/pem-certificate-chain"
BAD_NONCE: Final[str] = "urn:ietf:params:acme:error:badNonce"
HTTP_01: Final[str] = "http-01"
MAX_COMMON_NAME: Final[int] = 64
VALID: Final[str] = "valid"
P256: Final[str] = "secp256r1"
DIRECTORY_KEYS: Final[tuple[str, ...]] = ("newNonce", "newAccount", "newOrder")
MAX_CHAIN: Final[int] = 5


def _b64(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def _json(data: dict[str, Any]) -> bytes:
    return json.dumps(data, separators=(",", ":"), sort_keys=True).encode()


def _https(url: object) -> str:
    if not isinstance(url, str) or not url.startswith("https://"):
        raise AcmeError("the authority gave a URL that is not https")
    return url


class AcmeClient:
    """One ACME account on one authority."""

    def __init__(
        self,
        directory_url: str,
        transport: AcmeTransport,
        account_key: ec.EllipticCurvePrivateKey,
        sleep: Callable[[float], None] = time.sleep,
        clock: Callable[[], float] = time.time,
    ) -> None:
        """`account_key` is a P-256 key; the directory must be an https URL."""
        self.directory_url = _https(directory_url)
        self.transport = transport
        self.account_key = account_key
        self.sleep = sleep
        self.clock = clock
        self.kid: str | None = None
        # When the name's CAA records were last seen to let this account in.
        self.caa_ok: int | None = None
        self._directory: dict[str, Any] | None = None
        self._nonce: str | None = None

    # -- JWS --------------------------------------------------------------------------------------

    def jwk(self) -> dict[str, str]:
        """The account key as a JWK."""
        numbers = self.account_key.public_key().public_numbers()
        size = 32
        return {
            "crv": "P-256",
            "kty": "EC",
            "x": _b64(numbers.x.to_bytes(size, "big")),
            "y": _b64(numbers.y.to_bytes(size, "big")),
        }

    def thumbprint(self) -> str:
        """RFC 7638 thumbprint of the account key."""
        return _b64(hashlib.sha256(_json(self.jwk())).digest())

    def authorisation(self, token: str) -> str:
        """The key authorisation the HTTP-01 answer must contain."""
        return f"{token}.{self.thumbprint()}"

    def _sign(self, url: str, payload: dict[str, Any] | None, nonce: str) -> bytes:
        protected: dict[str, Any] = {"alg": "ES256", "nonce": nonce, "url": url}
        if self.kid is None:
            protected["jwk"] = self.jwk()
        else:
            protected["kid"] = self.kid
        head = _b64(_json(protected))
        body = "" if payload is None else _b64(_json(payload))
        signed = f"{head}.{body}".encode()
        der = self.account_key.sign(signed, ec.ECDSA(hashes.SHA256()))
        r, s = utils.decode_dss_signature(der)
        raw = r.to_bytes(32, "big") + s.to_bytes(32, "big")
        return _json({"protected": head, "payload": body, "signature": _b64(raw)})

    # -- requests ---------------------------------------------------------------------------------

    def _call(
        self, method: str, url: str, body: bytes | None, headers: dict[str, str]
    ) -> AcmeResponse:
        reply = self.transport.request(method, _https(url), body, headers)
        if len(reply.body) > MAX_BODY:
            raise AcmeError("the authority's answer is too large")
        if reply.headers.get("replay-nonce"):
            self._nonce = reply.headers["replay-nonce"]
        return reply

    def directory(self) -> dict[str, Any]:
        """The authority's directory; every entry it needs must be an https URL."""
        if self._directory is None:
            reply = self._call("GET", self.directory_url, None, {})
            if reply.status != HTTP_OK:
                raise AcmeError(f"the directory answered {reply.status}")
            document = self._object(reply)
            for key in DIRECTORY_KEYS:
                _https(document.get(key))
            self._directory = document
        return self._directory

    @staticmethod
    def _object(reply: AcmeResponse) -> dict[str, Any]:
        try:
            value = json.loads(reply.body)
        except ValueError as error:
            raise AcmeError("the authority's answer is not JSON") from error
        if not isinstance(value, dict):
            raise AcmeError("the authority's answer is not an object")
        return value

    def _fresh_nonce(self) -> str:
        if self._nonce is None:
            reply = self._call("HEAD", self.directory()["newNonce"], None, {})
            if reply.status not in {HTTP_OK, 204}:
                raise AcmeError(f"new-nonce answered {reply.status}")
        nonce, self._nonce = self._nonce, None
        if not nonce:
            raise AcmeError("the authority sent no nonce")
        return nonce

    def post(
        self, url: str, payload: dict[str, Any] | None, accept: str | None = None
    ) -> AcmeResponse:
        """A signed POST (a POST-as-GET when `payload` is None); retried once on a bad nonce."""
        headers = {"Content-Type": JOSE_TYPE}
        if accept:
            headers["Accept"] = accept
        for attempt in (0, 1):
            reply = self._call("POST", url, self._sign(url, payload, self._fresh_nonce()), headers)
            if reply.status in {HTTP_OK, HTTP_CREATED}:
                return reply
            if reply.status < HTTP_BAD:
                raise AcmeError(f"the authority answered {reply.status}, which is not accepted")
            problem = self._problem(reply)
            if attempt == 0 and problem.get("type") == BAD_NONCE:
                continue
            kind = str(problem.get("type", "unknown"))[:120]
            raise AcmeError(f"the authority refused ({reply.status}): {kind}")
        raise AcmeError("unreachable")

    @staticmethod
    def _problem(reply: AcmeResponse) -> dict[str, Any]:
        try:
            value = json.loads(reply.body)
        except ValueError:
            return {}
        return value if isinstance(value, dict) else {}

    # -- account, order, challenge ----------------------------------------------------------------

    def register(self) -> str:
        """Finds or creates the account (no contact is sent); returns its URL."""
        reply = self.post(self.directory()["newAccount"], {"termsOfServiceAgreed": True})
        self.kid = _https(reply.headers.get("location"))
        return self.kid

    def _poll(self, url: str, done: tuple[str, ...]) -> dict[str, Any]:
        for _ in range(POLL_ATTEMPTS):
            document = self._object(self.post(url, None))
            status = document.get("status")
            if status in done:
                return document
            if status in {"invalid", "revoked", "deactivated", "expired"}:
                raise AcmeError(f"the authority ended the exchange as {status}")
            self.sleep(POLL_PAUSE_S)
        raise AcmeError("the authority did not finish in time")

    def _challenge(self, name: str, url: str) -> dict[str, Any]:
        """The HTTP-01 challenge of an authorisation, after checking whom it is for."""
        authorisation = self._object(self.post(url, None))
        identifier = authorisation.get("identifier")
        if identifier != {"type": "dns", "value": name} or authorisation.get("wildcard"):
            raise AcmeError("the authorisation is for another name")
        if authorisation.get("status") == VALID:
            return {"valid": True}
        challenges = authorisation.get("challenges")
        if not isinstance(challenges, list):
            raise AcmeError("the authorisation lists no challenges")
        for challenge in challenges:
            if isinstance(challenge, dict) and challenge.get("type") == HTTP_01:
                token = challenge.get("token")
                if not isinstance(token, str) or not TOKEN.fullmatch(token):
                    raise AcmeError("the authority's token is not acceptable")
                _https(challenge.get("url"))
                return {
                    "valid": False,
                    "token": token,
                    "url": challenge["url"],
                    "authorization": url,
                }
        raise AcmeError("the authority offers no HTTP-01 challenge")

    def obtain(self, name: str, store: PublicWebStore) -> IssuedCertificate:
        """Orders, proves control through `store`'s challenge folder and returns the new certificate."""
        if not valid_name(name):
            raise AcmeError("not a usable public name")
        if self.kid is None:
            self.register()
        order_reply = self.post(
            self.directory()["newOrder"], {"identifiers": [{"type": "dns", "value": name}]}
        )
        order_url = _https(order_reply.headers.get("location"))
        order = self._object(order_reply)
        authorisations = order.get("authorizations")
        if not isinstance(authorisations, list) or len(authorisations) != 1:
            raise AcmeError("the order does not have exactly one authorisation")
        self._prove(name, _https(authorisations[0]), store)
        key = ec.generate_private_key(ec.SECP256R1())
        # A common name is at most 64 bytes; a longer (valid) name goes in the SAN only.
        subject = (
            [x509.NameAttribute(NameOID.COMMON_NAME, name)] if len(name) <= MAX_COMMON_NAME else []
        )
        csr = (
            x509.CertificateSigningRequestBuilder()
            .subject_name(x509.Name(subject))
            .add_extension(x509.SubjectAlternativeName([x509.DNSName(name)]), critical=False)
            .sign(key, hashes.SHA256())
        )
        self.post(
            _https(order.get("finalize")),
            {"csr": _b64(csr.public_bytes(serialization.Encoding.DER))},
        )
        done = self._poll(order_url, (VALID,))
        chain = self.post(_https(done.get("certificate")), None, accept=PEM_CHAIN).body
        return self._checked(name, key, chain, int(self.clock()))

    def _prove(self, name: str, authorisation_url: str, store: PublicWebStore) -> None:
        challenge = self._challenge(name, authorisation_url)
        if challenge["valid"]:
            return
        token = challenge["token"]
        store.put_challenge(token, self.authorisation(token))
        try:
            self.post(challenge["url"], {})
            self._poll(authorisation_url, (VALID,))
        finally:
            store.drop_challenge(token)

    @staticmethod
    def _checked(
        name: str, key: ec.EllipticCurvePrivateKey, chain: bytes, now: int
    ) -> IssuedCertificate:
        """Parses the chain and refuses it unless the leaf is for exactly this name and this key."""
        try:
            certificates = x509.load_pem_x509_certificates(chain)
        except ValueError as error:
            raise AcmeError("the issued chain is not PEM certificates") from error
        if not certificates or len(certificates) > MAX_CHAIN:
            raise AcmeError("the issued chain has no certificate or too many")
        leaf = certificates[0]
        try:
            names = leaf.extensions.get_extension_for_class(x509.SubjectAlternativeName).value
        except x509.ExtensionNotFound as error:
            raise AcmeError("the issued certificate has no names") from error
        if names.get_values_for_type(x509.DNSName) != [name] or len(list(names)) != 1:
            raise AcmeError("the issued certificate is for another name")
        mine = key.public_key().public_bytes(
            serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo
        )
        theirs = leaf.public_key().public_bytes(
            serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo
        )
        if mine != theirs:
            raise AcmeError("the issued certificate is not for this node's key")
        not_before = int(leaf.not_valid_before_utc.timestamp())
        not_after = int(leaf.not_valid_after_utc.timestamp())
        if not_after <= now or not_before > now + CLOCK_SKEW_S or not_after <= not_before:
            raise AcmeError("the issued certificate is not valid now")
        key_pem = key.private_bytes(
            serialization.Encoding.PEM,
            serialization.PrivateFormat.PKCS8,
            serialization.NoEncryption(),
        )
        pem = b"".join(c.public_bytes(serialization.Encoding.PEM) for c in certificates)
        return IssuedCertificate(key_pem, pem, not_before, not_after)


def directory_url(*, staging: bool) -> str:
    """The authority's directory: the production service, or its staging service (PW-26)."""
    return ACME_STAGING if staging else ACME_PRODUCTION


def load_account_key(store: PublicWebStore, *, staging: bool) -> ec.EllipticCurvePrivateKey:
    """The node's account key for this authority; made and kept (0600) on first use."""
    pem = store.account_key(staging=staging)
    if pem is None:
        key = ec.generate_private_key(ec.SECP256R1())
        store.save_account_key(
            key.private_bytes(
                serialization.Encoding.PEM,
                serialization.PrivateFormat.PKCS8,
                serialization.NoEncryption(),
            ),
            staging=staging,
        )
        return key
    loaded = serialization.load_pem_private_key(pem, password=None)
    if not isinstance(loaded, ec.EllipticCurvePrivateKey) or loaded.curve.name != P256:
        raise AcmeError("the stored account key is not a P-256 key")
    return loaded
