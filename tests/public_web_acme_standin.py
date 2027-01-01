"""A stand-in ACME authority (RFC 8555) for the public page's certificate tests (row PW3).

It speaks the protocol the client speaks, in process: it checks every JWS (signature, nonce used
once, URL, account), lets the test decide what HTTP-01 validation fetches (the real route's
answer, a wrong answer or none), and signs the certificate with a CA of its own. Knobs make it
misbehave in the ways a client must refuse. Every key gets its own account; with `caa` set, the
authority reads the name's CAA records there and refuses an order they do not let in. No socket is
opened.
"""

import base64
import dataclasses
import datetime
import hashlib
import json
from collections.abc import Callable
from typing import Any

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec, utils
from cryptography.x509.oid import NameOID

from dreamference.remote.remote_public_acme_response import AcmeResponse
from dreamference.remote.remote_public_web_caa import CaaRecord

BASE = "https://ca.test"
DAY = datetime.timedelta(days=1)


def unb64(text: str) -> bytes:
    return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))


def reply(status: int, body: dict[str, Any] | bytes | None = None, **headers: str) -> AcmeResponse:
    raw = body if isinstance(body, bytes) else json.dumps(body or {}).encode()
    return AcmeResponse(
        status, {key.replace("_", "-"): value for key, value in headers.items()}, raw
    )


@dataclasses.dataclass
class Knobs:
    lifetime_days: int = 90
    bad_nonce_first: bool = False
    authz_name: str | None = None
    offer_http01: bool = True
    token: str = "tok-en_0123456789abcdefghijklmnopqrstuvwxyzABCDEFG"
    cert_name: str | None = None
    foreign_key: bool = False
    fail_new_order: bool = False
    stay_pending: bool = False
    not_before_offset_s: int = 0
    pre_valid: bool = False
    redirect_account: bool = False
    null_challenges: bool = False


class StandInAuthority:
    """The authority; `fetch(name, token)` is what its validation server sees at the name's port 80."""

    def __init__(self, fetch: Callable[[str, str], str | None], now: Callable[[], float]) -> None:
        self.fetch = fetch
        self.now = now
        self.knobs = Knobs()
        self.ca_key = ec.generate_private_key(ec.SECP256R1())
        self.nonces: set[str] = set()
        self.counter = 0
        self.accounts: dict[str, dict[str, str]] = {}
        self.orders: dict[str, dict[str, Any]] = {}
        self.authz: dict[str, dict[str, Any]] = {}
        self.log: list[tuple[str, str]] = []
        self.issued: list[x509.Certificate] = []
        self.csrs: list[x509.CertificateSigningRequest] = []
        self.pems: dict[str, bytes] = {}
        self.bad_nonce_pending = False
        self.caa: Callable[[str], list[CaaRecord]] | None = None

    # -- transport --------------------------------------------------------------------------------

    def request(
        self, method: str, url: str, body: bytes | None, headers: dict[str, str]
    ) -> AcmeResponse:
        self.log.append((method, url))
        if not url.startswith("https://"):
            raise AssertionError(f"plain http to the authority: {url}")
        if url == f"{BASE}/directory":
            return reply(
                200, {key: f"{BASE}/{key}" for key in ("newNonce", "newAccount", "newOrder")}
            )
        if url == f"{BASE}/newNonce":
            return reply(200, replay_nonce=self._nonce())
        assert method == "POST", (method, url)
        assert headers.get("Content-Type") == "application/jose+json"
        return self._post(url, json.loads(body or b"{}"), headers)

    def _nonce(self) -> str:
        self.counter += 1
        nonce = f"nonce-{self.counter}"
        self.nonces.add(nonce)
        return nonce

    def _post(self, url: str, jws: dict[str, str], headers: dict[str, str]) -> AcmeResponse:
        protected = json.loads(unb64(jws["protected"]))
        assert protected["alg"] == "ES256" and protected["url"] == url
        if self.knobs.bad_nonce_first and not self.bad_nonce_pending:
            self.bad_nonce_pending = True
            self.nonces.discard(protected["nonce"])
        if protected["nonce"] not in self.nonces:
            return reply(
                400,
                {"type": "urn:ietf:params:acme:error:badNonce"},
                replay_nonce=self._nonce(),
            )
        self.nonces.discard(protected["nonce"])
        key = self._verify(url, jws, protected)
        payload = json.loads(unb64(jws["payload"])) if jws["payload"] else None
        fresh = self._nonce()
        status, body, extra = self._route(url, payload, key, headers)
        return reply(status, body, replay_nonce=fresh, **extra)

    def _verify(self, url: str, jws: dict[str, str], protected: dict[str, Any]) -> str:
        if "jwk" in protected:
            assert url.endswith("/newAccount") and "kid" not in protected
            jwk = protected["jwk"]
            numbers = ec.EllipticCurvePublicNumbers(
                int.from_bytes(unb64(jwk["x"]), "big"),
                int.from_bytes(unb64(jwk["y"]), "big"),
                ec.SECP256R1(),
            )
            who = jwk["x"]
        else:
            assert protected["kid"] in self.accounts
            who = protected["kid"]
            jwk = self.accounts[who]
            numbers = ec.EllipticCurvePublicNumbers(
                int.from_bytes(unb64(jwk["x"]), "big"),
                int.from_bytes(unb64(jwk["y"]), "big"),
                ec.SECP256R1(),
            )
        raw = unb64(jws["signature"])
        der = utils.encode_dss_signature(
            int.from_bytes(raw[:32], "big"), int.from_bytes(raw[32:], "big")
        )
        numbers.public_key().verify(
            der, f"{jws['protected']}.{jws['payload']}".encode(), ec.ECDSA(hashes.SHA256())
        )
        self.jwk = jwk
        return who

    def thumbprint(self) -> str:
        canonical = json.dumps(
            {"crv": "P-256", "kty": "EC", "x": self.jwk["x"], "y": self.jwk["y"]},
            separators=(",", ":"),
            sort_keys=True,
        )
        return (
            base64.urlsafe_b64encode(hashlib.sha256(canonical.encode()).digest())
            .rstrip(b"=")
            .decode()
        )

    # -- routes -----------------------------------------------------------------------------------

    def _route(  # noqa: PLR0911
        self, url: str, payload: Any, who: str, headers: dict[str, str]
    ) -> tuple[int, Any, dict[str, str]]:
        if url.endswith("/newAccount"):
            if self.knobs.redirect_account:
                return 302, {}, {"location": "https://evil.test/acct"}
            account = {"x": self.jwk["x"], "y": self.jwk["y"]}
            known = [kid for kid, kept in self.accounts.items() if kept == account]
            kid = known[0] if known else f"{BASE}/acct/{len(self.accounts) + 1}"
            self.accounts[kid] = account
            return 201, {"status": "valid"}, {"location": kid}
        if url.endswith("/newOrder"):
            return self._new_order(payload, who)
        if "/authz/" in url:
            return 200, self.authz[url], {}
        if "/chall/" in url:
            return self._challenge(url)
        if "/finalize/" in url:
            return self._finalize(url, payload)
        if "/order/" in url:
            return 200, self.orders[url], {}
        if "/cert/" in url:
            assert headers.get("Accept") == "application/pem-certificate-chain"
            return 200, self.pems[url], {}
        raise AssertionError(url)

    def _permits(self, name: str, account: str) -> bool:
        """Whether the name's `issue` records let `account` in (RFC 8659, RFC 8657)."""
        values = [record.value for record in self.caa(name) if record.tag == "issue"]
        for value in values:
            issuer, *rest = (part.strip() for part in value.split(";"))
            rules = dict(part.split("=", 1) for part in rest)
            if (
                issuer == "letsencrypt.org"
                and rules.get("accounturi", account) == account
                and "http-01" in rules.get("validationmethods", "http-01").split(",")
            ):
                return True
        return not values

    def _new_order(self, payload: dict[str, Any], who: str) -> tuple[int, Any, dict[str, str]]:
        if self.knobs.fail_new_order:
            return 403, {"type": "urn:ietf:params:acme:error:rateLimited"}, {}
        (identifier,) = payload["identifiers"]
        name = identifier["value"]
        if self.caa is not None and not self._permits(name, who):
            return 403, {"type": "urn:ietf:params:acme:error:caa"}, {}
        number = len(self.orders) + 1
        order_url = f"{BASE}/order/{number}"
        authz_url = f"{BASE}/authz/{number}"
        challenges = []
        if self.knobs.offer_http01:
            challenges.append(
                {
                    "type": "http-01",
                    "url": f"{BASE}/chall/{number}",
                    "token": self.knobs.token,
                    "status": "pending",
                }
            )
        challenges.append(
            {
                "type": "dns-01",
                "url": f"{BASE}/chall/dns{number}",
                "token": "dnstoken",
                "status": "pending",
            }
        )
        self.authz[authz_url] = {
            "status": "valid" if self.knobs.pre_valid else "pending",
            "identifier": {"type": "dns", "value": self.knobs.authz_name or name},
            "challenges": challenges,
        }
        if self.knobs.null_challenges:
            self.authz[authz_url]["challenges"] = None
        self.orders[order_url] = {
            "status": "pending",
            "identifiers": [identifier],
            "authorizations": [authz_url],
            "finalize": f"{BASE}/finalize/{number}",
            "name": name,
            "n": number,
        }
        return 201, self.orders[order_url], {"location": order_url}

    def _challenge(self, url: str) -> tuple[int, Any, dict[str, str]]:
        number = url.rsplit("/", 1)[1]
        authz = self.authz[f"{BASE}/authz/{number}"]
        name = self.orders[f"{BASE}/order/{number}"]["name"]
        if self.knobs.stay_pending:
            return 200, {"status": "pending"}, {}
        seen = self.fetch(name, self.knobs.token)
        good = seen == f"{self.knobs.token}.{self.thumbprint()}"
        authz["status"] = "valid" if good else "invalid"
        return 200, {"status": authz["status"]}, {}

    def _finalize(self, url: str, payload: dict[str, str]) -> tuple[int, Any, dict[str, str]]:
        number = url.rsplit("/", 1)[1]
        order = self.orders[f"{BASE}/order/{number}"]
        if self.authz[f"{BASE}/authz/{number}"]["status"] != "valid":
            return 403, {"type": "urn:ietf:params:acme:error:unauthorized"}, {}
        csr = x509.load_der_x509_csr(unb64(payload["csr"]))
        self.csrs.append(csr)
        assert csr.is_signature_valid
        name = self.knobs.cert_name or order["name"]
        public = csr.public_key()
        if self.knobs.foreign_key:
            public = ec.generate_private_key(ec.SECP256R1()).public_key()
        start = datetime.datetime.fromtimestamp(
            self.now() + self.knobs.not_before_offset_s, datetime.UTC
        )
        cert = (
            x509.CertificateBuilder()
            .subject_name(
                x509.Name(
                    [x509.NameAttribute(NameOID.COMMON_NAME, name)] if len(name) <= 64 else []
                )
            )
            .issuer_name(x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "Stand-in CA")]))
            .public_key(public)
            .serial_number(x509.random_serial_number())
            .not_valid_before(start)
            .not_valid_after(start + self.knobs.lifetime_days * DAY)
            .add_extension(x509.SubjectAlternativeName([x509.DNSName(name)]), critical=False)
            .sign(self.ca_key, hashes.SHA256())
        )
        self.issued.append(cert)
        self.pems[f"{BASE}/cert/{number}"] = cert.public_bytes(serialization.Encoding.PEM)
        order["status"] = "valid"
        order["certificate"] = f"{BASE}/cert/{number}"
        return 200, order, {}
