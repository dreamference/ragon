"""A secondary node's accounts service: proxy and verify, no store (specs/DREAMFERENCE_AUTH.md §7).

A secondary keeps no accounts. It forwards the authentication routes unchanged to its pinned
primary, holds the primary's key set (re-read every hour and, at most once a minute, on a key id it does
not hold: ENTERPRISE_AUTH §6.2), and keeps the primary's answer to the live
check (`GET /ragon/v1/users/me` with the request's bearer) for 60 s in memory, keyed by the SHA-256
of the bearer. The JWT signature alone never admits a request here: there is no local trust. With
the primary unreachable, a forwarded route answers 503 and an uncached live check answers 401
"authentication server unreachable" (§10). `/ragon/v1/info`, `/ragon/v1/ca.pem` and the
`/backend-api/*` stubs are the gate's own and never reach this service.
"""

import base64
import contextlib
import hashlib
import json
import socket
import ssl
import time
import urllib.error
import urllib.parse
import urllib.request
from collections.abc import Callable
from http import HTTPStatus
from pathlib import Path
from typing import Any, Final

from dreamference.accounts.accounts_oauth import ME_PATH, AccountsOauth, Answer
from dreamference.accounts.accounts_source import (
    CLIENT_ADDRESS_HEADER,
    LOCAL_SOURCE,
    NODE_KEY_HEADER,
    AccountsSource,
)
from dreamference.config.ports import DOOR_PORT
from dreamference.node.join_transport import PAIRING_PATH
from dreamference.node.node_pairing import NodePairing
from dreamference.node.primary_connection import DOOR_CA, MACHINE_CA, PrimaryConnection
from dreamference.node.primary_door import PrimaryDoor
from dreamference.node.service_key import ServiceKey

CACHE_TTL_S: Final[float] = 60.0
CACHE_LIMIT: Final[int] = 4096
FETCH_TIMEOUT_S: Final[float] = 5.0
RELAY_REPLY_LIMIT: Final[int] = 8 * 1024 * 1024
# Successful binary replies include plugin bundles and Git packs.
RELAY_BINARY_LIMIT: Final[int] = 64 * 1024 * 1024
# The held key set is re-read this often, and on an unknown key id no more often than this.
JWKS_REFRESH_S: Final[float] = 3600.0
JWKS_UNKNOWN_KID_S: Final[float] = 60.0
REDISCOVER_S: Final[float] = 30.0
JWT_PARTS: Final[int] = 3
JWKS_PATH: Final[str] = "/.well-known/jwks.json"
USERINFO_PATH: Final[str] = "/oauth/userinfo"
CA_PATH: Final[str] = "/ragon/v1/ca.pem"
INFO_PATH: Final[str] = "/ragon/v1/info"
# The primary's `Retry-After`, carried beside the JSON body from the wire to `relay`.
RETRY_AFTER: Final[str] = ":retry-after"
# The pseudo-header `handle` puts the request's source in.
SOURCE: Final[str] = ":source"
# The most of a node's `/ragon/v1/info` read at first contact.
INFO_LIMIT: Final[int] = 64 * 1024
UNREACHABLE: Final[str] = "authentication server unreachable"
FORWARDED_EXACT: Final[tuple[str, ...]] = (
    "/codex/device",
    "/.well-known/openid-configuration",
    "/ragon/v1/users",
    "/ragon/v1/nodes",
    "/ragon/v1/setup",
)
FORWARDED_PREFIXES: Final[tuple[str, ...]] = (
    "/oauth",
    "/api/accounts/deviceauth",
    "/ragon/v1/users",
    "/ragon/v1/bindings",
    "/ragon/v1/nodes",
    "/ragon/v1/plugins.git",
    "/backend-api/ps/plugins",
    "/backend-api/plugins/featured",
)
PLUGIN_PAGE_ROUTES: Final[frozenset[str]] = frozenset(
    {
        "/backend-api/ps/plugins/list",
        "/backend-api/ps/plugins/search",
        "/backend-api/ps/plugins/installed",
        "/backend-api/ps/plugins/workspace/shared",
    }
)
PLUGIN_SUGGESTED_ROUTE: Final[str] = "/backend-api/ps/plugins/suggested/codex"
PLUGIN_FEATURED_ROUTE: Final[str] = "/backend-api/plugins/featured"
PUBLIC_HOST_HEADER: Final[str] = "x-ragon-public-host"
LOOPBACK_ACCOUNTS_HOST: Final[str] = "127.0.0.1:18100"
BINARY_MARKER: Final[str] = ":binary"
JSON_MIME: Final[str] = "application/json"
METHOD_GET: Final[str] = "GET"
FORWARD_HEADERS: Final[tuple[str, ...]] = (
    "authorization",
    "api-key",
    "content-type",
    "accept",
    "chatgpt-account-id",
    "openai-organization",
)

# method, url, headers, body -> status, JSON body (or None); raises OSError when unreachable.
Transport = Callable[[str, str, dict[str, str], bytes], tuple[int, Any]]


class AccountsSecondary:
    """Same interface as `AccountsOauth` (`handle`), answered by the primary."""

    def __init__(
        self,
        primary_url: str,
        ca_file: Path | None = None,
        transport: Transport | None = None,
        clock: Callable[[], float] = time.monotonic,
        node_id: str | None = None,
        rediscover: Callable[[], str | None] | None = None,
    ) -> None:
        """Binds the service to its pinned primary.

        Args:
            primary_url: The primary's gate, `https://<address>:8000`.
            ca_file: The primary's CA, pinned at first contact; the system store when None.
            transport: Replaces the HTTPS call (tests); raises OSError when the primary is down.
            clock: A monotonic clock in seconds.
            node_id: The primary's id. With it and `ca_file` the primary is asked at its door while
                its model port is closed.
            rediscover: The pinned primary's URL as advertised now, asked when a request does not
                reach it; None when the URL was given by hand.
        """
        self.rediscover = rediscover
        self.rediscovered = float("-inf")
        self.node_id = node_id
        self.primary_url = primary_url.rstrip("/")
        self.ca_file = ca_file
        self.transport = transport or self._https
        self.clock = clock
        self.jwks_document: dict[str, Any] | None = None
        self.jwks_fetched: float | None = None
        # The last re-read an unknown key id caused: the minute's bound counts these alone.
        self.jwks_unknown_at = float("-inf")
        self.cache: dict[str, tuple[float, Answer]] = {}

    @classmethod
    def gate_url(cls, address: str, port: str | int | None) -> str:
        """`https://<address>:<port>` for an advertised address; an IPv6 one in brackets."""
        host = f"[{address.replace('%', '%25')}]" if ":" in address else address  # noqa: PLR2004
        return f"https://{host}:{port or 8000}"

    @classmethod
    def find_primary(
        cls, node_id: str, browse: Callable[[], list[dict[str, str]]] | None = None
    ) -> str | None:
        """The pinned primary's gate URL from its advertisement; another id is ignored (§7).

        Without one it is the DNS name this node was paired by, which counts only with the primary's
        authority pinned (tracker #5516): the name gives the address, the certificate says who answers.
        """
        if browse is None:
            from dreamference.node.node_browser import NodeBrowser

            browse = NodeBrowser.browse
        for entry in browse():
            if entry.get("node") == node_id and entry.get("address"):
                return cls.gate_url(entry["address"], entry.get("port"))
        with contextlib.suppress(OSError, ValueError):
            if cls.ca_path(node_id).is_file():
                return cls.name_path(node_id).read_text(encoding="utf-8").strip() or None
        return None

    @classmethod
    def name_path(cls, node_id: str) -> Path:
        """Where the gate URL with a primary's DNS name is kept, beside its pinned authority."""
        return cls.ca_path(node_id).with_name("dns-name")

    @classmethod
    def ca_path(cls, node_id: str) -> Path:
        """Where a node's pinned CA is kept, `~/.ragon/nodes/<node id>/ca.pem` (§6)."""
        return Path("~/.ragon/nodes").expanduser() / node_id / "ca.pem"

    @classmethod
    def machine_ca_path(cls, node_id: str) -> Path:
        """Where the authority of its model port is kept when the pin is its cluster's."""
        return cls.ca_path(node_id).with_name(MACHINE_CA)

    @classmethod
    def ca_path_at(cls, node_id: str, url: str) -> Path:
        """The file with the authority that the port of `url` shows, as the launcher's `pin::path_at`.

        The door's port (not at a VPN name) shows the cluster's authority, every other the machine's
        own. Neither file beside the pin counts without the pin, and without them the pin does.

        Args:
            node_id: The pinned node's id.
            url: An `https` address of it.

        Returns:
            Path: The file; it may be absent, when nothing is pinned.
        """
        pin = cls.ca_path(node_id)
        parts = urllib.parse.urlsplit(url)
        door = (parts.port or DOOR_PORT) == DOOR_PORT and not NodePairing.is_overlay_name(
            parts.hostname or ""
        )
        beside = pin.with_name(DOOR_CA if door else MACHINE_CA)
        return beside if pin.is_file() and beside.is_file() else pin

    @classmethod
    def fetch_ca(cls, address: str, port: str | int | None, node_id: str) -> bytes:
        """A node's CA at first contact (§6): `/ragon/v1/ca.pem`, then the handshake must chain to it.

        Fetched without verification (there is nothing to verify against yet, as the launcher's
        first contact); the gate's own certificate must then verify against the CA it served, and
        the gate must say, over that CA, that it is `node_id` (`identify`). A primary whose model
        port is closed is met at its door (`fetch_ca_at_door`).

        Raises:
            OSError: The gate is unreachable, served no certificate, its certificate does not
                chain to the CA it served, or it is not the node `node_id`.
        """
        from dreamference.audit.auth_trace import AuthTrace

        first_contact = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        first_contact.check_hostname = False
        first_contact.verify_mode = ssl.CERT_NONE  # first contact: the chain is checked below
        url = cls.gate_url(address, port) + CA_PATH
        try:
            with urllib.request.urlopen(
                url, timeout=FETCH_TIMEOUT_S, context=first_contact
            ) as reply:
                pem = reply.read()
        except (urllib.error.URLError, ssl.SSLError, TimeoutError) as error:
            if cls.port_is_closed(address, port):
                return cls.fetch_ca_at_door(address, node_id)
            raise OSError(f"its gate did not answer ({error})") from error
        if not pem.lstrip().startswith(b"-----BEGIN CERTIFICATE-----"):
            raise OSError("its gate served no CA certificate")
        if not AuthTrace.chains_to_ca(address, int(port or 8000), pem):
            raise OSError("its gate's certificate does not chain to the CA it served")
        cls.identify(address, port, pem, node_id)
        return pem

    @classmethod
    def port_is_closed(cls, address: str, port: str | int | None) -> bool:
        """Whether nobody takes a connection at a primary's model port."""
        try:
            with socket.create_connection((address, int(port or 8000)), FETCH_TIMEOUT_S):
                return False
        except OSError:
            return True

    @classmethod
    def fetch_ca_at_door(cls, address: str, node_id: str) -> bytes:
        """The CA to pin for the primary `node_id` while only its door answers.

        One that is pinned already stays, once the door has proven itself under it. Else it is the
        cluster's authority, which `ragon-admin node primary` on the primary prints too.

        Raises:
            OSError: No door answers, or it is not this primary's.
        """
        door = PrimaryDoor(address, node_id, FETCH_TIMEOUT_S)
        kept = cls.ca_path(node_id)
        try:
            if not kept.is_file():
                return door.first_contact()
            pinned = kept.read_bytes()
            door.connect(pinned).close()
        except (OSError, ValueError) as error:
            raise OSError(f"its model port is closed, and at its door: {error}") from error
        return pinned

    @classmethod
    def identify(cls, address: str, port: str | int | None, pem: bytes, node_id: str) -> None:
        """The gate at `address` says, over the CA `pem`, that it is the primary `node_id` (§6).

        A CA is filed under a node id: only that node's own `/ragon/v1/info`, verified against the
        CA, binds the two, as the launcher's first contact does. A stale or shared advertisement
        (the address now held by another node) is refused here, before anything is written.

        Raises:
            OSError: No answer over the CA, another node id, a primary other than itself, or a
                CA fingerprint other than the one served.
        """
        from dreamference.vllm_server.model_gate_tls import ModelGateTls

        context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        context.check_hostname = False  # the chain counts, as for every pinned-CA call (_https)
        try:
            context.load_verify_locations(cadata=pem.decode("ascii"))
            url = cls.gate_url(address, port) + INFO_PATH
            with urllib.request.urlopen(url, timeout=FETCH_TIMEOUT_S, context=context) as reply:
                info = json.loads(reply.read(INFO_LIMIT))
        except (urllib.error.URLError, ssl.SSLError, TimeoutError, ValueError) as error:
            raise OSError(f"its gate did not say which node it is ({error})") from error
        if not isinstance(info, dict):
            raise OSError("its gate did not say which node it is")
        said = str(info.get("node_id") or "")
        if said.lower() != node_id.lower():
            raise OSError(f"the node at {address} is {said or 'unnamed'}, not {node_id}")
        primary = info.get("primary_id")
        if primary and str(primary).lower() != node_id.lower():
            raise OSError(f"{node_id} is a secondary of {primary}, not a primary")
        served = info.get("ca_fingerprint_sha256")
        if served and served != ModelGateTls.fingerprint(pem):
            raise OSError("its gate names another CA than the one it served")

    # ----- the wire -----------------------------------------------------------------------

    def _https(
        self, method: str, url: str, headers: dict[str, str], body: bytes
    ) -> tuple[int, Any]:
        """One request to the primary, verified against its pinned CA.

        With a pinned CA only the chain counts: the advertisement gives an address, while the
        node's certificate names only its DNS names, and the CA is that one node's alone (§6).
        Where the CA is the whole cluster's, the certificate has to name the primary, at either port
        (`PrimaryConnection`).
        """
        opener = context = None
        if self.ca_file and self.node_id:
            opener = PrimaryConnection.opener(self.node_id, self.ca_file)
        elif self.ca_file:
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
            context.load_verify_locations(cafile=str(self.ca_file))
            context.check_hostname = False
        else:
            context = ssl.create_default_context()
        request = urllib.request.Request(url, data=body or None, headers=headers, method=method)
        wait = None
        try:
            try:
                reply = (
                    opener.open(request, timeout=FETCH_TIMEOUT_S)
                    if opener
                    else urllib.request.urlopen(request, timeout=FETCH_TIMEOUT_S, context=context)
                )
            except urllib.error.HTTPError as error:
                reply = error
                wait = error.headers.get("Retry-After") if error.headers else None
            with reply:
                status = reply.status
                raw_ct = (reply.headers.get("Content-Type") if reply.headers else None) or ""
                binary = bool(raw_ct) and not raw_ct.lower().startswith(JSON_MIME)
                limit = (
                    RELAY_BINARY_LIMIT
                    if status < HTTPStatus.MULTIPLE_CHOICES and binary
                    else RELAY_REPLY_LIMIT
                )
                raw = reply.read(limit + 1)
        except (urllib.error.URLError, ssl.SSLError, TimeoutError) as error:
            raise OSError(UNREACHABLE) from error
        if len(raw) > limit:
            raise OSError(UNREACHABLE)
        if binary and raw:
            return status, {BINARY_MARKER: raw, "content_type": raw_ct}
        try:
            document = json.loads(raw)
        except ValueError:
            return status, None
        if wait and isinstance(document, dict):
            document[RETRY_AFTER] = wait
        return status, document

    def ask(
        self, method: str, path: str, headers: dict[str, str], body: bytes = b""
    ) -> tuple[int, Any]:
        """Sends one request to the primary with only the headers that matter.

        With a node key the address the request came from goes too; the primary counts its
        rate limits by it, and by this node without one (enterprise auth spec §6.1).
        """
        kept = {name: value for name, value in headers.items() if name in FORWARD_HEADERS}
        incoming_host = headers.get("host", "").strip()
        if incoming_host and incoming_host != LOOPBACK_ACCOUNTS_HOST:
            kept[PUBLIC_HOST_HEADER] = incoming_host
        key = ServiceKey.read()
        if key and SOURCE in headers:
            source = headers[SOURCE]
            kept[CLIENT_ADDRESS_HEADER] = "127.0.0.1" if source == LOCAL_SOURCE else source
            kept[NODE_KEY_HEADER] = key
        try:
            return self.transport(method, self.primary_url + path, kept, body)
        except OSError:
            # A change may have arrived before the failure: only a read is sent a second time.
            if not self.follow_primary() or method != METHOD_GET:
                raise
        return self.transport(method, self.primary_url + path, kept, body)

    def follow_primary(self) -> bool:
        """Takes the pinned primary's address as advertised now; True when it is another one.

        Only where the URL was found by discovery, and at most once in `REDISCOVER_S`. The pinned
        CA and node id stay, so the new address has to prove itself as the old one did.
        """
        if self.rediscover is None or self.clock() - self.rediscovered < REDISCOVER_S:
            return False
        self.rediscovered = self.clock()
        url = self.rediscover()
        if url is None or url.rstrip("/") == self.primary_url:
            return False
        self.primary_url = url.rstrip("/")
        return True

    # ----- the routes ---------------------------------------------------------------------

    @classmethod
    def forwarded(cls, route: str) -> bool:
        """True for a route a secondary hands to its primary."""
        if route == PAIRING_PATH or route.startswith(PAIRING_PATH + "/"):
            return False
        return route in FORWARDED_EXACT or any(
            route == prefix or route.startswith(prefix + "/") for prefix in FORWARDED_PREFIXES
        )

    @classmethod
    def unreachable(cls) -> Answer:
        """The §10 row for an authentication route with the primary down."""
        return (
            503,
            {},
            {
                "error": {
                    "message": UNREACHABLE,
                    "type": "invalid_request_error",
                    "param": None,
                    "code": "accounts_unavailable",
                }
            },
        )

    def handle(self, method: str, path: str, headers: dict[str, str], body: bytes) -> Answer:  # noqa: PLR0911
        """Answers one request: the held key and the cached live check, else the primary's answer."""
        split = urllib.parse.urlsplit(path)
        headers = {**headers, SOURCE: AccountsSource.of(headers)}
        route = split.path.rstrip("/") or "/"
        if AccountsOauth.query_has_secret(path):
            return AccountsOauth.unauthorized()
        if route == JWKS_PATH and method == "GET":  # noqa: PLR2004
            asked = urllib.parse.parse_qs(split.query).get("kid")
            return self.jwks(asked[0] if asked else None)
        if route == ME_PATH and method == "GET":  # noqa: PLR2004
            return self.live_check(headers)
        if route == USERINFO_PATH and method in ("GET", "POST"):
            return self.userinfo(headers)
        if route == ME_PATH + "/keys" and method == "POST":  # noqa: PLR2004
            return self.no_minting()
        if not self.forwarded(route):
            return AccountsOauth.api_error(404, "unknown_url", f"Unknown path {route}.")
        target = route + (f"?{split.query}" if split.query else "")
        try:
            status, document = self.ask(method, target, headers, body)
        except OSError:
            fallback = self._plugin_down_fallback(method, route)
            return fallback if fallback is not None else self.unreachable()
        return self.relay(status, document)

    @classmethod
    def _plugin_down_fallback(cls, method: str, route: str) -> Answer | None:
        """Spec §3.2 V18: when the primary is unreachable, plugin catalogue reads answer an empty list."""
        if method != METHOD_GET:
            return None
        if route in PLUGIN_PAGE_ROUTES:
            return 200, {}, {"plugins": [], "pagination": {"next_page_token": None}}
        if route == PLUGIN_SUGGESTED_ROUTE:
            return 200, {}, {"enabled": False, "plugins": []}
        if route == PLUGIN_FEATURED_ROUTE:
            return 200, {}, []
        return None

    def no_minting(self) -> Answer:
        """The 403 for a key minted here: a secondary never mints (as `ragon-admin node user key`)."""
        primary = urllib.parse.urlsplit(self.primary_url).hostname or self.primary_url
        return AccountsOauth.api_error(
            403,
            "secondary_node",
            f"This node is a secondary of {primary}: it keeps no accounts. Mint keys on the primary.",
        )

    @classmethod
    def relay(cls, status: int, document: Any) -> Answer:  # noqa: ANN401
        """The primary's answer, with the `WWW-Authenticate` a 401 carries."""
        headers = {"WWW-Authenticate": 'Bearer realm="ragon"'} if status == 401 else {}  # noqa: PLR2004
        if isinstance(document, list):
            return status, headers, list(document)
        if isinstance(document, dict) and BINARY_MARKER in document:
            headers["Content-Type"] = str(
                document.get("content_type") or "application/octet-stream"
            )
            return status, headers, document[BINARY_MARKER]
        body = dict(document) if isinstance(document, dict) else {}
        wait = body.pop(RETRY_AFTER, None)
        if wait:
            headers["Retry-After"] = str(wait)
        return status, headers, body

    def jwks(self, kid: str | None = None) -> Answer:
        """The primary's key set: fetched at first use, re-read hourly and on an unknown `kid`.

        An unknown key id (a token signed by a key the primary rolled to since the last read) makes
        one re-read, and no more than one a minute. A failed re-read keeps the held set.
        """
        now = self.clock()
        if self.jwks_document is None:
            return self.read_keys(now, keep=False)
        unknown = self.unknown_kid(kid, now)
        if unknown:
            self.jwks_unknown_at = now
        if unknown or now - (self.jwks_fetched or 0.0) >= JWKS_REFRESH_S:
            self.read_keys(now, keep=True)
        return 200, {}, self.jwks_document

    def unknown_kid(self, kid: str | None, now: float) -> bool:
        """True when `kid` is not in the held set and no unknown-kid re-read ran this minute."""
        if not kid or self.jwks_document is None:
            return False
        held = {
            key.get("kid") for key in self.jwks_document.get("keys", []) if isinstance(key, dict)
        }
        return kid not in held and now - self.jwks_unknown_at >= JWKS_UNKNOWN_KID_S

    def read_keys(self, now: float, keep: bool) -> Answer:
        """One read of the primary's JWKS into the held set; `keep` leaves it alone on a failure."""
        try:
            status, document = self.ask("GET", JWKS_PATH, {})
        except OSError:
            self.jwks_fetched = now if keep else self.jwks_fetched  # no hammering a down primary
            return self.unreachable() if not keep else (200, {}, self.jwks_document or {})
        if status != 200 or not isinstance(document, dict):  # noqa: PLR2004
            self.jwks_fetched = now if keep else self.jwks_fetched
            return self.relay(status, document) if not keep else (200, {}, self.jwks_document or {})
        self.jwks_document, self.jwks_fetched = document, now
        return 200, {}, document

    def note_token(self, bearer: str) -> None:
        """A JWT bearer with a key id the held set lacks refreshes the set (bounded to a minute)."""
        parts = bearer.split(".")
        if len(parts) != JWT_PARTS or self.jwks_document is None:
            return
        try:
            header = json.loads(base64.urlsafe_b64decode(parts[0] + "=" * (-len(parts[0]) % 4)))
        except ValueError:
            return
        kid = header.get("kid") if isinstance(header, dict) else None
        if isinstance(kid, str):
            self.jwks(kid)

    # ----- the live check -----------------------------------------------------------------

    def live_check(self, headers: dict[str, str]) -> Answer:
        """`GET /ragon/v1/users/me` for the request's bearer, kept 60 s keyed by its SHA-256.

        An unreachable primary with nothing cached is a 401 "authentication server unreachable".
        """
        bearer = AccountsOauth.credential(headers)
        if bearer is None:
            return AccountsOauth.unauthorized()
        digest = hashlib.sha256(bearer.encode("latin-1", "replace")).hexdigest()
        self.note_token(bearer)
        now = self.clock()
        hit = self.cache.get(digest)
        if hit is not None and now - hit[0] < CACHE_TTL_S:
            return hit[1]
        try:
            status, document = self.ask("GET", ME_PATH, headers)
        except OSError:
            status_, headers_, body = AccountsOauth.api_error(401, "invalid_api_key", UNREACHABLE)
            return status_, headers_, body
        answer = self.relay(status, document)
        if not isinstance(answer[2], dict):
            answer = (answer[0], answer[1], {})
        if len(self.cache) >= CACHE_LIMIT:
            self.cache.pop(next(iter(self.cache)))
        self.cache[digest] = (now, answer)
        return answer

    def userinfo(self, headers: dict[str, str]) -> Answer:
        """OpenID userinfo from the live check; an unreachable primary is a 503 (the gate's cue)."""
        status, answer_headers, document = self.live_check(headers)
        if status == 401 and document.get("error", {}).get("message") == UNREACHABLE:  # noqa: PLR2004
            return self.unreachable()
        if status != 200:  # noqa: PLR2004
            return status, answer_headers, document
        name = document.get("username", "")
        return (
            200,
            {},
            {
                "sub": document.get("user_id", ""),
                "email": name,
                "name": name,
                "preferred_username": name,
                # An API key's reference: this node's gate counts the key's usage by it.
                **({"key_ref": document["key_ref"]} if document.get("key_ref") else {}),
            },
        )
