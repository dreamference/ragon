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
import hashlib
import hmac
import json
import math
import os
import secrets
import ssl
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Final

PLACEMENT_FILE: Final[str] = "placement.json"
LAST_FILE: Final[str] = "placement-last.json"
USED_FILE: Final[str] = "placement-used.json"
PLACE_PATH: Final[str] = "/ragon/v1/sessions/place"
STATUS_PATH: Final[str] = "/ragon/v1/sessions/status"
TICKET_HEADER: Final[bytes] = b"ragon-node-ticket"
NODE_HEADER: Final[bytes] = b"ragon-node"
TIME_HEADER: Final[bytes] = b"ragon-node-time"
MAC_HEADER: Final[bytes] = b"ragon-node-mac"
CHUNKED_HEADER: Final[bytes] = b"transfer-encoding"
TICKET_TTL_S: Final[float] = 30.0
CALL_SKEW_S: Final[float] = 30.0
CALL_TIMEOUT_S: Final[float] = 3.0
STATUS_TTL_S: Final[float] = 5.0
BODY_LIMIT: Final[int] = 4096
ANSWER_LIMIT: Final[int] = 64 * 1024
TABLE_LIMIT: Final[int] = 4096
LEDGER_BYTE_LIMIT: Final[int] = TABLE_LIMIT * 128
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
    repos: list[str] | None = None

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


WINDOWS_OS = "nt"
REPLACE_OK = "ok"
REPLACE_FAILED = "failed"
REPLACE_UNKNOWN = "unknown"


def unique_pairs(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    """A JSON object's pairs as a dict; a repeated key raises ValueError (a spend could be lost)."""
    out: dict[str, Any] = {}
    for key, value in pairs:
        if key in out:
            raise ValueError(f"duplicate key {key!r}")
        out[key] = value
    return out


def finite_number(value: Any) -> bool:  # noqa: ANN401
    """True for a finite real number; an integer too large for a float is not one."""
    try:
        return math.isfinite(value)
    except (OverflowError, TypeError, ValueError):
        return False


def on_windows() -> bool:
    """Whether this is native Windows (a seam for tests)."""
    return os.name == WINDOWS_OS


def replace_durably(staging: Path, target: Path) -> str:
    """Renames `staging` over `target` and makes the rename durable.

    Returns "ok", "failed" (nothing was renamed) or "unknown" (renamed, durability not proven).
    POSIX syncs the containing folder; Windows cannot open a folder for fsync, so the rename is
    done with MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH), which returns once it is on disk.
    """
    if on_windows():
        try:
            import ctypes

            move = ctypes.windll.kernel32.MoveFileExW  # type: ignore[attr-defined]
            done = move(str(staging), str(target), 0x1 | 0x8)
        except (AttributeError, OSError):
            return REPLACE_FAILED
        return "ok" if done else "failed"
    try:
        staging.replace(target)
    except OSError:
        return REPLACE_FAILED
    try:
        fd = os.open(target.parent, os.O_RDONLY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)
    except OSError:
        return REPLACE_UNKNOWN
    return REPLACE_OK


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
        self.parsed: tuple[tuple[float, int], Config | None] | None = None
        self.issued: dict[str, tuple[float, dict[str, Any]]] = {}
        self.unusable = False
        self.ledger_bad = False
        self.ledger_unknown = False
        self.used: dict[str, float] = self.load_used()
        self.answered: dict[tuple[str, str, str, str], tuple[float, int, dict[str, Any]]] = {}
        self.inflight: dict[
            tuple[str, str, str, str], asyncio.Future[tuple[int, dict[str, Any]]]
        ] = {}
        self.last: dict[str, str] | None = None
        self.reports: dict[str, tuple[float, dict[str, Any] | None]] = {}

    def load_used(self) -> dict[str, float]:
        """The spent ticket nonces still within their life, so a restart does not re-open them.

        A missing ledger is empty; one that is there but cannot be read or parsed sets
        `ledger_bad` (no ticket is then accepted: a lost ledger would re-open spent tickets).
        """
        self.ledger_bad = False
        try:
            with (self.state_dir / USED_FILE).open("rb") as handle:
                raw = handle.read(LEDGER_BYTE_LIMIT + 1)
            if len(raw) > LEDGER_BYTE_LIMIT:
                self.ledger_bad = True
                return {}
            data = json.loads(raw.decode("utf-8"), object_pairs_hook=unique_pairs)
        except FileNotFoundError:
            return {}
        except (OSError, ValueError, RecursionError):  # unreadable, invalid or too deeply nested
            self.ledger_bad = True
            return {}
        now = self.clock()
        # Validate the whole mapping before anything is pruned: a damaged entry means the ledger
        # cannot be trusted, and dropping it silently could forget a spend.
        if not isinstance(data, dict) or not all(
            isinstance(k, str)
            and isinstance(v, (int, float))
            and not isinstance(v, bool)
            and finite_number(v)
            for k, v in data.items()
        ):
            self.ledger_bad = True
            return {}
        kept = {k: float(v) for k, v in data.items() if v >= now}
        if len(kept) > TABLE_LIMIT:
            # More live spends than the table holds: truncating would forget some.
            self.ledger_bad = True
            return {}
        return kept

    def remember_used(self) -> bool:
        """Writes the spent nonces atomically and durably; False when the write failed.

        The staged file is fsynced, renamed, and the folder is fsynced so the rename itself
        survives a crash. A failure after the rename leaves the outcome unknown: `ledger_unknown`
        is set and the caller keeps the nonce spent.
        """
        target = self.state_dir / USED_FILE
        self.ledger_unknown = False
        encoded = json.dumps(self.used).encode("ascii")
        if len(encoded) > LEDGER_BYTE_LIMIT:
            return False  # A restart must be able to read every spend we grant.
        staging = target.with_name(f".{target.name}.{secrets.token_hex(16)}.tmp")
        try:
            # Remove the old fixed staging entry without opening it.
            target.with_name(f".{target.name}.{os.getpid()}.tmp").unlink(missing_ok=True)
            flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0)
            fd = os.open(staging, flags, 0o600)
        except OSError:
            return False  # A colliding path belongs to another writer.
        try:
            with os.fdopen(fd, "wb") as handle:
                handle.write(encoded)
                handle.flush()
                os.fsync(handle.fileno())
            outcome = replace_durably(staging, target)
        except OSError:
            outcome = REPLACE_FAILED
        if outcome == REPLACE_FAILED:
            with contextlib.suppress(OSError):
                staging.unlink()
            return False
        if outcome == REPLACE_UNKNOWN:
            # The new ledger may or may not survive a crash: stay conservative.
            self.ledger_unknown = True
            return False
        return True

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
            info = path.stat()
            stamp = (info.st_mtime, info.st_size)
            if self.parsed is not None and self.parsed[0] == stamp:
                self.unusable = self.parsed[1] is None
                return self.parsed[1]
            data = json.loads(path.read_text())
        except FileNotFoundError:
            return None
        except (OSError, ValueError):
            self.unusable = True
            return None
        config = self.parse(data) if isinstance(data, dict) else None
        self.parsed = (stamp, config)
        self.unusable = config is None
        return config

    @classmethod
    def parse(cls, data: dict[str, Any]) -> Config | None:
        """A `Config` from the file's object; None when it is unusable (then nothing is placed)."""
        node_id, role = data.get("node_id"), data.get("role")
        capacity = data.get("capacity", DEFAULT_CAPACITY)
        if not isinstance(node_id, str) or not node_id or role not in (PRIMARY, SECONDARY):
            return None
        if not isinstance(capacity, int) or isinstance(capacity, bool) or capacity < 1:
            return None
        config = Config(node_id, role, capacity, cls.models_of(data.get("models")))
        config.repos = cls.models_of(data.get("repos"))
        # Off unless the file says exactly true: placed runs are given and taken only then.
        config.allow_placed_runs = data.get("allow_placed_runs") is True
        port = data.get("scheduler_port")
        if isinstance(port, int) and not isinstance(port, bool) and 0 < port < 65536:  # noqa: PLR2004
            config.scheduler_port = port
        if role == SECONDARY:
            key = cls.key_of(data.get("key"))
            primary = cls.target_of(data.get("primary"))
            if key is None or primary is None:
                return None
            config.key, config.primary = key, primary
            return config
        for record in data.get("peers") or []:
            target = cls.target_of(record)
            key = cls.key_of(record.get("key") if isinstance(record, dict) else None)
            if target is None or key is None or target.node_id == node_id:
                return None
            config.peers[target.node_id] = Peer(
                target,
                key,
                cls.models_of(record.get("models")),
                cls.models_of(record.get("repos")),
                cls.models_of(record.get("accounts")),
            )
        return config

    # -- the primary's rule ----------------------------------------------------------------

    def last_table(self) -> dict[str, str]:
        """Where each account last attached (kept in a file, so a restart keeps it)."""
        if self.last is None:
            try:
                data = json.loads((self.state_dir / LAST_FILE).read_text())
            except (OSError, ValueError):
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
        staging = target.with_name(f".{target.name}.{os.getpid()}.tmp")
        with contextlib.suppress(OSError):
            staging.write_text(json.dumps(table))
            staging.replace(target)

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
        return {
            "sessions": sessions,
            "capacity": capacity,
            "models": cls.models_of(document.get("models")),
            "repos": cls.inventory_of(document.get("repos")),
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
        model = hint.get("model") if isinstance(hint.get("model"), str) else None
        chosen = Rule.choose(self.last_table().get(user), await self.views(config), model)
        if chosen is None or not self.room(self.issued):
            return Decision(
                REFUSE, status=503, message="No node can take the session now.", code="no_node"
            )
        self.remember_last(user, chosen.node_id)
        if via is None:
            if chosen.primary:
                return Decision(LOCAL)
            peer = config.peers[chosen.node_id]
            ticket = self.issue(peer.key, {"aud": peer.target.node_id, "sub": user})
            return Decision(FORWARD, peer.target, ticket)
        if chosen.node_id == via:
            return Decision(LOCAL)
        # The secondary that asked reaches only the primary: the ticket is for the primary, which
        # hands the attach on to the chosen node.
        asker = config.peers[via]
        ticket = self.issue(
            asker.key,
            {"aud": config.node_id, "sub": user, "iss": via, "to": chosen.node_id},
        )
        return Decision(FORWARD, None, ticket)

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
        if self.ledger_bad:
            self.used = self.load_used()
        if self.ledger_bad or not self.room(self.used) or nonce in self.used:
            return False
        self.used[nonce] = float(valid["exp"])
        if not self.remember_used():
            if not self.ledger_unknown:
                # Not durable: the spend is not granted (a restart would re-open the ticket) and
                # the primary's issued nonce stays, so the ticket can be retried.
                self.used.pop(nonce, None)
            # An indeterminate write keeps the nonce spent here and the issued ticket consumed.
            else:
                self.issued.pop(nonce, None)
            return False
        self.issued.pop(nonce, None)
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

        async def run() -> bytes:
            reader, writer = await asyncio.open_connection(
                target.host, target.port, ssl=target.context(), server_hostname=target.server_name
            )
            try:
                writer.write(request)
                await writer.drain()
                return await self.read_all(reader)
            finally:
                writer.close()

        try:
            raw = await asyncio.wait_for(run(), CALL_TIMEOUT_S)
        except TimeoutError as error:
            raise OSError("node call timed out") from error
        head, _, answer = raw.partition(b"\r\n\r\n")
        try:
            status = int(head.split(b" ", 2)[1])
        except (IndexError, ValueError) as error:
            raise OSError("node answered nothing usable") from error
        try:
            return status, json.loads(answer)
        except ValueError:
            return status, None

    @classmethod
    async def read_all(cls, reader: asyncio.StreamReader) -> bytes:
        """The answer up to its end (the call says `Connection: close`), at most `ANSWER_LIMIT`."""
        taken = b""
        while len(taken) < ANSWER_LIMIT:
            piece = await reader.read(ANSWER_LIMIT - len(taken))
            if not piece:
                break
            taken += piece
        return taken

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
        if config.repos is not None:
            document["repos"] = config.repos
        return document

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

    def record_inventory(self, repos: Any) -> bool:  # noqa: ANN401
        """Writes this node's repository inventory into `placement.json` (atomic, mode 0600).

        Returns False and writes nothing when there is no usable file or the list is not sane.
        The node's own key and every other setting stay as they were.
        """
        inventory = self.inventory_of(repos)
        path = self.state_dir / PLACEMENT_FILE
        if inventory is None or self.config() is None:
            return False
        try:
            data = json.loads(path.read_text())
            data["repos"] = inventory
            staging = path.with_name(f".{path.name}.{os.getpid()}.tmp")
            descriptor = os.open(staging, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            with os.fdopen(descriptor, "w") as handle:
                handle.write(json.dumps(data))
            staging.replace(path)
        except (OSError, ValueError):
            return False
        self.parsed = None
        return True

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
        except (OSError, TimeoutError, ssl.SSLError):
            return None
        return self.interpret(config, status, document)

    def interpret(self, config: Config, status: int, document: Any) -> Decision:  # noqa: ANN401
        """The primary's answer to a place call: where the attach goes, or a refusal."""
        primary = config.primary
        if status == HTTP_UNAUTHORIZED:
            return self.refusal(HTTP_UNAUTHORIZED, "Incorrect API key provided.", "invalid_api_key")
        node = document.get("node") if isinstance(document, dict) and status == HTTP_OK else None
        ticket = document.get("ticket") if isinstance(document, dict) else None
        if node == config.node_id:
            return Decision(LOCAL)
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
        model = document.get("model")
        if (
            not cls.name_ok(document.get("automation"))
            or not cls.name_ok(document.get("run"))
            or (model is not None and not cls.name_ok(model))
        ):
            return None
        # `repos` is the asker's own claim: it must be the payload's own folders, or a run that
        # names a repository could be placed on a node without it (the scheduler sends `cwds`).
        payload = document.get("payload")
        if isinstance(payload, dict):
            folders = payload.get("cwds", [])
            if (
                not isinstance(folders, list)
                or not all(isinstance(f, str) for f in folders)
                or set(folders) != set(repos)
            ):
                return None
        return {
            "automation": document["automation"],
            "run": document["run"],
            "repos": sorted(set(repos)),
            "model": model,
            "payload": document.get("payload"),
        }

    async def choose(self, config: Config, request: dict[str, Any]) -> View | None:
        """The node a run goes to: up, serving the model, holding every repository; else None."""
        views = await self.gate.views(config)
        able = [v for v in views if v.up and v.holds(request["repos"])]
        return Rule.choose(None, able, request["model"])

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
        chosen = await self.choose(config, request)
        if chosen is None or not self.gate.room(self.gate.issued):
            return HTTP_UNAVAILABLE, {"error": "no node holds the repository", "code": "no_node"}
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
        user = self.account_for(peer, asker, document.get("account"))
        if user is None:
            return HTTP_FORBIDDEN, {"error": "this node may not place runs for that account"}
        if (
            request["payload"].get("from") != caller
            or request["payload"].get("run_id") != request["run"]
        ):
            return HTTP_FORBIDDEN, {"error": "the run is not the caller's"}
        # The same run asked twice within a ticket's life is answered with the first outcome and
        # handed on once: a replayed request mints no second ticket.
        key = (user, caller, request["automation"], request["run"])
        now = self.gate.clock()
        for name in [n for n, held in self.gate.answered.items() if held[0] < now]:
            self.gate.answered.pop(name)
        if key in self.gate.answered:
            return self.gate.answered[key][1], dict(self.gate.answered[key][2])
        return await self.place_once(config, user, request, caller, key)

    async def place_once(
        self,
        config: Config,
        user: str,
        request: dict[str, Any],
        caller: str,
        key: tuple[str, str, str, str],
    ) -> tuple[int, dict[str, Any]]:
        """One dispatch per run key: a concurrent duplicate waits for and shares the first answer.

        The key is reserved before anything is awaited; with no room left to remember it the
        request is refused (503), never dispatched uncached.
        """
        waiting = self.gate.inflight.get(key)
        if waiting is not None:
            shared = await asyncio.shield(waiting)
            return shared[0], dict(shared[1])
        if len(self.gate.answered) + len(self.gate.inflight) >= TABLE_LIMIT:
            # No room to remember the answer: refuse rather than dispatch uncached.
            return HTTP_UNAVAILABLE, {"error": "too many placements in flight", "code": "busy"}
        # Reserve the key before awaiting, so a concurrent duplicate shares this one dispatch.
        pending: asyncio.Future[tuple[int, dict[str, Any]]] = (
            asyncio.get_running_loop().create_future()
        )
        self.gate.inflight[key] = pending
        try:
            status, answer = await self.place(config, user, request, caller)
        except BaseException as error:
            self.gate.inflight.pop(key, None)
            pending.set_exception(error if isinstance(error, Exception) else OSError("cancelled"))
            pending.exception()  # mark retrieved when nobody waits
            raise
        self.gate.inflight.pop(key, None)
        if status == HTTP_OK:
            self.gate.answered[key] = (self.gate.clock() + TICKET_TTL_S, status, dict(answer))
        pending.set_result((status, dict(answer)))
        return status, answer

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
        if config is None or not config.allow_placed_runs:
            return HTTP_OK, down
        request = self.read_request(document)
        account = document.get("account") if isinstance(document, dict) else None
        if request is None or not self.name_ok(account):
            return HTTP_BAD_REQUEST, {"error": "bad ask"}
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
