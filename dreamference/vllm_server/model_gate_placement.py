"""Placement and secondaries for remote sessions (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.2).

Executed inside the gate's container beside `model_gate_service.py`, so it uses the standard
library only. Without `placement.json` in the gate's state folder none of it applies: every attach
is served on the node itself, exactly as before.

The primary decides where an attach goes (the rule of owner answer Q6, `choose`). A secondary that
gets an attach asks the primary through `POST /ragon/v1/sessions/place`, with the user's own bearer
(the primary checks it itself) and a node signature; the primary answers with a node and a short
ticket. The node that holds the attach opens a TLS connection to the chosen node under that node's
pinned CA and hands the upgrade on with the ticket in place of the bearer.

The ticket and the node calls are keyed MACs, one key per primary-secondary pair (a secondary holds
only its own key, so it can mint a ticket for itself and for nobody else). A ticket names the
account, the node that verifies it, a 30 s lifetime and a nonce that works once. Every failure
refuses; the one fallback is to serve on this node when the primary cannot be reached at all.

`placement.json`::

    {"node_id": "...", "role": "primary" | "secondary", "capacity": 12, "models": ["m"],
     "key": "<hex>",                                                  # secondary: its own key
     "primary": {"node_id", "host", "port", "ca_file", "server_name"}, # secondary
     "peers": [{"node_id", "host", "port", "ca_file", "server_name", "key", "models"}]}  # primary
"""

import asyncio
import base64
import contextlib
import hashlib
import hmac
import importlib
import ipaddress
import json
import re
import secrets
import socket
import ssl
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Final

try:
    from . import model_gate_io as gate_io
except ImportError:  # standalone modules copied into the gate container
    gate_io = importlib.import_module("model_gate_io")


PLACEMENT_FILE: Final[str] = "placement.json"
MODELS_FILE: Final[str] = "account-models.json"
LAST_FILE: Final[str] = "placement-last.json"
PLACE_PATH: Final[str] = "/ragon/v1/sessions/place"
STATUS_PATH: Final[str] = "/ragon/v1/sessions/status"
TICKET_HEADER: Final[bytes] = b"ragon-node-ticket"
NODE_HEADER: Final[bytes] = b"ragon-node"
TIME_HEADER: Final[bytes] = b"ragon-node-time"
MAC_HEADER: Final[bytes] = b"ragon-node-mac"
ATTACHED: Final[str] = "attached"
LENGTH_HEADER: Final[bytes] = b"content-length"
CHUNKED_HEADER: Final[bytes] = b"transfer-encoding"
TICKET_TTL_S: Final[float] = 30.0
CALL_SKEW_S: Final[float] = 30.0
CALL_TIMEOUT_S: Final[float] = 3.0
HANDSHAKE_TIMEOUT_S: Final[float] = 3.0
CONNECT_BACKSTOP_S: Final[float] = CALL_TIMEOUT_S + HANDSHAKE_TIMEOUT_S + 1.0
STATUS_TTL_S: Final[float] = 5.0
BODY_LIMIT: Final[int] = 4096
ANSWER_LIMIT: Final[int] = 64 * 1024
TABLE_LIMIT: Final[int] = 4096
MAX_COUNT: Final[int] = (1 << 31) - 1
DEFAULT_CAPACITY: Final[int] = 12
TICKET_KEY_LABEL: Final[bytes] = b"ragon-session-ticket"
CALL_KEY_LABEL: Final[bytes] = b"ragon-node-call"
PRIMARY: Final[str] = "primary"
SECONDARY: Final[str] = "secondary"
LOCAL: Final[str] = "local"
FORWARD: Final[str] = "forward"
REFUSE: Final[str] = "refuse"
HTTP_OK: Final[int] = 200
HTTP_UNAUTHORIZED: Final[int] = 401
HTTP_BAD_GATEWAY: Final[int] = 502
HTTP_UNAVAILABLE: Final[int] = 503
MIN_KEY_BYTES: Final[int] = 16
MAX_PEERS: Final[int] = 64
MANAGED_CA_ROOT: Final[Path] = Path("/ragon-gate/placement")
MAX_DIAL_ADDRESSES: Final[int] = 8
SCOPED_SOCKADDR_LEN: Final[int] = 4
SCOPE_MARK: Final[str] = "%"
OVERLAY_NET: Final[ipaddress.IPv4Network] = ipaddress.IPv4Network("100.64.0.0/10")


class NodeUnavailableError(OSError):
    """No connection to the node could be established."""


def derive(key: bytes, label: bytes) -> bytes:
    """A key for one purpose, so a ticket's MAC is never a node call's."""
    return hmac.new(key, label, hashlib.sha256).digest()


@dataclass
class Target:
    """Where a node is and how to trust it: its address and the CA its certificate chains to."""

    node_id: str
    host: str
    port: int
    ca_file: str
    server_name: str

    _trust: ssl.SSLContext | None = field(default=None, init=False, repr=False, compare=False)

    def load_trust(self, ca: bytes) -> ssl.SSLContext:
        """Pin the trust for this target before its placement snapshot becomes visible."""
        pem = ca.decode("ascii")
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        context.load_verify_locations(cadata=pem)
        if not context.cert_store_stats()["x509_ca"]:
            raise ValueError("node trust has no CA")
        self._trust = context
        return context

    def context(self) -> ssl.SSLContext:
        """Return this target's pinned client context, also for directly constructed targets."""
        return self._trust or self.load_trust(
            gate_io.read_regular(Path(self.ca_file), gate_io.CA_LIMIT)
        )


@dataclass
class Peer:
    """A secondary as the primary knows it."""

    target: Target
    key: bytes
    models: list[str] | None = None
    status: tuple[float, dict[str, Any] | None] | None = None


@dataclass
class Config:
    """The parsed `placement.json`."""

    node_id: str
    role: str
    capacity: int = DEFAULT_CAPACITY
    models: list[str] | None = None
    key: bytes = b""
    primary: Target | None = None
    peers: dict[str, Peer] = field(default_factory=dict)


@dataclass
class View:
    """One node as the rule sees it."""

    node_id: str
    primary: bool
    up: bool
    room: bool
    load: float
    models: list[str] | None

    def serves(self, model: str | None) -> bool:
        """True when the node serves the model (no model asked, or none listed, serves all)."""
        return model is None or self.models is None or model in self.models


@dataclass
class Decision:
    """What the front door does with an attach."""

    kind: str
    target: Target | None = None
    ticket: str | None = None
    status: int = 0
    message: str = ""
    code: str = ""
    receipt: str | None = None


def b64(raw: bytes) -> str:
    """URL-safe base64 without padding."""
    return base64.urlsafe_b64encode(raw).rstrip(b"=").decode("ascii")


def unb64(text: str) -> bytes:
    """The inverse of `b64`; raises ValueError on bad input."""
    return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))


class Ticket:
    """The short ticket the primary signs for an attach (§7.2)."""

    @classmethod
    def mint(
        cls, key: bytes, claims: dict[str, str | None], now: float, ttl: float = TICKET_TTL_S
    ) -> tuple[str, str]:
        """A ticket for one verifying node.

        Args:
            key: The pair's key.
            claims: `aud` (the verifying node), `sub` (the account), `iss` (who asked, for a
                ticket the primary verifies) and `to` (the node the primary hands it on to).
            now: The time.
            ttl: Seconds of life.

        Returns:
            tuple[str, str]: The ticket and its nonce.
        """
        nonce = secrets.token_hex(16)
        payload = {**claims, "exp": int(now + ttl), "jti": nonce}
        body = b64(json.dumps(payload, sort_keys=True).encode())
        mac = hmac.new(derive(key, TICKET_KEY_LABEL), body.encode(), hashlib.sha256).hexdigest()
        return f"{body}.{mac}", nonce

    @classmethod
    def claims_of(cls, token: str) -> dict[str, Any] | None:
        """The claims inside a ticket, unchecked (only to find which key to check it with)."""
        try:
            payload = json.loads(unb64(token.split(".", 1)[0]))
        except (ValueError, UnicodeError):
            return None
        return payload if isinstance(payload, dict) else None

    @classmethod
    def check(cls, key: bytes, token: str, audience: str, now: float) -> dict[str, Any] | None:
        """The claims of a ticket whose MAC, audience and lifetime hold; None otherwise.

        The MAC is compared in constant time, and a ticket without an account, a nonce or an
        integer expiry is refused.
        """
        body, _, mac = token.partition(".")
        want = hmac.new(derive(key, TICKET_KEY_LABEL), body.encode(), hashlib.sha256).hexdigest()
        if not hmac.compare_digest(want.encode(), mac.encode("ascii", "replace")):
            return None
        claims = cls.claims_of(token)
        if claims is None or claims.get("aud") != audience:
            return None
        expiry = claims.get("exp")
        if not isinstance(expiry, int) or isinstance(expiry, bool) or expiry < now:
            return None
        if not isinstance(claims.get("sub"), str) or not claims["sub"]:
            return None
        if not isinstance(claims.get("jti"), str) or not claims["jti"]:
            return None
        return claims


class NodeCall:
    """The signature on a call between two nodes (`ragon-node`, `-time`, `-mac`)."""

    @classmethod
    def mac(cls, key: bytes, parts: tuple[str, str, str, str], body: bytes) -> str:
        """The MAC over method, path, time, caller and the body's digest."""
        text = "\n".join(parts) + "\n" + hashlib.sha256(body).hexdigest()
        return hmac.new(derive(key, CALL_KEY_LABEL), text.encode(), hashlib.sha256).hexdigest()

    @classmethod
    def headers(
        cls, key: bytes, caller: str, method: str, path: str, body: bytes, now: float
    ) -> list[tuple[str, str]]:
        """The three headers a node adds to a call it makes."""
        stamp = str(int(now))
        mac = cls.mac(key, (method, path, stamp, caller), body)
        return [
            (NODE_HEADER.decode(), caller),
            (TIME_HEADER.decode(), stamp),
            (MAC_HEADER.decode(), mac),
        ]

    @classmethod
    def verify(
        cls, key: bytes, request: tuple[str, str, bytes], values: dict[bytes, bytes], now: float
    ) -> bool:
        """True when the call's MAC holds for this key and its time is within the skew."""
        method, path, body = request
        try:
            caller = values[NODE_HEADER].decode("ascii")
            stamp = values[TIME_HEADER].decode("ascii")
            mac = values[MAC_HEADER].decode("ascii")
            moment = int(stamp)
        except (KeyError, ValueError, UnicodeError):
            return False
        if abs(now - moment) > CALL_SKEW_S:
            return False
        want = cls.mac(key, (method, path, stamp, caller), body)
        return hmac.compare_digest(want.encode(), mac.encode("ascii", "replace"))


class Rule:
    """The placement rule (owner answer Q6)."""

    @classmethod
    def choose(cls, last: str | None, nodes: list[View], model: str | None = None) -> View | None:
        """The node an attach goes to; None when no node can take it.

        In order: (1) the node where the account last attached, if it is up and serves the model;
        (2) the primary, if it is up, has room and serves the model; (3) the least-loaded
        secondary that is up and serves the model (a full one still counts: the app-server then
        answers with Codex's own overload error). "Room" is fewer sessions than the node's
        capacity; "load" is sessions over capacity; "serves the model" is the model in the node's
        list, or no list.
        """
        by_id = {node.node_id: node for node in nodes}
        previous = by_id.get(last or "")
        if previous is not None and previous.up and previous.serves(model):
            return previous
        for node in nodes:
            if node.primary and node.up and node.room and node.serves(model):
                return node
        able = [n for n in nodes if not n.primary and n.up and n.serves(model)]
        return min(able, key=lambda n: (n.load, n.node_id)) if able else None


class GatePlacement:
    """One gate's placement: its config, the primary's rule, tickets, and the node calls."""

    def __init__(self, state_dir: str, clock: Any = time.time) -> None:  # noqa: ANN401
        """Set up.

        Args:
            state_dir: The gate's state folder (`placement.json`, `placement-last.json`).
            clock: Wall-clock seconds.
        """
        self.state_dir = Path(state_dir)
        self.clock = clock
        self.sessions = 0
        self.forwarded: dict[str, int] = {}
        self.parsed: tuple[tuple[int, ...], Config | None] | None = None
        self.issued: dict[str, tuple[float, dict[str, Any]]] = {}
        self.unusable = False
        self.pending: dict[str, tuple[float, str, str]] = {}
        self.used: dict[str, float] = {}
        self.last: dict[str, str] | None = None

    # -- the file --------------------------------------------------------------------------

    @classmethod
    def target_of(cls, record: Any) -> Target | None:  # noqa: ANN401
        """A node's address from the file; None when anything is missing or of the wrong kind."""
        if not isinstance(record, dict):
            return None
        node_id, host, port = record.get("node_id"), record.get("host"), record.get("port")
        ca_file = record.get("ca_file")
        if not (isinstance(node_id, str) and node_id and isinstance(host, str) and host):
            return None
        if not isinstance(port, int) or isinstance(port, bool) or not 0 < port < 65536:  # noqa: PLR2004
            return None
        if not isinstance(ca_file, str) or not ca_file:
            return None
        name = record.get("server_name")
        return Target(
            node_id, host, port, ca_file, name if isinstance(name, str) and name else host
        )

    @classmethod
    def local_ip(cls, text: str) -> bool:
        """True for a loopback, private, link-local or overlay (100.64/10) address; else False."""
        try:
            address = ipaddress.ip_address(text.split("%", 1)[0])
        except ValueError:
            return False
        if isinstance(address, ipaddress.IPv4Address) and address in OVERLAY_NET:
            return True
        return address.is_loopback or address.is_private or address.is_link_local

    @classmethod
    async def dial_addresses(cls, host: str, port: int) -> list[str]:
        """The addresses to dial for a node's host, checked when the connection is made.

        The name is resolved now and every address it gives must be local (loopback, private,
        link-local, overlay); one that is not refuses the dial (`OSError`), so a name that
        resolves outside the local network is never connected to. Each address keeps its IPv6
        numeric scope suffix. Oversized responses are refused. The caller tries the distinct
        answers in order and keeps the host name for TLS.
        """
        try:
            infos = await asyncio.get_running_loop().getaddrinfo(
                host, port, type=socket.SOCK_STREAM
            )
        except socket.gaierror as error:
            raise NodeUnavailableError("node address unavailable") from error
        if len(infos) > MAX_DIAL_ADDRESSES:
            raise OSError("too many resolved node addresses")
        addresses: list[str] = []
        for info in infos:
            sockaddr: tuple[Any, ...] = info[4]
            text = str(sockaddr[0])
            scope = sockaddr[3] if len(sockaddr) >= SCOPED_SOCKADDR_LEN else 0
            if scope and SCOPE_MARK not in text:
                text = f"{text}{SCOPE_MARK}{scope}"
            if not cls.local_ip(text):
                raise OSError(f"{host} does not resolve to a local address")
            if text not in addresses:
                addresses.append(text)
        if not addresses:
            raise OSError(f"{host} does not resolve to a local address")
        return addresses

    @classmethod
    async def open_connection(
        cls,
        host: str,
        port: int,
        **kwargs: Any,  # noqa: ANN401
    ) -> tuple[asyncio.StreamReader, asyncio.StreamWriter]:
        """Connects to the first validated address of a host that accepts; `OSError` when none.

        Raises:
            OSError: The host resolves off the local network, or every address refused.
        """
        context = kwargs.pop("ssl", None)
        if context is None:
            return await cls.connect_plain(host, port, kwargs)
        server_hostname = kwargs.pop("server_hostname", None)
        reader, writer = await cls.connect_plain(host, port, kwargs)
        try:
            async with asyncio.timeout(HANDSHAKE_TIMEOUT_S):
                await writer.start_tls(
                    context,
                    server_hostname=server_hostname,
                    ssl_handshake_timeout=HANDSHAKE_TIMEOUT_S,
                )
        except ssl.SSLError:
            writer.transport.abort()
            raise
        except Exception as error:
            writer.transport.abort()
            # The node was reached, so a reset, EOF or stall in the handshake is not "no node":
            # it is an `OSError` that is not `NodeUnavailableError` (a refusal, never a local serve).
            raise ConnectionError("node TLS handshake failed") from error
        except BaseException:
            writer.transport.abort()
            raise
        return reader, writer

    @classmethod
    async def connect_plain(
        cls, host: str, port: int, kwargs: dict[str, Any]
    ) -> tuple[asyncio.StreamReader, asyncio.StreamWriter]:
        """The TCP connection alone: only a failure here means the node cannot be reached.

        Raises:
            NodeUnavailableError: Every validated address refused, or the connect timed out.
        """
        try:
            async with asyncio.timeout(CALL_TIMEOUT_S):
                return await cls.dial_first(host, port, kwargs)
        except TimeoutError as error:
            raise NodeUnavailableError("node connection timed out") from error

    @classmethod
    async def dial_first(
        cls, host: str, port: int, kwargs: dict[str, Any]
    ) -> tuple[asyncio.StreamReader, asyncio.StreamWriter]:
        """The first validated address that accepts a TCP connection; `NodeUnavailableError` if none."""
        last: OSError | None = None
        for address in await cls.dial_addresses(host, port):
            try:
                return await asyncio.open_connection(address, port, **kwargs)
            except ssl.SSLError:
                raise
            except OSError as error:
                last = error
        raise NodeUnavailableError(str(last)) from last

    @classmethod
    def key_of(cls, text: Any) -> bytes | None:  # noqa: ANN401
        """A node key from its hex text; None when it is not at least 16 bytes of hex."""
        try:
            key = bytes.fromhex(text) if isinstance(text, str) else b""
        except ValueError:
            return None
        return key if len(key) >= MIN_KEY_BYTES else None

    @classmethod
    def models_of(cls, value: Any) -> list[str] | None:  # noqa: ANN401
        """A model list, unrestricted when absent and empty when malformed."""
        if isinstance(value, list) and all(isinstance(item, str) for item in value):
            return list(value)
        return None if value is None else []

    def config(self) -> Config | None:
        """The parsed file, re-read when it changes; None when there is none or it is unusable.

        `unusable` says which: True when the file is there but cannot be read or parsed. The
        front door refuses attaches then (fail closed); an absent file means no placement.
        """
        path = self.state_dir / PLACEMENT_FILE
        self.unusable = False
        try:
            info = path.lstat()
        except FileNotFoundError:
            self.parsed = None
            return None
        except OSError:
            self.unusable = True
            return None
        stamp = (info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns)
        if self.parsed is not None and self.parsed[0] == stamp:
            self.unusable = self.parsed[1] is None
            return self.parsed[1]
        try:
            data = json.loads(gate_io.read_regular(path, gate_io.STATE_LIMIT, info))
            config = self.parse(data) if isinstance(data, dict) else None
            if config is not None:
                self.load_trust(config)
        except (OSError, ValueError, RecursionError):
            self.unusable = True
            return None
        self.parsed = (stamp, config)
        self.unusable = config is None
        return config

    def load_trust(self, config: Config) -> None:
        """Load all trust before publishing the snapshot, including a legacy flat CA."""
        targets = [peer.target for peer in config.peers.values()]
        if config.primary is not None:
            targets.append(config.primary)
        for target in targets:
            path = Path(target.ca_file)
            if path.is_relative_to(MANAGED_CA_ROOT):
                relative = path.relative_to(MANAGED_CA_ROOT)
                root = self.state_dir / MANAGED_CA_ROOT.name
                ca = gate_io.read_managed_ca(root, relative)
            else:
                ca = gate_io.read_regular(path, gate_io.CA_LIMIT)
            target.load_trust(ca)

    @classmethod
    def peers_of(cls, value: Any, node_id: str) -> dict[str, Peer] | None:  # noqa: ANN401
        """A primary's peers from the file; None when the container or any record is unusable."""
        if value is None:
            return {}
        if not isinstance(value, list) or len(value) > MAX_PEERS:
            return None
        keys: set[bytes] = set()
        peers: dict[str, Peer] = {}
        for record in value:
            target = cls.target_of(record)
            key = cls.key_of(record.get("key") if isinstance(record, dict) else None)
            if target is None or key is None or target.node_id == node_id:
                return None
            if target.node_id in peers or key in keys:
                return None
            keys.add(key)
            peers[target.node_id] = Peer(target, key, cls.models_of(record.get("models")))
        return peers

    @classmethod
    def parse(cls, data: dict[str, Any]) -> Config | None:
        """A `Config` from the file's object; None when it is unusable (then nothing is placed)."""
        node_id, role = data.get("node_id"), data.get("role")
        capacity = data.get("capacity", DEFAULT_CAPACITY)
        if not isinstance(node_id, str) or not node_id or role not in (PRIMARY, SECONDARY):
            return None
        if (
            not isinstance(capacity, int)
            or isinstance(capacity, bool)
            or not 1 <= capacity <= MAX_COUNT
        ):
            return None
        config = Config(node_id, role, capacity, cls.models_of(data.get("models")))
        if role == SECONDARY:
            key = cls.key_of(data.get("key"))
            primary = cls.target_of(data.get("primary"))
            if key is None or primary is None:
                return None
            config.key, config.primary = key, primary
            return config
        peers = cls.peers_of(data.get("peers"), node_id)
        if peers is None:
            return None
        config.peers = peers
        return config

    # -- the primary's rule ----------------------------------------------------------------

    def last_table(self) -> dict[str, str]:
        """Where each account last attached (kept in a file, so a restart keeps it)."""
        if self.last is None:
            try:
                data = json.loads(
                    gate_io.read_regular(self.state_dir / LAST_FILE, gate_io.STATE_LIMIT)
                )
            except (OSError, ValueError, RecursionError):
                data = {}
            self.last = (
                {k: v for k, v in data.items() if isinstance(k, str) and isinstance(v, str)}
                if isinstance(data, dict)
                else {}
            )
        return self.last

    def remember_last(self, user: str, node_id: str) -> None:
        """Records where an account attached, bounded and written atomically (best effort)."""
        table = self.last_table()
        table.pop(user, None)
        while len(table) >= TABLE_LIMIT:
            table.pop(next(iter(table)))
        table[user] = node_id
        target = self.state_dir / LAST_FILE
        encoded = json.dumps(table).encode()
        if len(encoded) > gate_io.STATE_LIMIT:
            return
        with contextlib.suppress(OSError):
            gate_io.write_private(target, encoded)

    async def report(self, config: Config, peer: Peer) -> dict[str, Any] | None:
        """A secondary's status (`sessions`, `capacity`, `models`), kept 5 s; None when down."""
        now = self.clock()
        held = peer.status
        if held is not None and now - held[0] < STATUS_TTL_S:
            return held[1]
        report: dict[str, Any] | None = None
        try:
            status, document = await self.call(
                peer.target, "GET", STATUS_PATH, b"", (peer.key, config.node_id), None
            )
        except (OSError, TimeoutError, ssl.SSLError):
            status, document = 0, None
        if status == HTTP_OK and isinstance(document, dict):
            report = self.read_report(document)
        peer.status = (now, report)
        return report

    @classmethod
    def read_report(cls, document: dict[str, Any]) -> dict[str, Any] | None:
        """A status document's numbers, or None when they are not a count and a capacity."""
        sessions, capacity = document.get("sessions"), document.get("capacity")
        for value in (sessions, capacity):
            if not isinstance(value, int) or isinstance(value, bool):
                return None
        if not isinstance(capacity, int) or not isinstance(sessions, int):
            return None
        if not 1 <= capacity <= MAX_COUNT or not 0 <= sessions <= MAX_COUNT:
            return None
        return {
            "sessions": sessions,
            "capacity": capacity,
            "models": cls.models_of(document.get("models")),
        }

    async def views(self, config: Config) -> list[View]:
        """Every node the primary knows, as the rule sees it."""
        nodes = [
            View(
                config.node_id,
                True,
                True,
                self.sessions < config.capacity,
                self.sessions / config.capacity,
                config.models,
            )
        ]
        peers = list(config.peers.values())
        reports = await asyncio.gather(*(self.report(config, peer) for peer in peers))
        for peer, report in zip(peers, reports, strict=True):
            if report is None:
                nodes.append(View(peer.target.node_id, False, False, False, 1.0, None))
                continue
            held = max(report["sessions"], self.forwarded.get(peer.target.node_id, 0))
            nodes.append(
                View(
                    peer.target.node_id,
                    False,
                    True,
                    held < report["capacity"],
                    held / report["capacity"],
                    peer.models if peer.models is not None else report["models"],
                )
            )
        return nodes

    def issue(self, key: bytes, claims: dict[str, str | None]) -> str:
        """A ticket, remembered when the primary will itself be asked to verify it."""
        now = self.clock()
        ticket, nonce = Ticket.mint(key, claims, now)
        if claims.get("iss"):
            self.sweep(self.issued, now)
            self.issued[nonce] = (now + TICKET_TTL_S, {**claims, "exp": int(now + TICKET_TTL_S)})
        return ticket

    def sweep(self, table: dict[str, Any], now: float) -> None:
        """Drops what has expired; a table that is still full refuses the next entry (`room`)."""
        for name in [n for n, held in table.items() if self.expiry(held) < now]:
            table.pop(name)

    @classmethod
    def expiry(cls, held: Any) -> float:  # noqa: ANN401
        """The expiry in a table's value (a number, or a tuple that starts with one)."""
        return float(held[0] if isinstance(held, tuple) else held)

    def room(self, table: dict[str, Any]) -> bool:
        """True while a nonce table can take one more entry."""
        self.sweep(table, self.clock())
        return len(table) < TABLE_LIMIT

    def account_model(self, user: str) -> str | None:
        """Reads the primary's operator-managed model assignment for an authenticated account."""
        try:
            table = json.loads(
                gate_io.read_regular(self.state_dir / MODELS_FILE, gate_io.STATE_LIMIT)
            )
        except FileNotFoundError:
            return None
        if not isinstance(table, dict):
            raise ValueError("invalid account model table")
        model = table.get(user)
        if user in table and not (isinstance(model, str) and model.strip() and model.isprintable()):
            raise ValueError("invalid account model")
        return model

    async def place(
        self, config: Config, user: str, hint: dict[str, Any], via: str | None
    ) -> Decision:
        """The primary's choice for an account: serve here, or forward to a secondary.

        Args:
            config: The primary's config.
            user: The account, taken from a bearer the primary verified.
            hint: What the client or secondary asked for; only `model` is read.
            via: The secondary that asked, or None for an attach at the primary.
        """
        try:
            model = self.account_model(user) or hint.get("model")
        except (OSError, ValueError, RecursionError):
            return self.refusal(503, "Account model unavailable.", "no_node")
        chosen = Rule.choose(self.last_table().get(user), await self.views(config), model)
        if chosen is None or not self.room(self.issued):
            return Decision(
                REFUSE, status=503, message="No node can take the session now.", code="no_node"
            )
        if via is None:
            if chosen.primary:
                return Decision(LOCAL)
            peer = config.peers[chosen.node_id]
            ticket = self.issue(peer.key, {"aud": peer.target.node_id, "sub": user})
            return Decision(FORWARD, peer.target, ticket)
        if chosen.node_id == via:
            return self.local_receipt(via, user)
        # The secondary that asked reaches only the primary: the ticket is for the primary, which
        # hands the attach on to the chosen node.
        asker = config.peers[via]
        ticket = self.issue(
            asker.key,
            {"aud": config.node_id, "sub": user, "iss": via, "to": chosen.node_id},
        )
        return Decision(FORWARD, None, ticket)

    def local_receipt(self, via: str, user: str) -> Decision:
        """Reserve a bounded, single-use confirmation for an upgrade on the asking node."""
        if not self.room(self.pending):
            return self.refusal(503, "Too many pending attaches.", "no_node")
        receipt = secrets.token_urlsafe(24)
        self.pending[receipt] = (self.clock() + TICKET_TTL_S, via, user)
        return Decision(LOCAL, receipt=receipt)

    def confirm(self, receipt: str, caller: str, user: str) -> bool:
        """Records a successful secondary upgrade once, for the account and node placed there."""
        self.sweep(self.pending, self.clock())
        held = self.pending.get(receipt)
        if held is None or held[1:] != (caller, user):
            return False
        del self.pending[receipt]
        self.remember_last(user, caller)
        return True

    # -- tickets ---------------------------------------------------------------------------

    def ticket_key(self, config: Config, claims: dict[str, Any]) -> tuple[bytes, str | None] | None:
        """The key a ticket is checked with and who asked for it; None when the node has none.

        A secondary has its own key. The primary uses the key of the secondary the ticket names as
        its asker, and only when it knows that secondary.
        """
        if config.role == SECONDARY:
            return config.key, None
        issuer = claims.get("iss")
        peer = config.peers.get(issuer) if isinstance(issuer, str) else None
        return (peer.key, issuer) if peer is not None else None

    def verify_ticket(self, config: Config | None, token: str) -> tuple[str, str | None] | None:
        """The account, and the node to hand on to, of a valid ticket; None refuses the attach.

        A secondary checks the MAC under its own key. The primary checks it under the asking
        secondary's key and also requires that it issued the nonce for that secondary; a ticket
        works once either way, and a full nonce table refuses.
        """
        claims = Ticket.claims_of(token)
        keyed = self.ticket_key(config, claims) if config is not None and claims else None
        if config is None or keyed is None:
            return None
        valid = Ticket.check(keyed[0], token, config.node_id, self.clock())
        handed = valid.get("to") if valid is not None else None
        if valid is None or not self.spend(config, valid, keyed[1]):
            return None
        if (handed is not None and not isinstance(handed, str)) or (
            config.role == SECONDARY and handed not in (None, config.node_id)
        ):
            return None
        return str(valid["sub"]), handed if handed != config.node_id else None

    def spend(self, config: Config, valid: dict[str, Any], issuer: str | None) -> bool:
        """Uses a valid ticket's nonce up: False when it was used, or the primary did not issue it."""
        nonce = str(valid["jti"])
        if issuer is not None:
            held = self.issued.get(nonce)
            # Every claim must be the one the primary issued: a secondary holds its own key, so it
            # can MAC any payload, but not change who the ticket is for or where it goes.
            same = held is not None and all(
                valid.get(name) == held[1].get(name) for name in ("aud", "sub", "iss", "to", "exp")
            )
            if held is None or not same or held[1].get("iss") != issuer:
                return False
            self.issued.pop(nonce)
        if not self.room(self.used) or nonce in self.used:
            return False
        self.used[nonce] = float(valid["exp"])
        return True

    def forward_ticket(self, config: Config, node_id: str, user: str) -> tuple[Target, str] | None:
        """A fresh ticket for a node the primary hands an attach on to; None for an unknown node."""
        peer = config.peers.get(node_id)
        if peer is None:
            return None
        return peer.target, self.issue(peer.key, {"aud": node_id, "sub": user})

    # -- the node calls --------------------------------------------------------------------

    async def call(
        self,
        target: Target,
        method: str,
        path: str,
        body: bytes,
        signer: tuple[bytes, str],
        bearer: str | None,
    ) -> tuple[int, Any]:
        """One HTTPS call to a node under its pinned CA; raises OSError when it is unreachable.

        Args:
            target: The node.
            method: The method.
            path: The path.
            body: The body (a JSON text or empty).
            signer: The pair's key and this node's id.
            bearer: A user's bearer to forward, or None.

        Returns:
            tuple[int, Any]: The status and the JSON body (None when it is not JSON).
        """
        key, caller = signer
        lines = [f"{method} {path} HTTP/1.1", f"Host: {target.server_name}"]
        lines += [
            f"{n}: {v}" for n, v in NodeCall.headers(key, caller, method, path, body, self.clock())
        ]
        if bearer:
            lines.append(f"Authorization: Bearer {bearer}")
        lines += [f"Content-Length: {len(body)}", "Connection: close"]
        request = ("\r\n".join(lines) + "\r\n\r\n").encode("latin-1") + body

        connect = self.open_connection(
            target.host, target.port, ssl=target.context(), server_hostname=target.server_name
        )
        try:
            reader, writer = await asyncio.wait_for(connect, CONNECT_BACKSTOP_S)
        except TimeoutError as error:
            raise NodeUnavailableError("node connection timed out") from error
        try:
            async with asyncio.timeout(CALL_TIMEOUT_S):
                writer.write(request)
                await writer.drain()
                raw = await self.read_all(reader)
        finally:
            writer.close()
        return self.parse_answer(raw)

    @classmethod
    def parse_answer(cls, raw: bytes) -> tuple[int, Any]:
        """Checks the whole HTTP response before accepting the primary's decision."""
        head, separator, answer = raw.partition(b"\r\n\r\n")
        lines = head.split(b"\r\n")
        match = re.fullmatch(rb"HTTP/1\.[01] ([1-5][0-9]{2})(?: [^\r\n]*)?", lines[0])
        if not separator or match is None:
            raise OSError("invalid node status")
        lengths = []
        for line in lines[1:]:
            name, colon, value = line.partition(b":")
            if not colon or not name or name.lower() == CHUNKED_HEADER:
                raise OSError("invalid node response framing")
            if name.lower() == LENGTH_HEADER:
                lengths.append(value.strip())
        if lengths and lengths != [str(len(answer)).encode()]:
            raise OSError("invalid node response length")
        try:
            return int(match[1]), json.loads(answer)
        except (ValueError, RecursionError):
            return int(match[1]), None

    @classmethod
    async def read_all(cls, reader: asyncio.StreamReader) -> bytes:
        """The answer up to its end (the call says `Connection: close`), at most `ANSWER_LIMIT`."""
        return await gate_io.read_response(reader, ANSWER_LIMIT)

    def verify_call(
        self, config: Config, request: tuple[str, str, bytes], values: dict[bytes, bytes]
    ) -> str | None:
        """The calling node's id when its signature holds; None refuses the call.

        The primary looks the caller up among its peers; a secondary accepts only its primary.
        """
        try:
            caller = values[NODE_HEADER].decode("ascii")
        except (KeyError, UnicodeError):
            return None
        if config.role == PRIMARY:
            peer = config.peers.get(caller)
            key = peer.key if peer is not None else None
        else:
            primary = config.primary
            key = config.key if primary is not None and caller == primary.node_id else None
        if key is None or not NodeCall.verify(key, request, values, self.clock()):
            return None
        return caller

    def status_document(self, config: Config) -> dict[str, Any]:
        """What a node tells the primary: its sessions, its capacity and its models."""
        document: dict[str, Any] = {"sessions": self.sessions, "capacity": config.capacity}
        if config.models is not None:
            document["models"] = config.models
        return document

    @classmethod
    def refusal(cls, status: int, message: str, code: str) -> Decision:
        """A refused attach."""
        return Decision(REFUSE, status=status, message=message, code=code)

    async def ask_primary(
        self, config: Config, bearer: str, hint: dict[str, Any]
    ) -> Decision | None:
        """A secondary asks the primary where an attach goes.

        Returns:
            Decision | None: The decision; None only when the primary cannot be reached at all (the
            attach is then served here). A certificate that does not verify, and any answer that
            is not a clear place, is a refusal.
        """
        primary = config.primary
        if primary is None:
            return self.refusal(HTTP_BAD_GATEWAY, "Placement is not set up.", "no_placement")
        body = json.dumps({"hint": hint}).encode()
        try:
            status, document = await self.call(
                primary, "POST", PLACE_PATH, body, (config.key, config.node_id), bearer
            )
        except ssl.SSLCertVerificationError:
            return self.refusal(
                HTTP_BAD_GATEWAY, "The primary's certificate is not trusted.", "placement_refused"
            )
        except NodeUnavailableError:
            return None
        except (OSError, ValueError):
            return self.refusal(
                HTTP_BAD_GATEWAY, "The primary's answer was not usable.", "placement_refused"
            )
        return self.interpret(config, status, document)

    def interpret(self, config: Config, status: int, document: Any) -> Decision:  # noqa: ANN401
        """The primary's answer to a place call: where the attach goes, or a refusal."""
        primary = config.primary
        if status == HTTP_UNAUTHORIZED:
            return self.refusal(HTTP_UNAUTHORIZED, "Incorrect API key provided.", "invalid_api_key")
        node = document.get("node") if isinstance(document, dict) and status == HTTP_OK else None
        ticket = document.get("ticket") if isinstance(document, dict) else None
        if node == config.node_id and isinstance(document.get("receipt"), str):
            return Decision(LOCAL, receipt=document["receipt"])
        if isinstance(node, str) and isinstance(ticket, str) and ticket:
            return Decision(FORWARD, primary, ticket)
        refused = status == HTTP_UNAVAILABLE
        return self.refusal(
            HTTP_UNAVAILABLE if refused else HTTP_BAD_GATEWAY,
            "The primary refused the session."
            if refused
            else "The primary's answer was not usable.",
            "placement_refused",
        )
