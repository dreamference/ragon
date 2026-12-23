"""Placement and secondaries for remote sessions (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.2).

Executed inside the gate's container beside `model_gate_service.py`, so it uses the standard
library only. Without `placement.json` in the gate's state folder none of it applies: every attach
is served on the node itself, exactly as before.

The primary decides where an attach goes (the rule of owner ruling S22, `choose`). A secondary that
gets an attach asks the primary through `POST /ragon/v1/sessions/place`, with the user's own bearer
(the primary checks it itself) and a node signature; the primary answers with a node and a short
ticket. The node that holds the attach opens a TLS connection to the chosen node under that node's
pinned CA and hands the upgrade on with the ticket in place of the bearer.

The ticket and the node calls are keyed MACs, one key per primary-secondary pair (a secondary holds
only its own key, so it can mint a ticket for itself and for nobody else). A ticket names the
account, the node that verifies it, a 30 s lifetime and a nonce that works once. Every failure
refuses; the one fallback is to serve on this node when the primary cannot be reached at all.

Load is each node's own status, read by the primary over `GET /ragon/v1/sessions/status`: its
sessions and capacity, its free memory (`MemAvailable`, when the node can read it) and whether it
admits sessions now (no benchmark run holds its gate closed, no maintenance). Placement happens once,
at the upgrade; a running session is never moved (owner ruling S25).

`placement.json`::

    {"node_id": "...", "role": "primary" | "secondary", "capacity": 12, "models": ["m"],
     "key": "<hex>",                                                  # secondary: its own key
     "primary": {"node_id", "host", "port", "ca_file", "server_name"}, # secondary
     "router": false,             # primary only; on by default with peers, false turns it off
     "peers": [{"node_id", "host", "port", "ca_file", "server_name", "key", "models", "repos",
                "accounts"}],                                             # primary
     "repos": ["..."],            # this node's repositories (a node reports them itself)
     "allow_placed_runs": false,  # placed automation runs are given and taken only when true
     "scheduler_port": 0}         # this node's scheduler on loopback, where a placed run goes

`accounts` is the list of accounts a secondary may place runs for without a user bearer (none =
none); with a bearer the run is for the bearer's own account.
"""

import asyncio
import base64
import contextlib
import errno
import hashlib
import hmac
import json
import os
import re
import secrets
import socket
import ssl
import stat
import sys
import tempfile
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, ClassVar, Final

PLACEMENT_FILE: Final[str] = "placement.json"
MAINTENANCE_FILE: Final[str] = "maintenance.json"
MODELS_FILE: Final[str] = "account-models.json"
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
# The user's own view of placement and the one-shot choice of a node (account bearer, primary only).
CHOICE_PATH: Final[str] = "/ragon/v1/sessions/placement"
CHOICE_TTL_S: Final[float] = 120.0
AUTO: Final[str] = "auto"
CHOSEN: Final[str] = "chosen"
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
STATUS_TTL_S: Final[float] = 5.0
BODY_LIMIT: Final[int] = 4096
ANSWER_LIMIT: Final[int] = 64 * 1024
TABLE_LIMIT: Final[int] = 4096
DEFAULT_CAPACITY: Final[int] = 12
# The `placement.json` Admin writes to make a rule apply on a box that had none: it names no
# capacity and, while it has no peers, sets no session limit.
GENERATED_KEY: Final[str] = "generated_by"
GENERATED_BY: Final[str] = "admin-rules"
UNCAPPED: Final[int] = sys.maxsize
TICKET_KEY_LABEL: Final[bytes] = b"ragon-session-ticket"
CALL_KEY_LABEL: Final[bytes] = b"ragon-node-call"
PRIMARY: Final[str] = "primary"
SECONDARY: Final[str] = "secondary"
LOCAL: Final[str] = "local"
FORWARD: Final[str] = "forward"
REFUSE: Final[str] = "refuse"
HTTP_OK: Final[int] = 200
HTTP_UNAUTHORIZED: Final[int] = 401
HTTP_NOT_FOUND: Final[int] = 404
HTTP_BAD_GATEWAY: Final[int] = 502
HTTP_UNAVAILABLE: Final[int] = 503
MIN_KEY_BYTES: Final[int] = 16
# A node with less free memory than this is "tight" and sorts after every node that is not.
# Memory is a floor, not a fine ordering: MemAvailable moves by megabytes between two reads.
MEMORY_FLOOR_MB: Final[int] = 4096
MEMINFO: Final[str] = "/proc/meminfo"
# How long the gate waits for its engine's model list before it counts the model as down: an
# engine that cannot list its models in this time cannot serve a session either.
MODEL_PROBE_TIMEOUT_S: Final[float] = 2.0
LAST: Final[str] = "last"
LEAST_LOADED: Final[str] = "least_loaded"
# Appended to the reason when no node admits sessions now (all gates held by runs or maintenance):
# the attach still goes to the best node that is up, so a client can work with its threads.
BUSY: Final[str] = "_busy"
ACCOUNT_TICKET_LIMIT: Final[int] = 16
STAMP_DIGITS: Final[int] = 14
# A receiver reads a stamp in milliseconds or in seconds; a sender still stamps in seconds, the
# only form a node of 0.9.10 or older accepts (its check is `abs(now - int(stamp)) <= skew`).
STAMP_PER_S: Final[int] = 1000
SEEN_PER_CALLER: Final[int] = 1024
NODE_NAME: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9][A-Za-z0-9-]{0,63}")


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


@dataclass
class Peer:
    """A secondary as the primary knows it."""

    target: Target
    key: bytes
    models: list[str] | None = None
    repos: list[str] | None = None
    accounts: list[str] | None = None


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
    repos: list[str] | None = None
    allow_placed_runs: bool = False
    scheduler_port: int | None = None


@dataclass
class View:
    """One node as the rule sees it."""

    node_id: str
    primary: bool
    up: bool
    room: bool
    load: float
    models: list[str] | None
    admitting: bool = True
    memory_mb: int | None = None
    model_up: bool = True
    repos: list[str] | None = None

    @property
    def tight(self) -> bool:
        """True when the node reported less free memory than the floor (unknown is not tight)."""
        return self.memory_mb is not None and self.memory_mb < MEMORY_FLOOR_MB

    def holds(self, wanted: list[str]) -> bool:
        """True when the node holds every wanted repository; a node that lists none holds none."""
        return not wanted or (self.repos is not None and all(repo in self.repos for repo in wanted))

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
    node: str = ""
    reason: str = ""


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


class Rule:
    """The placement rule (owner ruling S22: the last node used, else the least loaded)."""

    @classmethod
    def choose(
        cls, last: str | None, nodes: list[View], model: str | None = None
    ) -> tuple[View, str] | None:
        """The node an attach goes to and why; None when no node can take it.

        Only nodes that are up and serve the model count (the model in the node's list, or no
        list). Among them, the nodes that admit sessions now are asked first: (1) the node where
        the account last attached, also when it is full (its threads are there; its app-server
        answers an overload itself); (2) otherwise the least loaded node with room (fewer
        sessions than its capacity): a node above the memory floor before a tight one, then the
        lower sessions over capacity, then the node id. The primary is one node like the others.
        When no node admits sessions, the same order runs over the nodes that are up and the
        reason says so (`BUSY`).

        Returns:
            tuple[View, str] | None: The node and `LAST` or `LEAST_LOADED` (with `BUSY` appended
            when no node admitted sessions).
        """
        able = [n for n in nodes if n.up and n.serves(model)]
        admitting = [n for n in able if n.admitting]
        pool, suffix = (admitting, "") if admitting else (able, BUSY)
        previous = next((n for n in pool if n.node_id == (last or "")), None)
        if previous is not None:
            return previous, LAST + suffix
        roomy = [n for n in pool if n.room]
        if not roomy:
            return None
        best = min(roomy, key=lambda n: (n.tight, n.load, n.node_id))
        return best, LEAST_LOADED + suffix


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
        self.pending: dict[str, tuple[float, str, str]] = {}
        self.used: dict[str, float] = {}
        self.last: dict[str, str] | None = None
        # Account -> placement group, from the credential check of its last request.
        self.groups: dict[str, str] = {}
        self.reports: dict[str, tuple[float, dict[str, Any] | None]] = {}
        # One-shot choices: account -> (expiry, node id or AUTO). Used by the account's next place.
        self.choices: dict[str, tuple[float, str]] = {}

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
        """A model list from the file; None (all) when absent or not a list of text."""
        if isinstance(value, list) and all(isinstance(item, str) for item in value):
            return list(value)
        return None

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

    def note_group(self, user: str, group: object) -> None:
        """Records the group the accounts service named for an account (None: in no group)."""
        self.groups.pop(user, None)
        if isinstance(group, str) and group:
            while len(self.groups) >= TABLE_LIMIT:
                self.groups.pop(next(iter(self.groups)))
            self.groups[user] = group

    def groups_of(self, user: str) -> list[str]:
        """The account's noted placement group, as `node_allows_user` takes it."""
        group = self.groups.get(user)
        return [group] if group else []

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
            or capacity < 1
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
        config.repos = cls.models_of(data.get("repos"))
        # Off unless the file says exactly true: placed runs are given and taken only then.
        config.allow_placed_runs = data.get("allow_placed_runs") is True
        port = data.get("scheduler_port")
        if isinstance(port, int) and not isinstance(port, bool) and 0 < port < 65536:  # noqa: PLR2004
            config.scheduler_port = port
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
            config.peers[target.node_id] = Peer(
                target,
                key,
                cls.models_of(record.get("models")),
                cls.models_of(record.get("repos")),
                cls.models_of(record.get("accounts")),
            )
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
        if capacity < 1 or sessions < 0:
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
            "repos": cls.inventory_of(document.get("repos")),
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

    async def views(self, config: Config) -> list[View]:
        """Every node the primary knows, as the rule sees it."""
        model_up = await self.model_is_up()
        nodes = [
            View(
                config.node_id,
                True,
                True,
                self.sessions < config.capacity,
                self.sessions / config.capacity,
                config.models,
                self.admits_now(model_up),
                self.memory_available_mb(),
                model_up,
                config.repos,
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
                    report["admitting"],
                    report["memory_available_mb"],
                    report["model_up"],
                    peer.repos if peer.repos is not None else report["repos"],
                )
            )
        return nodes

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

    def account_model(self, user: str) -> str | None:
        """Reads the primary's operator-managed model assignment for an authenticated account."""
        try:
            table = self.read_state(self.state_dir / MODELS_FILE)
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
            hint: What the client or secondary asked for; only `model` and `groups` are read.
            via: The secondary that asked, or None for an attach at the primary.
        """
        maint = self.check_maintenance()
        if maint is not None:
            return maint
        decided = await self.decide(config, user, hint)
        if isinstance(decided, Decision):
            return decided
        (chosen, reason), _ = decided
        if not self.room(self.issued):
            return self.refusal(HTTP_UNAVAILABLE, "No node can take the session now.", "no_node")
        decision = self._dispatch_chosen(config, chosen, user, via)
        decision.node, decision.reason = chosen.node_id, reason
        if decision.kind != REFUSE:
            self.choices.pop(user, None)  # a choice is spent by the placement it made
        return decision

    def chosen_view(self, eligible: list[View], choice: str, model: str | None) -> View | Decision:
        """The node the account chose, or the refusal saying why it cannot take the session."""
        view = next((v for v in eligible if v.node_id == choice), None)
        if view is None or not (view.up and view.room):
            why = f"The node you chose ({choice}) cannot take a session now."
        elif not view.serves(model):
            return self.refusal(
                HTTP_UNAVAILABLE,
                f"The node you chose ({choice}) does not serve your model.",
                "chosen_node_unavailable",
            )
        elif not view.model_up:
            why = f"The model of the node you chose ({choice}) is not up."
        else:
            return view
        return self.refusal(
            HTTP_UNAVAILABLE,
            f"{why} Choose another node, or let Ragon choose: ragon node remote place --auto.",
            "chosen_node_unavailable",
        )

    async def decide(
        self, config: Config, user: str, hint: dict[str, Any]
    ) -> tuple[tuple[View, str], list[View]] | Decision:
        """The node for the account's next attach and why, with the nodes it may see; or a refusal.

        The account's one-shot choice comes first: a chosen node that is down, full or does not
        serve the account's model is a refusal naming it (never a silent move elsewhere); one a
        run holds busy is honoured with the reason `chosen_busy`; `AUTO` skips the last node. Then
        the rule (S22). Only nodes the per-node rules let this account use are considered.
        """
        try:
            model = self.account_model(user) or hint.get("model")
        except (OSError, ValueError, RecursionError):
            return self.refusal(HTTP_UNAVAILABLE, "Account model unavailable.", "no_node")
        raw_groups = hint.get("groups")
        groups = (
            [g for g in raw_groups if isinstance(g, str)] if isinstance(raw_groups, list) else []
        ) + self.groups_of(user)
        eligible = [
            v
            for v in await self.views(config)
            if self.node_allows_user(config, v.node_id, user, groups)
        ]
        choice = self.choice_of(user)
        if choice is not None and choice != AUTO:
            view = self.chosen_view(eligible, choice, model)
            if isinstance(view, Decision):
                return view
            # A node a run holds busy is still honoured when chosen; the reason says so (a node
            # whose model is down is not: it could not serve the session).
            return (view, CHOSEN + ("" if view.admitting else BUSY)), eligible
        last = None if choice == AUTO else self.last_table().get(user)
        picked = Rule.choose(last, eligible, model)
        if picked is None:
            return self.refusal(HTTP_UNAVAILABLE, "No node can take the session now.", "no_node")
        return picked, eligible

    def choice_of(self, user: str) -> str | None:
        """The account's unexpired one-shot choice, if any."""
        self.sweep(self.choices, self.clock())
        held = self.choices.get(user)
        return held[1] if held else None

    def set_choice(self, config: Config, user: str, node: Any) -> tuple[int, dict[str, Any]]:  # noqa: ANN401
        """Records the account's choice for its next attach: a node id, `AUTO`, or None to clear.

        A node the account may not use answers exactly like a node that does not exist.

        Returns:
            tuple[int, dict[str, Any]]: The status and the answer's document.
        """
        if node is None:
            self.choices.pop(user, None)
            return HTTP_OK, {"choice": None}
        known = node == AUTO or (
            isinstance(node, str)
            and node in {config.node_id, *config.peers}
            and self.node_allows_user(config, node, user, self.groups_of(user))
        )
        if not known:
            return HTTP_NOT_FOUND, {"error": {"message": "No such node.", "code": "unknown_node"}}
        if user not in self.choices and not self.room(self.choices):
            return HTTP_UNAVAILABLE, {
                "error": {"message": "Too many pending choices.", "code": "busy"}
            }
        self.choices[user] = (self.clock() + CHOICE_TTL_S, str(node))
        return HTTP_OK, {"choice": node, "expires_in": int(CHOICE_TTL_S)}

    async def view_document(self, config: Config, user: str) -> dict[str, Any]:
        """The account's view: where its next attach goes and why, and the nodes it may use."""
        maint = self.check_maintenance()
        decided = await self.decide(config, user, {})
        if maint is None and not isinstance(decided, Decision):
            (chosen, reason), nodes = decided
            following: dict[str, Any] = {"node": chosen.node_id, "reason": reason}
        else:
            refusal = maint or (decided if isinstance(decided, Decision) else None)
            refusal = refusal or self.refusal(HTTP_UNAVAILABLE, "No node.", "no_node")
            nodes = [
                v
                for v in await self.views(config)
                if self.node_allows_user(config, v.node_id, user, [])
            ]
            following = {"refused": refusal.code, "message": refusal.message}
        return {
            "primary": config.node_id,
            "last": self.last_table().get(user),
            "choice": self.choice_of(user),
            "next": following,
            "nodes": [
                {
                    "node": v.node_id,
                    "primary": v.primary,
                    "up": v.up,
                    "admitting": v.admitting,
                    "model_up": v.model_up,
                    "room": v.room,
                    "load": round(v.load, 3),
                    "memory_available_mb": v.memory_mb,
                }
                for v in nodes
            ],
        }

    def _dispatch_chosen(
        self, config: Config, chosen: View, user: str, via: str | None
    ) -> Decision:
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

        context = target.context()
        try:
            reader, writer = await asyncio.wait_for(
                asyncio.open_connection(target.host, target.port), CALL_TIMEOUT_S
            )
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
        if config.repos is not None:
            document["repos"] = config.repos
        return document

    async def status_now(self, config: Config) -> dict[str, Any]:
        """`status_document` with this node's engine asked whether its model is up."""
        return self.status_document(config, await self.model_is_up())

    @classmethod
    def inventory_of(cls, value: Any) -> list[str] | None:  # noqa: ANN401
        """A repository inventory a node reports; None (holds none) unless a sane list of names."""
        if not isinstance(value, list) or len(value) > INVENTORY_LIMIT:
            return None
        if not all(
            isinstance(r, str) and 0 < len(r) <= REPO_NAME_LIMIT and r.isprintable() for r in value
        ):
            return None
        return sorted(set(value))

    @staticmethod
    def file_stamp(path: Path) -> tuple[int, ...]:
        """What tells one saved version of a file from the next, also at the same size."""
        info = path.lstat()
        return (info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns)

    def record_inventory(self, repos: Any) -> bool:  # noqa: ANN401
        """Writes this node's repository inventory into `placement.json` (atomic, mode 0600).

        Returns False and writes nothing when there is no usable file or the list is not sane.
        The node's own key and every other setting stay as they were.
        """
        inventory = self.inventory_of(repos)
        path = self.state_dir / PLACEMENT_FILE
        if inventory is None:
            return False
        try:
            before = self.file_stamp(path)
            data = self.read_state(path)
            if not isinstance(data, dict) or self.parse(data) is None:
                return False
            data["repos"] = inventory
            encoded = json.dumps(data).encode("utf-8")
            if len(encoded) > STATE_LIMIT:
                return False
            descriptor, name = tempfile.mkstemp(
                dir=path.parent, prefix=f".{path.name}.", suffix=".tmp"
            )  # exclusive create (O_EXCL), mode 0600, an unpredictable name in the same directory
            staging = Path(name)
            try:
                with os.fdopen(descriptor, "wb") as handle:
                    handle.write(encoded)
                # Someone else saved the file meanwhile: their change stays, the next report retries.
                if self.file_stamp(path) != before:
                    return False
                staging.replace(path)
            finally:
                staging.unlink(missing_ok=True)
        except (OSError, ValueError, RecursionError):
            return False
        return True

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


RUN_PATH: Final[str] = "/ragon/v1/automations/run"
ASK_PATH: Final[str] = "/ragon/v1/automations/ask"
INVENTORY_PATH: Final[str] = "/ragon/v1/automations/inventory"
INVENTORY_LIMIT: Final[int] = 256
AUTOMATION_PLACE_PATH: Final[str] = "/ragon/v1/automations/place"
ID_LIMIT: Final[int] = 128
REPO_LIMIT: Final[int] = 16
REPO_NAME_LIMIT: Final[int] = 512
PAYLOAD_LIMIT: Final[int] = 32 * 1024
HTTP_BAD_REQUEST: Final[int] = 400
HTTP_FORBIDDEN: Final[int] = 403
NO_NODE: Final[str] = "no_node"
AUTOMATION_ROUTES: Final[frozenset[str]] = frozenset(
    {AUTOMATION_PLACE_PATH, RUN_PATH, ASK_PATH, INVENTORY_PATH}
)
PATH_SEPARATORS: Final[frozenset[str]] = frozenset("/\\")


class AutomationPlacement:
    """Placement of a node run of an automation (AUTOMATIONS AU-1, on the rule of §7.2).

    The node that owns an automation asks the primary where a due run goes. The primary picks the
    node with the same rule as an attach, narrowed to the nodes that are up and hold every
    repository the run names (a node that lists no repositories holds none), and hands the run on
    itself under a ticket that names the account, the node, the automation and the run. The node
    that receives it accepts it only under a valid ticket whose automation and run are the ones in
    the payload; every failure refuses, and there is no fallback to another node.
    """

    def __init__(self, gate: GatePlacement, deliver: Any = None) -> None:  # noqa: ANN401
        """Set up.

        Args:
            gate: The gate's placement (config, views, tickets, node calls).
            deliver: `async (payload) -> bool` that gives a run to this node's own scheduler (used
                when the primary itself is chosen for a secondary's run); None refuses such runs.
        """
        self.gate = gate
        self.deliver = deliver

    @classmethod
    def name_ok(cls, value: Any, limit: int = ID_LIMIT) -> bool:  # noqa: ANN401
        """True for a short printable text without control characters or path separators."""
        return (
            isinstance(value, str)
            and 0 < len(value) <= limit
            and value.isprintable()
            and not set(value) & PATH_SEPARATORS
        )

    @classmethod
    def payload_hash(cls, payload: Any) -> str:  # noqa: ANN401
        """The SHA-256 of a payload in canonical JSON: the digest a ticket binds the run to."""
        text = json.dumps(payload, sort_keys=True, separators=(",", ":"), ensure_ascii=True)
        return hashlib.sha256(text.encode()).hexdigest()

    @classmethod
    def read_request(cls, document: Any) -> dict[str, Any] | None:  # noqa: ANN401
        """A place request's fields (`automation`, `run`, `repos`, `model`); None if malformed."""
        if not isinstance(document, dict):
            return None
        repos = document.get("repos", [])
        if not isinstance(repos, list) or len(repos) > REPO_LIMIT:
            return None
        if not all(
            isinstance(r, str) and 0 < len(r) <= REPO_NAME_LIMIT and r.isprintable() for r in repos
        ):
            return None
        if not cls.name_ok(document.get("automation")) or not cls.name_ok(document.get("run")):
            return None
        model = document.get("model")
        if model is not None and not cls.name_ok(model):
            return None
        return {
            "automation": document["automation"],
            "run": document["run"],
            "repos": sorted(set(repos)),
            "model": model,
            "payload": document.get("payload"),
        }

    @classmethod
    def consistent(cls, request: dict[str, Any]) -> bool:
        """True only when the envelope and the payload say the same thing.

        The primary chooses a node from the envelope (`repos`, `model`) while the scheduler runs
        the payload (`cwds`, `model`, `id`); a mismatch could run a run on a node that does not
        hold its repositories, so the two must agree exactly (a missing field is a mismatch).
        """
        payload = request.get("payload")
        if not isinstance(payload, dict):
            return False
        cwds = payload.get("cwds")
        if not isinstance(cwds, list) or not all(isinstance(c, str) for c in cwds):
            return False
        return (
            payload.get("id") == request["automation"]
            and sorted(set(cwds)) == request["repos"]
            and payload.get("model") == request["model"]
        )

    async def choose(self, config: Config, user: str, request: dict[str, Any]) -> View | None:
        """The node a run goes to, or None.

        The rule of an attach, over the nodes that hold every repository and that the per-node
        rules let this account use. A node that admits no sessions now is not taken: a run can
        wait or be skipped, so it never lands on a node a benchmark or a dead engine holds.
        """
        groups = self.gate.groups_of(user)
        able = [
            v
            for v in await self.gate.views(config)
            if v.up
            and v.admitting
            and v.holds(request["repos"])
            and self.gate.node_allows_user(config, v.node_id, user, groups)
        ]
        picked = Rule.choose(None, able, request["model"])
        return picked[0] if picked is not None else None

    async def place(
        self, config: Config, user: str, request: dict[str, Any], via: str | None
    ) -> tuple[int, dict[str, Any]]:
        """The primary's answer to a place request: (status, document).

        `via` is the secondary that asked (None when the primary's own scheduler asks). The answer
        names the node that took the run; `local` is true when the asker itself runs it (nothing
        was handed on). A node that cannot be reached, or that refuses the run, is a refusal.
        """
        if config.role != PRIMARY:
            return HTTP_BAD_REQUEST, {"error": "not the primary"}
        maintenance = self.gate.check_maintenance()
        chosen = None if maintenance else await self.choose(config, user, request)
        if chosen is None or not self.gate.room(self.gate.issued):
            # Maintenance has its own code: the asker keeps the run waiting instead of skipping it.
            message = maintenance.message if maintenance else "no node holds the repository"
            code = maintenance.code if maintenance else NO_NODE
            return HTTP_UNAVAILABLE, {"error": message, "code": code}
        if chosen.node_id == via or (chosen.primary and via is None):
            return HTTP_OK, {"node": chosen.node_id, "local": True}
        if chosen.primary:
            handed = self.deliver is not None and await self.deliver(request.get("payload"))
            if not handed:
                return HTTP_BAD_GATEWAY, {
                    "error": "the primary cannot take the run",
                    "code": "refused",
                }
        else:
            owner = via if via is not None else config.node_id
            outcome = await self.hand_on(config, user, request, config.peers[chosen.node_id], owner)
            if outcome is not None:
                return outcome
        return HTTP_OK, {"node": chosen.node_id, "local": False}

    async def hand_on(
        self, config: Config, user: str, request: dict[str, Any], peer: Peer, owner: str
    ) -> tuple[int, dict[str, Any]] | None:
        """Hands the run to a secondary under a ticket; None when it took it, else the refusal."""
        ticket = self.gate.issue(
            peer.key,
            {
                "aud": peer.target.node_id,
                "sub": user,
                "aut": request["automation"],
                "run": request["run"],
                "own": owner,
                "ph": self.payload_hash(request.get("payload")),
            },
        )
        body = json.dumps(
            {
                "ticket": ticket,
                "run": request["run"],
                "automation": request["automation"],
                "payload": request.get("payload"),
            }
        ).encode()
        if len(body) > PAYLOAD_LIMIT:
            return HTTP_BAD_REQUEST, {"error": "payload too large"}
        try:
            status, _ = await self.gate.call(
                peer.target, "POST", RUN_PATH, body, (peer.key, config.node_id), None
            )
        except (OSError, TimeoutError, ssl.SSLError):
            return HTTP_BAD_GATEWAY, {"error": "the chosen node cannot be reached", "code": "down"}
        if status != HTTP_OK:
            return HTTP_BAD_GATEWAY, {"error": "the chosen node refused the run", "code": "refused"}
        return None

    def accept(self, config: Config | None, document: Any) -> dict[str, Any] | None:  # noqa: ANN401
        """The run handed to this node, or None to refuse.

        Requires a secondary, a ticket under this node's key for this node, an automation and a
        run equal to the ones in the body, and a nonce not used before.
        """
        if config is None or config.role != SECONDARY or not isinstance(document, dict):
            return None
        token, payload = document.get("ticket"), document.get("payload")
        if not isinstance(token, str) or not isinstance(payload, dict):
            return None
        valid = Ticket.check(config.key, token, config.node_id, self.gate.clock())
        named = (document.get("automation"), document.get("run"))
        if valid is None or (valid.get("aut"), valid.get("run")) != named:
            return None
        owner = valid.get("own")
        # The payload the ticket was minted for, byte for byte: a different prompt or folder list
        # under the same ticket is refused (review N1).
        bound = isinstance(owner, str) and owner and valid.get("ph") == self.payload_hash(payload)
        if not bound or not all(self.name_ok(name) for name in named):
            return None
        if not self.gate.spend(config, valid, None):
            return None
        return {
            "owner": owner,
            "automation": valid["aut"],
            "run": valid["run"],
            "account": valid["sub"],
            "payload": payload,
        }

    async def ask_primary(
        self, config: Config, request: dict[str, Any]
    ) -> tuple[int, dict[str, Any] | None]:
        """A secondary asks the primary to place a run: (status, answer); (0, None) when down.

        Unlike an attach there is no fallback: a primary that cannot be reached means the run
        waits and is skipped with a reason, never run on a node that has not been checked.
        """
        primary = config.primary
        if primary is None:
            return HTTP_BAD_GATEWAY, None
        body = json.dumps(request).encode()
        try:
            status, document = await self.gate.call(
                primary, "POST", AUTOMATION_PLACE_PATH, body, (config.key, config.node_id), None
            )
        except (OSError, TimeoutError, ssl.SSLError):
            return 0, None
        return status, document if isinstance(document, dict) else None

    # -- the gate routes (AX1 follow-up) -------------------------------------------------

    def account_for(self, peer: Peer, asker: str | None, named: Any) -> str | None:  # noqa: ANN401
        """The account a place request is for, or None.

        The authenticated asker's own account when there is a bearer (a different `account` in the
        body refuses); with none, the account the body names, only when the calling node's entry in
        `placement.json` lists it.
        """
        if asker is not None:
            return asker if named in (None, asker) else None
        if self.name_ok(named) and peer.accounts is not None and named in peer.accounts:
            return str(named)
        return None

    async def answer_place(
        self,
        config: Config | None,
        caller: str,
        asker: str | None,
        document: Any,  # noqa: ANN401
    ) -> tuple[int, dict[str, Any]]:
        """`POST /ragon/v1/automations/place` on the primary: (status, document).

        `caller` is the node whose signature held (so the owner is from its key, never from the
        body). `asker` is the account the request's bearer authenticated, or None when there was
        no bearer. The account the run is for is the asker's; without a bearer it is the account
        the body names, and only when the calling node's entry in `placement.json` lists it. The
        body's `from` must be the caller. Everything else refuses; nothing is guessed.
        """
        if config is None or config.role != PRIMARY or not config.allow_placed_runs:
            return HTTP_FORBIDDEN, {"error": "placed runs are off here", "code": "off"}
        peer = config.peers.get(caller)
        request = self.read_request(document)
        if peer is None or request is None or not isinstance(request.get("payload"), dict):
            return HTTP_BAD_REQUEST, {"error": "bad place request"}
        if not self.consistent(request):
            return HTTP_BAD_REQUEST, {"error": "the request and its payload disagree"}
        user = self.account_for(peer, asker, document.get("account"))
        if user is None:
            return HTTP_FORBIDDEN, {"error": "this node may not place runs for that account"}
        if (
            request["payload"].get("from") != caller
            or request["payload"].get("run_id") != request["run"]
        ):
            return HTTP_FORBIDDEN, {"error": "the run is not the caller's"}
        return await self.place(config, user, request, caller)

    async def answer_run(
        self,
        config: Config | None,
        caller: str,
        document: Any,  # noqa: ANN401
    ) -> tuple[int, dict[str, Any]]:
        """`POST /ragon/v1/automations/run` on a secondary: the primary hands a run on.

        `caller` must be the primary (the signature check on a secondary admits no one else). The
        ticket, its payload hash and its owner are checked by `accept`; the payload's origin must
        be the owner the ticket names; the run then goes to this node's own scheduler.
        """
        if config is None or config.role != SECONDARY or not config.allow_placed_runs:
            return HTTP_FORBIDDEN, {"error": "placed runs are off here", "code": "off"}
        if config.primary is None or caller != config.primary.node_id:
            return HTTP_FORBIDDEN, {"error": "only the primary hands on a run"}
        accepted = self.accept(config, document)
        if accepted is None:
            return HTTP_UNAUTHORIZED, {"error": "the ticket does not hold"}
        payload = accepted["payload"]
        if payload.get("from") != accepted["owner"] or payload.get("run_id") != accepted["run"]:
            return HTTP_FORBIDDEN, {"error": "the run is not the owner's"}
        if self.deliver is None or not await self.deliver(payload):
            return HTTP_BAD_GATEWAY, {"error": "the scheduler did not take the run"}
        return HTTP_OK, {"ok": True}

    async def answer_ask(
        self,
        config: Config | None,
        document: Any,  # noqa: ANN401
    ) -> tuple[int, dict[str, Any]]:
        """The scheduler's own question (loopback only): where does this run go?

        The answer is `{"outcome": "local"}`, `{"outcome": "placed", "node": n}`,
        `{"outcome": "refused", "reason": r}` or `{"outcome": "unreachable"}`; the last is also
        what any doubt turns into, so the scheduler never runs a run that was not placed.
        """
        down: dict[str, Any] = {"outcome": "unreachable"}
        if config is None and not self.gate.unusable:
            # No placement file: this node stands alone, so it is the only place a run can go.
            return HTTP_OK, {"outcome": "local"}
        if config is None or not config.allow_placed_runs:
            return HTTP_OK, down
        request = self.read_request(document)
        account = document.get("account") if isinstance(document, dict) else None
        if request is None or not self.name_ok(account):
            return HTTP_BAD_REQUEST, {"error": "bad ask"}
        if not self.consistent(request):
            return HTTP_OK, {"outcome": "refused", "reason": "the request and its payload disagree"}
        if config.role == PRIMARY:
            placed = await self.place(config, str(account), request, None)
            return HTTP_OK, self.outcome_of(placed[0], placed[1])
        status, answer = await self.ask_primary(config, {**request, "account": account})
        return HTTP_OK, self.outcome_of(status, answer)

    @classmethod
    def outcome_of(cls, status: int, answer: dict[str, Any] | None) -> dict[str, Any]:
        """The scheduler's reading of the primary's answer; any doubt is `unreachable`."""
        if answer is None:
            return {"outcome": "unreachable"}
        if status == HTTP_OK and answer.get("local") is True:
            return {"outcome": "local"}
        if status == HTTP_OK and isinstance(answer.get("node"), str):
            return {"outcome": "placed", "node": answer["node"]}
        if status == HTTP_UNAVAILABLE and answer.get("code") == NO_NODE:
            return {"outcome": "refused", "reason": "no node holds the repository"}
        if status in (HTTP_BAD_GATEWAY, HTTP_FORBIDDEN, HTTP_BAD_REQUEST, HTTP_UNAUTHORIZED):
            return {"outcome": "refused", "reason": "the primary refused the run"}
        return {"outcome": "unreachable"}
