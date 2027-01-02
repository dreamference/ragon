"""Placement and secondaries for remote sessions (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.2).

Executed inside the gate's container beside `model_gate_service.py`, so it uses the standard
library only. Without `placement.json` in the gate's state folder none of it applies: every attach
is served on the node itself, exactly as before.

The primary runs every session itself: a node only computes the model, so none is placed there
(specs/DREAMFERENCE_FRONTDOOR.md R48). A secondary that gets an attach asks the primary through
`POST /ragon/v1/sessions/place`, with the user's own bearer (the primary checks it itself) and a
node signature; the primary answers with itself and a short ticket. The secondary opens a TLS
connection to the primary under its pinned CA and hands the upgrade on with the ticket in place of
the bearer. The primary still hands a client on to a node that holds an older thread of the user.

The ticket and the node calls are keyed MACs, one key per primary-secondary pair (a secondary holds
only its own key, so it can mint a ticket for itself and for nobody else). A ticket names the
account, the node that verifies it, a 30 s lifetime and a nonce that works once. Every failure
refuses; the one fallback is to serve on this node when the primary cannot be reached at all.

A node's status (`GET /ragon/v1/sessions/status`) says its sessions and capacity, its free memory
and whether it admits sessions now. The primary reads it to know whether a node still answers.

`placement.json`::

    {"node_id": "...", "role": "primary" | "secondary", "capacity": 12, "models": ["m"],
     "key": "<hex>",                                                  # secondary: its own key
     "primary": {"node_id", "host", "port", "ca_file", "server_name"}, # secondary
     "peers": [{"node_id", "host", "port", "ca_file", "server_name", "key", "models"}],  # primary
     "router": false}                       # primary only; on by default with peers, false turns it off
"""

import asyncio
import base64
import contextlib
import errno
import hashlib
import hmac
import ipaddress
import json
import os
import re
import secrets
import socket
import ssl
import stat
import tempfile
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, ClassVar, Final

PLACEMENT_FILE: Final[str] = "placement.json"
MAINTENANCE_FILE: Final[str] = "maintenance.json"
# What Admin saves about nodes and users (FrontDoor, spec §2.6 and R55), written by
# `dreamference.vllm_server.model_gate_settings`:
# {"version": 1, "user_cap": 4, "nodes": {"<id>": {"drain": true, "cap": 8, "accepts": false,
#  "reservedUser": null, "reservedGroup": null}}}
SETTINGS_FILE: Final[str] = "node-settings.json"
SETTINGS_VERSION: Final[int] = 1
RULE_KEYS: Final[tuple[str, ...]] = ("accepts", "reservedUser", "reservedGroup")
LAST_FILE: Final[str] = "placement-last.json"
RUNTIME_DIR: Final[str] = "runtime"
PLACE_PATH: Final[str] = "/ragon/v1/sessions/place"
STATUS_PATH: Final[str] = "/ragon/v1/sessions/status"
# The user's own view of where its sessions run (account bearer, primary only). A client of 0.9.11
# or older also asks for a node here; any but the primary is refused.
CHOICE_PATH: Final[str] = "/ragon/v1/sessions/placement"
AUTO: Final[str] = "auto"
CHOICE_KEY: Final[str] = "node"
TICKET_HEADER: Final[bytes] = b"ragon-node-ticket"
NODE_HEADER: Final[bytes] = b"ragon-node"
TIME_HEADER: Final[bytes] = b"ragon-node-time"
MAC_HEADER: Final[bytes] = b"ragon-node-mac"
# The body's SHA-256, which the MAC already covers: with it the MAC can be checked before the body.
DIGEST_HEADER: Final[bytes] = b"ragon-node-digest"
DIGEST_RE: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{64}")
ATTACHED: Final[str] = "attached"
LENGTH_HEADER: Final[bytes] = b"content-length"
PEER_LIMIT: Final[int] = 128
STATE_LIMIT: Final[int] = 2 * 1024 * 1024
CHUNKED_HEADER: Final[bytes] = b"transfer-encoding"
TICKET_TTL_S: Final[float] = 30.0
CALL_SKEW_S: Final[float] = 30.0
CALL_TIMEOUT_S: Final[float] = 3.0
# A node's next address is dialled when the one before has not answered for this long, so a silent
# address does not use up the caller's limit (RFC 8305 recommends 250 ms).
NEXT_ADDRESS_S: Final[float] = 0.25
STATUS_TTL_S: Final[float] = 5.0
BODY_LIMIT: Final[int] = 4096
ANSWER_LIMIT: Final[int] = 64 * 1024
TABLE_LIMIT: Final[int] = 4096
DEFAULT_CAPACITY: Final[int] = 12
# Above any real session count, and small enough that a load is always a finite float.
MAX_COUNT: Final[int] = (1 << 31) - 1
# The `placement.json` Admin writes to make a rule apply on a box that had none: it names no
# capacity and, while it has no peers, sets no session limit.
GENERATED_KEY: Final[str] = "generated_by"
GENERATED_BY: Final[str] = "admin-rules"
UNCAPPED: Final[int] = MAX_COUNT
TICKET_KEY_LABEL: Final[bytes] = b"ragon-session-ticket"
CALL_KEY_LABEL: Final[bytes] = b"ragon-node-call"
PRIMARY: Final[str] = "primary"
SECONDARY: Final[str] = "secondary"
LOCAL: Final[str] = "local"
FORWARD: Final[str] = "forward"
RELAY_TARGET: Final[str] = "relay:"
REFUSE: Final[str] = "refuse"
HTTP_OK: Final[int] = 200
HTTP_UNAUTHORIZED: Final[int] = 401
HTTP_CONFLICT: Final[int] = 409
HTTP_BAD_GATEWAY: Final[int] = 502
HTTP_UNAVAILABLE: Final[int] = 503
MIN_KEY_BYTES: Final[int] = 16
MEMINFO: Final[str] = "/proc/meminfo"
# How long the gate waits for its engine's model list before it counts the model as down: an
# engine that cannot list its models in this time cannot serve a session either.
MODEL_PROBE_TIMEOUT_S: Final[float] = 2.0
# Why a session is where it is: agent work runs on the primary and nowhere else.
ON_PRIMARY: Final[str] = "primary"
NODE_REFUSED: Final[str] = (
    "A session cannot run on another node: nodes only compute the model, and every session runs on "
    "the primary, {primary}. Start it without naming a node."
)
PRIMARY_AWAY: Final[str] = (
    "A new session cannot start now: nodes only compute the model, every session runs on the primary, "
    "and the primary, {primary}, cannot be reached. Start it when the primary is back. A session this "
    "node already holds can still be opened."
)
ACCOUNT_TICKET_LIMIT: Final[int] = 16
STAMP_DIGITS: Final[int] = 14
# A receiver reads a stamp in milliseconds or in seconds; a sender still stamps in seconds, the
# only form a node of 0.9.10 or older accepts (its check is `abs(now - int(stamp)) <= skew`).
STAMP_PER_S: Final[int] = 1000
SEEN_PER_CALLER: Final[int] = 1024
NODE_NAME: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9][A-Za-z0-9-]{0,63}")
IPV6_SOCKADDR_LEN: Final[int] = 4
ZONE_MARK: Final[str] = "%"
OVERLAY_RANGE: Final[ipaddress.IPv4Network] = ipaddress.IPv4Network("100.64.0.0/10")
Dial = asyncio.Task[tuple[asyncio.StreamReader, asyncio.StreamWriter]]


def is_local_address(text: str) -> bool:
    """True for a loopback, private, link-local or overlay address (an IPv6 zone is ignored)."""
    try:
        ip = ipaddress.ip_address(text.split(ZONE_MARK, 1)[0])
    except ValueError:
        return False
    if isinstance(ip, ipaddress.IPv6Address) and ip.ipv4_mapped:
        ip = ip.ipv4_mapped
    if isinstance(ip, ipaddress.IPv4Address) and ip in OVERLAY_RANGE:
        return True
    return ip.is_loopback or ip.is_private or ip.is_link_local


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

    def context(self) -> ssl.SSLContext:
        """The client context: this node's CA only, the certificate and its name verified."""
        context = ssl.create_default_context(cafile=self.ca_file)
        context.check_hostname = True
        context.verify_mode = ssl.CERT_REQUIRED
        return context

    async def addresses(self) -> list[str]:
        """The node's addresses as its host resolves now; OSError when any is not local.

        Nodes are dialled on the local network or the overlay only. The check is on the resolved
        address and the caller dials that address, so a second lookup cannot change the answer.
        """
        found = await asyncio.get_running_loop().getaddrinfo(
            self.host, self.port, type=socket.SOCK_STREAM
        )
        addresses: list[str] = []
        for entry in found:
            sockaddr: tuple[Any, ...] = entry[4]
            address = str(sockaddr[0])
            if not is_local_address(address):
                raise OSError(f"node {self.node_id} is not on the local network or the overlay")
            scope = sockaddr[3] if len(sockaddr) == IPV6_SOCKADDR_LEN else 0
            if scope and ZONE_MARK not in address:
                address = f"{address}{ZONE_MARK}{scope}"
            if address not in addresses:
                addresses.append(address)
        return addresses

    async def connect(self, **options: Any) -> tuple[asyncio.StreamReader, asyncio.StreamWriter]:  # noqa: ANN401
        """The first of the node's local addresses that accepts (`asyncio.open_connection` options).

        An address that fails or stays silent for `NEXT_ADDRESS_S` starts the dial of the next one;
        the silent one may still answer. A TLS failure ends the dial: the node was reached and is
        not the one trusted here.
        """
        waiting = await self.addresses()
        dials: list[Dial] = []
        try:
            return await self.first_answer(waiting, dials, options)
        finally:
            await self.end(dials)

    async def first_answer(
        self, waiting: list[str], dials: list[Dial], options: dict[str, Any]
    ) -> tuple[asyncio.StreamReader, asyncio.StreamWriter]:
        """The first dial that gets through; `dials` keeps those that are still under way."""
        failure = OSError(f"node {self.node_id} has no address")
        while waiting or dials:
            if waiting:
                dial = asyncio.open_connection(waiting.pop(0), self.port, **options)
                dials.append(asyncio.create_task(dial))
            done, _ = await asyncio.wait(
                dials,
                timeout=NEXT_ADDRESS_S if waiting else None,
                return_when=asyncio.FIRST_COMPLETED,
            )
            for ended in [task for task in dials if task in done]:
                dials.remove(ended)
                error = ended.exception()
                if not isinstance(error, OSError) or isinstance(error, ssl.SSLError):
                    return ended.result()  # raises what ends the dial
                failure = error
        raise failure

    @staticmethod
    async def end(dials: list[Dial]) -> None:
        """Stops the dials nobody waits for; one that got through all the same is closed."""
        for dial in dials:
            dial.cancel()
        for late in await asyncio.gather(*dials, return_exceptions=True):
            if isinstance(late, tuple):
                late[1].close()

    async def open(self, limit: int) -> tuple[asyncio.StreamReader, asyncio.StreamWriter]:
        """A TLS stream to the node, its certificate and name verified under its pinned CA."""
        return await self.connect(ssl=self.context(), server_hostname=self.server_name, limit=limit)


@dataclass
class Peer:
    """A secondary as the primary knows it."""

    target: Target
    key: bytes
    models: list[str] | None = None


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
    rules: dict[str, dict[str, Any]] = field(default_factory=dict)
    router: bool = False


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
    node: str = ""
    reason: str = ""
    # Why the client may start no session on this attach; empty when it may.
    held_only: str = ""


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
        except (ValueError, UnicodeError, RecursionError):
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
    """The signature on a call between two nodes (`ragon-node`, `-time`, `-mac`, `-digest`)."""

    lock = threading.Lock()
    stamped: ClassVar[set[tuple[str, int]]] = set()

    @classmethod
    def mac(cls, key: bytes, parts: tuple[str, str, str, str], body: bytes) -> str:
        """The MAC over method, path, time, caller and the body's digest."""
        return cls.mac_of_digest(key, parts, hashlib.sha256(body).hexdigest())

    @classmethod
    def mac_of_digest(cls, key: bytes, parts: tuple[str, str, str, str], digest: str) -> str:
        """`mac` for a body known only by its SHA-256."""
        text = "\n".join(parts) + "\n" + digest
        return hmac.new(derive(key, CALL_KEY_LABEL), text.encode(), hashlib.sha256).hexdigest()

    @classmethod
    def headers(
        cls, key: bytes, caller: str, method: str, path: str, body: bytes, now: float
    ) -> list[tuple[str, str]]:
        """The four headers a node adds to a call it makes."""
        # The stamp is in seconds, which every node accepts (a node of 0.9.10 or older refuses a
        # stamp in milliseconds; a rolling upgrade has both). Two identical calls (same receiver,
        # method, path, caller and body) must still not share a MAC, because the receiver refuses
        # a MAC it has seen (replay): a repeat within one second takes the next free second. A
        # place call carries its own nonce in the body (`place_body`), so only status reads
        # repeat, and those are kept 5 s per peer: the shift stays far inside the skew.
        parts = "\n".join((method, path, caller)).encode()
        same = hashlib.sha256(hashlib.sha256(key).digest() + parts + b"\n" + body).hexdigest()
        with cls.lock:
            moment = int(now)
            cls.stamped = {(k, m) for k, m in cls.stamped if abs(m - moment) <= CALL_SKEW_S}
            while (same, moment) in cls.stamped:
                moment += 1
            cls.stamped.add((same, moment))
            stamp = str(moment)
        mac = cls.mac(key, (method, path, stamp, caller), body)
        return [
            (NODE_HEADER.decode(), caller),
            (TIME_HEADER.decode(), stamp),
            (MAC_HEADER.decode(), mac),
            (DIGEST_HEADER.decode(), hashlib.sha256(body).hexdigest()),
        ]

    @classmethod
    def in_skew(cls, moment: int, now: float) -> bool:
        """True when the stamp is within the skew of now.

        A stamp is in seconds, as every node sends it in 0.9.11, or in milliseconds, a form a
        later version may send once no node of 0.9.10 is left; the MAC covers the stamp as sent,
        so either reading is safe.
        """
        window, here = CALL_SKEW_S * STAMP_PER_S, now * STAMP_PER_S
        return abs(here - moment) <= window or abs(here - moment * STAMP_PER_S) <= window

    @classmethod
    def verify(
        cls, key: bytes, request: tuple[str, str, bytes], values: dict[bytes, bytes], now: float
    ) -> bool:
        """True when the call's MAC holds for this key and its time is within the skew."""
        method, path, body = request
        digest = hashlib.sha256(body).hexdigest()
        return cls.verify_digest(key, (method, path, digest), values, now)

    @classmethod
    def verify_digest(
        cls, key: bytes, request: tuple[str, str, str], values: dict[bytes, bytes], now: float
    ) -> bool:
        """`verify` for a body known only by its SHA-256."""
        method, path, digest = request
        try:
            caller = values[NODE_HEADER].decode("ascii")
            stamp = values[TIME_HEADER].decode("ascii")
            mac = values[MAC_HEADER].decode("ascii")
        except (KeyError, UnicodeError):
            return False
        # Digits only and short: a few hundred digits would overflow the float arithmetic below.
        fresh = stamp.isascii() and stamp.isdigit() and len(stamp) <= STAMP_DIGITS
        if not fresh or not cls.in_skew(int(stamp), now):
            return False
        want = cls.mac_of_digest(key, (method, path, stamp, caller), digest)
        return hmac.compare_digest(want.encode(), mac.encode("ascii", "replace"))


class GatePlacement:
    """One gate's placement: its config, the primary's rule, tickets, and the node calls."""

    def __init__(
        self,
        state_dir: str,
        clock: Any = time.time,  # noqa: ANN401
        admitting: Any = None,  # noqa: ANN401
        model_up: Any = None,  # noqa: ANN401
    ) -> None:
        """Set up.

        Args:
            state_dir: The gate's state folder (`placement.json`, `placement-last.json`).
            clock: Wall-clock seconds.
            admitting: Whether this node admits sessions now (the gate sets it from its own
                state); None means always, as without a gate.
            model_up: An async callable: whether this node's engine serves its model now (the
                gate asks its engine's model list); None means always, as without a gate.
        """
        self.state_dir = Path(state_dir)
        self.clock = clock
        self.admitting = admitting if admitting is not None else (lambda: True)
        self.model_up = model_up
        self.sessions = 0
        self.forwarded: dict[str, int] = {}
        self.issued: dict[str, tuple[float, dict[str, Any]]] = {}
        self.seen: dict[str, tuple[float, str]] = {}
        self.unusable = False
        self.used: dict[str, float] = {}
        self.last: dict[str, str] | None = None
        # Account ID -> placement group, from the credential check of its last request.
        self.groups: dict[str, str] = {}
        self.reports: dict[str, tuple[float, dict[str, Any] | None]] = {}

    # -- the file --------------------------------------------------------------------------

    @classmethod
    def target_of(cls, record: Any) -> Target | None:  # noqa: ANN401
        """A node's address from the file; None when anything is missing or of the wrong kind."""
        if not isinstance(record, dict):
            return None
        node_id, host, port = record.get("node_id"), record.get("host"), record.get("port")
        ca_file = record.get("ca_file")
        if not (
            isinstance(node_id, str) and NODE_NAME.fullmatch(node_id) and isinstance(host, str)
        ):
            return None
        if not host:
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
    def key_of(cls, text: Any) -> bytes | None:  # noqa: ANN401
        """A node key from its hex text; None when it is not at least 16 bytes of hex."""
        try:
            key = bytes.fromhex(text) if isinstance(text, str) else b""
        except ValueError:
            return None
        return key if len(key) >= MIN_KEY_BYTES else None

    @classmethod
    def models_of(cls, value: Any) -> list[str] | None:  # noqa: ANN401
        """A model list: None (all) when absent, empty (none) when it is not a list of text."""
        if value is None:
            return None
        if isinstance(value, list) and all(isinstance(item, str) for item in value):
            return list(value)
        return []

    def config(self) -> Config | None:
        """The parsed file, re-read when it changes; None when there is none or it is unusable.

        `unusable` says which: True when the file is there but cannot be read or parsed. The
        front door refuses attaches then (fail closed); an absent file means no placement.
        """
        path = self.state_dir / PLACEMENT_FILE
        self.unusable = False
        try:
            data = self.read_state(path)
        except FileNotFoundError:
            return None
        except (OSError, ValueError, RecursionError):
            self.unusable = True
            return None
        config = self.parse(data) if isinstance(data, dict) else None
        settings = self.node_settings()
        if config is None or settings is None:
            self.unusable = True
            return None
        # Admin's rule for a node replaces the one in `placement.json`.
        ruled = {
            nid: entry
            for nid, entry in settings["nodes"].items()
            if any(key in entry for key in RULE_KEYS)
        }
        config.rules.update(self.rules_of(ruled))
        return config

    def node_settings(self) -> dict[str, Any] | None:
        """Admin's node and user settings, read on every call so a change needs no restart.

        Returns:
            `{"version", "user_cap", "nodes"}`; empty values when there is no file; None when
            the file is there but cannot be used (the caller then refuses, as for maintenance).
        """
        try:
            data = self.read_state(self.state_dir / SETTINGS_FILE)
        except FileNotFoundError:
            return {"version": SETTINGS_VERSION, "user_cap": None, "nodes": {}}
        except (OSError, ValueError, RecursionError):
            return None
        return self.settings_of(data)

    @staticmethod
    def settings_of(data: object) -> dict[str, Any] | None:
        """The settings file's object, checked; None when any part of it is not what it says."""

        def whole(value: object) -> bool:
            return value is None or (
                isinstance(value, int) and not isinstance(value, bool) and value >= 1
            )

        if not isinstance(data, dict) or data.get("version") != SETTINGS_VERSION:
            return None
        user_cap, nodes = data.get("user_cap"), data.get("nodes", {})
        if not whole(user_cap) or not isinstance(nodes, dict):
            return None
        for entry in nodes.values():
            if not isinstance(entry, dict) or not whole(entry.get("cap")):
                return None
            if not isinstance(entry.get("drain", False), bool):
                return None
        return {"version": SETTINGS_VERSION, "user_cap": user_cap, "nodes": nodes}

    @classmethod
    def read_state(cls, path: Path) -> object:
        """Reads one bounded regular state file through the descriptor opened without following links.

        Only the opened file is checked: a save that replaces it meanwhile is not a fault.
        """
        flags = os.O_RDONLY | getattr(os, "O_NONBLOCK", 0) | getattr(os, "O_NOFOLLOW", 0)
        with os.fdopen(os.open(path, flags), "rb") as stream:
            found = os.fstat(stream.fileno())
            if not stat.S_ISREG(found.st_mode) or found.st_size > STATE_LIMIT:
                raise ValueError("invalid placement file")
            raw = stream.read(STATE_LIMIT + 1)
        if len(raw) > STATE_LIMIT:
            raise ValueError("placement file too large")
        return json.loads(raw)

    @classmethod
    def rules_of(cls, value: Any) -> dict[str, dict[str, Any]]:  # noqa: ANN401
        """Optional per-node placement rules (`accepts`, `reservedUser`, `reservedGroup`)."""
        if not isinstance(value, dict):
            return {}
        parsed: dict[str, dict[str, Any]] = {}
        for nid, raw in value.items():
            if not isinstance(nid, str) or not nid or not isinstance(raw, dict):
                continue
            accepts = raw.get("accepts", True)
            res_user = raw.get("reservedUser")
            res_group = raw.get("reservedGroup")
            parsed[nid] = {
                "accepts": accepts is not False,
                "reservedUser": res_user if isinstance(res_user, str) and res_user else None,
                "reservedGroup": res_group if isinstance(res_group, str) and res_group else None,
            }
        return parsed

    def note_group(self, subject: str | None, group: object) -> None:
        """Records the group the accounts service named for an account ID (None: in no group)."""
        if not subject:
            return
        self.groups.pop(subject, None)
        if isinstance(group, str) and group:
            while len(self.groups) >= TABLE_LIMIT:
                self.groups.pop(next(iter(self.groups)))
            self.groups[subject] = group

    def groups_of(self, subject: str | None) -> list[str]:
        """The noted placement group of an account ID, as `node_allows_user` takes it.

        Never by username: another person can have the name since the group was noted.
        """
        group = self.groups.get(subject or "")
        return [group] if group else []

    def barred(self, config: Config, user: str, subject: str | None) -> Decision | None:
        """The refusal of an account that the owner's rules keep from every node; None otherwise.

        A rule on one of several nodes only says who may use that node's model. An account that no
        node takes, such as any other account on a single box reserved for one, stays refused.
        """
        groups = self.groups_of(subject)
        if any(
            self.node_allows_user(config, node, user, groups)
            for node in (config.node_id, *config.peers)
        ):
            return None
        return self.refusal(HTTP_UNAVAILABLE, "No node can take the session now.", "no_node")

    def check_maintenance(self) -> Decision | None:
        """Returns a 503 `maintenance` refusal when an unexpired `maintenance.json` is active."""
        path = self.state_dir / MAINTENANCE_FILE
        try:
            data = self.read_state(path)
        except FileNotFoundError:
            return None
        except (OSError, ValueError, RecursionError):
            return Decision(
                REFUSE,
                status=HTTP_UNAVAILABLE,
                message="Node is under maintenance.",
                code="maintenance",
            )
        if not isinstance(data, dict) or data.get("active") is not True:
            return None
        expires = data.get("expiresAt")
        if (
            isinstance(expires, int | float)
            and not isinstance(expires, bool)
            and self.clock() >= float(expires)
        ):
            return None
        msg = data.get("message")
        text = msg.strip() if isinstance(msg, str) and msg.strip() else "Node is under maintenance."
        return Decision(REFUSE, status=HTTP_UNAVAILABLE, message=text, code="maintenance")

    @staticmethod
    def node_allows_user(config: Config, node_id: str, user: str, groups: list[str]) -> bool:
        """Whether `config.rules` permits `user` (with `groups`) to attach to `node_id`."""
        rule = config.rules.get(node_id)
        if rule is None:
            return True
        if rule.get("accepts") is False:
            return False
        res_user = rule.get("reservedUser")
        if isinstance(res_user, str) and res_user and user != res_user:
            return False
        res_group = rule.get("reservedGroup")
        return not (isinstance(res_group, str) and res_group and res_group not in groups)

    @classmethod
    def parse(cls, data: dict[str, Any]) -> Config | None:
        """A `Config` from the file's object; None when it is unusable (then nothing is placed)."""
        node_id, role = data.get("node_id"), data.get("role")
        alone = data.get(GENERATED_KEY) == GENERATED_BY and not data.get("peers")
        capacity = data.get("capacity", UNCAPPED if alone else DEFAULT_CAPACITY)
        if not isinstance(node_id, str) or not NODE_NAME.fullmatch(node_id):
            return None
        if role not in (PRIMARY, SECONDARY):
            return None
        router = cls.router_of(data, role)
        if (
            router is None
            or not isinstance(capacity, int)
            or isinstance(capacity, bool)
            or not 1 <= capacity <= MAX_COUNT
        ):
            return None
        config = Config(
            node_id,
            role,
            capacity,
            cls.models_of(data.get("models")),
            rules=cls.rules_of(data.get("rules")),
            router=router,
        )
        if role == SECONDARY:
            key = cls.key_of(data.get("key"))
            primary = cls.target_of(data.get("primary"))
            if key is None or primary is None or primary.node_id == node_id:
                return None
            config.key, config.primary = key, primary
            return config
        return cls.primary_config(config, data)

    @classmethod
    def primary_config(cls, config: Config, data: dict[str, Any]) -> Config | None:
        """Validates the peers provided by the primary."""
        peers = data.get("peers", [])
        if not isinstance(peers, list) or len(peers) > PEER_LIMIT:
            return None
        for record in peers:
            target = cls.target_of(record)
            key = cls.key_of(record.get("key") if isinstance(record, dict) else None)
            if target is None or key is None or target.node_id == config.node_id:
                return None
            # A peer id or a pair key named twice: which one is meant cannot be told.
            if target.node_id in config.peers or any(p.key == key for p in config.peers.values()):
                return None
            config.peers[target.node_id] = Peer(target, key, cls.models_of(record.get("models")))
        return config

    @classmethod
    def router_of(cls, data: dict[str, Any], role: str) -> bool | None:
        """The `router` switch (§7.3); None leaves the file unusable (the front door then refuses).

        It runs at the primary only. A primary with peers routes unless the file says
        `"router": false` (the off-switch); one without peers has nothing to route to, so it stays
        off unless the file asks. A value that is not a real boolean leaves the file unusable.
        """
        router = data.get("router", role == PRIMARY and bool(data.get("peers")))
        if not isinstance(router, bool) or (router and role != PRIMARY):
            return None
        return router

    # -- the primary's rule ----------------------------------------------------------------

    def last_path(self) -> Path:
        """The last-node file, in the writable `runtime` folder when there is one (root is `:ro`)."""
        sub = self.state_dir / RUNTIME_DIR
        return (sub if sub.is_dir() and not sub.is_symlink() else self.state_dir) / LAST_FILE

    def last_table(self) -> dict[str, str]:
        """Where each account last attached (kept in a file, so a restart keeps it)."""
        if self.last is None:
            try:
                data = self.read_state(self.last_path())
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
        target = self.last_path()
        with (
            contextlib.suppress(OSError),
            tempfile.NamedTemporaryFile(mode="w", dir=target.parent, delete=False) as staging,
        ):
            try:
                json.dump(table, staging)
                staging.close()
                Path(staging.name).replace(target)
            finally:
                Path(staging.name).unlink(missing_ok=True)

    async def report(self, config: Config, peer: Peer) -> dict[str, Any] | None:
        """A secondary's status (`sessions`, `capacity`, `models`), kept 5 s; None when down."""
        node_id = peer.target.node_id
        now = self.clock()
        held = self.reports.get(node_id)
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
        self.reports[node_id] = (now, report)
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
        # An older node sends none of these fields: it admits, with its memory unknown and its
        # model counted as up (its own `admitting` already covers a model that is down).
        admitting = document.get("admitting", True)
        memory = document.get("memory_available_mb")
        if not isinstance(memory, int) or isinstance(memory, bool) or memory < 0:
            memory = None
        return {
            "sessions": sessions,
            "capacity": capacity,
            "models": cls.models_of(document.get("models")),
            "admitting": admitting is not False,
            "memory_available_mb": memory,
            "model_up": document.get("model_up", True) is not False,
        }

    @classmethod
    def memory_available_mb(cls, path: str | None = None) -> int | None:
        """This machine's MemAvailable in MiB; None where it cannot be read (macOS, Windows)."""
        try:
            lines = Path(path or MEMINFO).read_text(encoding="ascii").splitlines()
            found = [line.split() for line in lines if line.startswith("MemAvailable:")]
            return int(found[0][1]) // 1024 if found else None
        except (OSError, ValueError, IndexError, UnicodeDecodeError):
            return None

    def admits_now(self, model_up: bool = True) -> bool:
        """Whether this node admits sessions now: its gate open, its model up, no maintenance."""
        try:
            open_now = bool(self.admitting())
        except Exception:  # noqa: BLE001 - a broken probe must not stop placement
            open_now = True
        return open_now and model_up and self.check_maintenance() is None

    async def model_is_up(self) -> bool:
        """Whether this node's engine serves its model now.

        No probe (no gate) is up. An engine that does not answer within
        `MODEL_PROBE_TIMEOUT_S` is down; a probe that fails in the gate's own code is up, as a
        broken admitting probe is, so a fault here never takes a node out of placement.
        """
        if self.model_up is None:
            return True
        try:
            return bool(await asyncio.wait_for(self.model_up(), MODEL_PROBE_TIMEOUT_S))
        except TimeoutError:
            return False
        except Exception:  # noqa: BLE001 - a broken probe must not stop placement
            return True

    def issue(self, key: bytes, claims: dict[str, str | None]) -> str:
        """A ticket, remembered when the primary will itself be asked to verify it."""
        now = self.clock()
        ticket, nonce = Ticket.mint(key, claims, now)
        if claims.get("iss"):
            self.sweep(self.issued, now)
            self.cap_account(str(claims.get("sub")))
            self.issued[nonce] = (now + TICKET_TTL_S, {**claims, "exp": int(now + TICKET_TTL_S)})
        return ticket

    def cap_account(self, user: str) -> None:
        """Keeps one account below its share of the nonce table: its oldest ticket makes way."""
        mine = [n for n, (_, c) in self.issued.items() if c.get("sub") == user]
        for nonce in mine[: max(0, len(mine) - ACCOUNT_TICKET_LIMIT + 1)]:
            self.issued.pop(nonce)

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

    def refused(self, config: Config, user: str, subject: str | None) -> Decision | None:
        """Why the account's next session cannot start now; None when it can."""
        return (
            self.check_maintenance()
            or self.barred(config, user, subject)
            or self.full(config, user)
        )

    def full(self, config: Config, user: str) -> Decision | None:
        """The refusal of a primary that holds as many sessions as its `capacity`; None otherwise.

        An account that was last on the primary is still taken: its threads are there, and its
        app-server answers an overload itself.
        """
        if self.sessions < config.capacity or self.last_table().get(user) == config.node_id:
            return None
        return self.refusal(HTTP_UNAVAILABLE, "No node can take the session now.", "no_node")

    def place(
        self, config: Config, user: str, via: str | None, subject: str | None = None
    ) -> Decision:
        """Where an account's session runs: on the primary, always (FrontDoor R48).

        Refused in maintenance, when the node rules keep the account from every node (`barred`) and
        when the primary is full (`full`).

        Args:
            config: The primary's config.
            user: The account, taken from a bearer the primary verified.
            via: The secondary that asked, or None for an attach at the primary.
            subject: The account's ID, for the rules about its group; without it, in no group.
        """
        refused = self.refused(config, user, subject)
        if refused is not None:
            return refused
        decision = Decision(LOCAL)
        if via is not None:
            if not self.room(self.issued):
                return self.refusal(HTTP_UNAVAILABLE, "Too many pending attaches.", "no_node")
            own = config.node_id
            claims: dict[str, str | None] = {"aud": own, "sub": user, "iss": via, "to": own}
            decision = Decision(FORWARD, None, self.issue(config.peers[via].key, claims))
        decision.node, decision.reason = config.node_id, ON_PRIMARY
        return decision

    def answer_choice(self, config: Config, node: object) -> tuple[int, dict[str, Any]]:
        """The answer to a client that asks for a node: only the primary can be asked for.

        `AUTO` and None ask for nothing. Every other name gets the same refusal, so it does not
        tell whether such a node exists.

        Returns:
            tuple[int, dict[str, Any]]: The status and the answer's document.
        """
        if node in (None, AUTO, config.node_id):
            return HTTP_OK, {"choice": None}
        return HTTP_CONFLICT, {
            "error": {
                "message": NODE_REFUSED.format(primary=config.node_id),
                "code": "sessions_on_primary_only",
            }
        }

    async def view_document(
        self, config: Config, user: str, subject: str | None = None
    ) -> dict[str, Any]:
        """The account's view: its next session runs on the primary, and the primary's load."""
        refused = self.refused(config, user, subject)
        following = (
            {"node": config.node_id, "reason": ON_PRIMARY}
            if refused is None
            else {"refused": refused.code, "message": refused.message}
        )
        model_up = await self.model_is_up()
        return {
            "primary": config.node_id,
            "last": self.last_table().get(user),
            "choice": None,
            "next": following,
            "nodes": [
                {
                    "node": config.node_id,
                    "primary": True,
                    "up": True,
                    "admitting": self.admits_now(model_up),
                    "model_up": model_up,
                    "room": self.sessions < config.capacity,
                    "load": round(self.sessions / config.capacity, 3),
                    "memory_available_mb": self.memory_available_mb(),
                }
            ],
        }

    def relay_ticket(self, config: Config, caller: str, owner: str, server_id: str) -> Decision:
        """Issues a secondary a primary-only ticket for one owned relay host."""
        if not self.room(self.issued):
            return self.refusal(HTTP_UNAVAILABLE, "No node can take the session now.", "no_node")
        target = RELAY_TARGET + server_id
        ticket = self.issue(
            config.peers[caller].key,
            {"aud": config.node_id, "sub": owner, "iss": caller, "to": target},
        )
        return Decision(FORWARD, ticket=ticket, node=target, reason="paired_host")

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

        context = target.context()
        try:
            reader, writer = await asyncio.wait_for(target.connect(), CALL_TIMEOUT_S)
        except OSError as error:
            if not isinstance(error, (TimeoutError, socket.gaierror)) and error.errno not in (
                errno.ECONNREFUSED,
                errno.EHOSTUNREACH,
                errno.ENETUNREACH,
                errno.ETIMEDOUT,
            ):
                raise
            raise ConnectionRefusedError("node unreachable") from error

        async def run() -> bytes:
            await writer.start_tls(context, server_hostname=target.server_name)
            writer.write(request)
            await writer.drain()
            return await self.read_all(reader)

        try:
            raw = await asyncio.wait_for(run(), CALL_TIMEOUT_S)
        except OSError as error:
            raise OSError("node exchange failed") from error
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
        taken = b""
        while len(taken) <= ANSWER_LIMIT:
            piece = await reader.read(ANSWER_LIMIT + 1 - len(taken))
            if not piece:
                return taken
            taken += piece
        raise OSError("node response too large")

    @staticmethod
    def caller_key(config: Config, values: dict[bytes, bytes]) -> tuple[str, bytes | None]:
        """Who a call says it is from, and the key it must be signed with (None: not a caller)."""
        try:
            caller = values[NODE_HEADER].decode("ascii")
        except (KeyError, UnicodeError):
            return "", None
        if config.role == PRIMARY:
            peer = config.peers.get(caller)
            return caller, peer.key if peer is not None else None
        primary = config.primary
        return caller, config.key if primary is not None and caller == primary.node_id else None

    def verify_call(
        self, config: Config, request: tuple[str, str, bytes], values: dict[bytes, bytes]
    ) -> str | None:
        """The calling node's id when its signature holds; None refuses the call.

        The primary looks the caller up among its peers; a secondary accepts only its primary.
        """
        method, path, body = request
        digest = hashlib.sha256(body).hexdigest()
        return self.verify_signed(config, (method, path, digest), values)

    def verify_head(
        self, config: Config, request: tuple[str, str], values: dict[bytes, bytes]
    ) -> tuple[str, str] | None:
        """The calling node's id and the digest it signed, from the head alone; None refuses.

        For a route with a large body: the caller is known before a byte of the body is read, and
        the body is then good only when its SHA-256 is the digest returned here. A call without
        the digest (a node older than 0.9.12) is refused.
        """
        digest = values.get(DIGEST_HEADER, b"").decode("latin-1")
        if DIGEST_RE.fullmatch(digest) is None:
            return None
        caller = self.verify_signed(config, (*request, digest), values)
        return None if caller is None else (caller, digest)

    def verify_signed(
        self, config: Config, request: tuple[str, str, str], values: dict[bytes, bytes]
    ) -> str | None:
        """`verify_call` for a body known only by its SHA-256; a call is accepted once."""
        caller, key = self.caller_key(config, values)
        now = self.clock()
        if key is None or not NodeCall.verify_digest(key, request, values, now):
            return None
        mac = values[MAC_HEADER].decode("ascii")
        self.sweep(self.seen, now)
        # Bounded per caller as well as overall: one node cannot fill the table for the others.
        mine = sum(1 for _, who in self.seen.values() if who == caller)
        if mac in self.seen or mine >= SEEN_PER_CALLER or len(self.seen) >= TABLE_LIMIT:
            return None
        self.seen[mac] = (now + 2 * CALL_SKEW_S, caller)
        return caller

    def status_document(self, config: Config, model_up: bool = True) -> dict[str, Any]:
        """What a node tells the primary: sessions, capacity, admitting, model, memory, models."""
        document: dict[str, Any] = {
            "sessions": self.sessions,
            "capacity": config.capacity,
            "admitting": self.admits_now(model_up),
            "model_up": model_up,
        }
        memory = self.memory_available_mb()
        if memory is not None:
            document["memory_available_mb"] = memory
        if config.models is not None:
            document["models"] = config.models
        return document

    async def status_now(self, config: Config) -> dict[str, Any]:
        """`status_document` with this node's engine asked whether its model is up."""
        return self.status_document(config, await self.model_is_up())

    @classmethod
    def refusal(cls, status: int, message: str, code: str) -> Decision:
        """A refused attach."""
        return Decision(REFUSE, status=status, message=message, code=code)

    @classmethod
    def place_body(cls, hint: dict[str, Any]) -> bytes:
        """A place call's body: the hint and a nonce, so no two place calls share a MAC.

        A node of 0.9.10 or older reads only `hint` and ignores the nonce; the MAC covers both.
        """
        return json.dumps({"hint": hint, "call": secrets.token_hex(8)}).encode()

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
        body = self.place_body(hint)
        try:
            status, document = await self.call(
                primary, "POST", PLACE_PATH, body, (config.key, config.node_id), bearer
            )
        except ConnectionRefusedError:
            return None
        except (OSError, ValueError):
            return self.refusal(
                HTTP_BAD_GATEWAY, "The primary could not be verified.", "placement_refused"
            )
        return self.interpret(config, status, document)

    def interpret(self, config: Config, status: int, document: Any) -> Decision:  # noqa: ANN401
        """The primary's answer to a place call: where the attach goes, or a refusal."""
        primary = config.primary
        if status == HTTP_UNAUTHORIZED:
            return self.refusal(HTTP_UNAUTHORIZED, "Incorrect API key provided.", "invalid_api_key")
        node = document.get("node") if isinstance(document, dict) and status == HTTP_OK else None
        ticket = document.get("ticket") if isinstance(document, dict) else None
        placed = document.get("placed") if isinstance(document, dict) else None
        reason = document.get("reason") if isinstance(document, dict) else None
        placed = placed if isinstance(placed, str) else ""
        reason = reason if isinstance(reason, str) else ""
        if node == config.node_id and isinstance(document.get("receipt"), str):
            return Decision(LOCAL, receipt=document["receipt"], node=placed, reason=reason)
        if isinstance(node, str) and isinstance(ticket, str) and ticket:
            return Decision(FORWARD, primary, ticket, node=placed, reason=reason)
        refused = status == HTTP_UNAVAILABLE
        return self.refusal(
            HTTP_UNAVAILABLE if refused else HTTP_BAD_GATEWAY,
            "The primary refused the session."
            if refused
            else "The primary's answer was not usable.",
            "placement_refused",
        )
