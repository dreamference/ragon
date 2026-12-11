"""Remote control through the primary (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.4, T15).

Executed inside the gate's container beside `model_gate_service.py`, so it uses the standard
library only. Nothing here applies unless the gate's state folder holds `relay.json` with
`{"enabled": true}` (and the node is not a secondary): without it the routes below do not exist and
the gate behaves exactly as before.

The host side is Codex's (`app-server-transport/src/transport/remote_control/protocol.rs`): the
primary answers `POST .../enroll`, `.../refresh`, `.../pair`, `.../pair/status` and carries the one
outbound WebSocket `.../server` with Codex's v3 envelopes (`client_id`, `stream_id`, `seq_id`,
acks, base64 chunks, `x-codex-subscribe-cursor`). The controller side is Ragon's (named difference
D6): a session client attached at the front door by a user who paired a linked host is bridged to
that host. The primary turns the client's JSON-RPC frames into the host's envelopes and back, keeps
the stream when the client drops without a close, and answers a repeated `initialize` itself so the
host sees one connection.

Everything fails closed: an unknown, expired or foreign token, a header that does not match the
enrolment, a malformed envelope, a gap-free `seq_id` that goes backwards, a queue that overflows,
or a state file that cannot be read each end the request or the stream; nothing is guessed.
"""

import asyncio
import base64
import binascii
import contextlib
import hashlib
import hmac
import json
import os
import secrets
import stat
import struct
import tempfile
import time
import uuid
from collections import deque
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Final, TypeGuard

RELAY_FILE: Final[str] = "relay.json"
HOSTS_FILE: Final[str] = "relay-hosts.json"
BASE_PATH: Final[str] = "/backend-api/wham/remote/control/server"
SERVER_PATH: Final[str] = BASE_PATH
ENROLL_PATH: Final[str] = BASE_PATH + "/enroll"
REFRESH_PATH: Final[str] = BASE_PATH + "/refresh"
PAIR_PATH: Final[str] = BASE_PATH + "/pair"
PAIR_STATUS_PATH: Final[str] = BASE_PATH + "/pair/status"
CLAIM_PATH: Final[str] = "/ragon/v1/relay/claim"
HOSTS_PATH: Final[str] = "/ragon/v1/relay/hosts"
REVOKE_PATH: Final[str] = "/ragon/v1/relay/revoke"
ROUTES: Final[tuple[str, ...]] = (
    ENROLL_PATH,
    REFRESH_PATH,
    PAIR_PATH,
    PAIR_STATUS_PATH,
    CLAIM_PATH,
    HOSTS_PATH,
    REVOKE_PATH,
)
USER_ROUTES: Final[tuple[str, ...]] = (
    ENROLL_PATH,
    REFRESH_PATH,
    CLAIM_PATH,
    HOSTS_PATH,
    REVOKE_PATH,
)
PROTOCOL_VERSION: Final[str] = "3"

INSTALLATION_HEADER: Final[bytes] = b"x-codex-installation-id"
SERVER_ID_HEADER: Final[bytes] = b"x-codex-server-id"
NAME_HEADER: Final[bytes] = b"x-codex-name"
VERSION_HEADER: Final[bytes] = b"x-codex-protocol-version"
CURSOR_HEADER: Final[bytes] = b"x-codex-subscribe-cursor"
BEARER: Final[str] = "bearer "
WS_VERSION: Final[bytes] = b"13"
HOST: Final[str] = "host"
NONE: Final[str] = "none"
DOWN: Final[str] = "down"
KIND_MESSAGE: Final[str] = "server_message"
KIND_CHUNK: Final[str] = "server_message_chunk"
KIND_ACK: Final[str] = "ack"
KIND_PONG: Final[str] = "pong"
KEY_ID: Final[str] = "id"
KEY_RESULT: Final[str] = "result"
METHOD_INITIALIZE: Final[str] = "initialize"
METHOD_INITIALIZED: Final[str] = "initialized"
CAP_HEADER: Final[bytes] = b"x-codex-websocket-max-unfragmented-message-bytes"
HOST_FRAME_MAX: Final[int] = 1024 * 1024

TOKEN_TTL_S: Final[float] = 3600.0
STATE_LIMIT: Final[int] = 4 * 1024 * 1024
RESUME_HEADER: Final[bytes] = b"x-ragon-resume"
RESUME_BYTES: Final[int] = 32
PAIR_TTL_S: Final[float] = 300.0
PAIR_PENDING_MAX: Final[int] = 8
CLAIM_FAILURES_MAX: Final[int] = 5
CLAIM_WINDOW_S: Final[float] = 300.0
HOSTS_PER_USER_MAX: Final[int] = 16
HOSTS_MAX: Final[int] = 1024
STREAMS_PER_HOST_USER_MAX: Final[int] = 8
DETACH_WINDOW_S: Final[float] = 600.0  # Codex's client idle timeout (client_tracker.rs:27)
HOST_IDLE_S: Final[float] = 90.0  # the host pings every 10 s and waits 60 s for the pong
QUEUE_MESSAGES_MAX: Final[int] = 1000
QUEUE_BYTES_MAX: Final[int] = 8 * 1024 * 1024
LOG_MAX: Final[int] = 1000
LOG_AGE_S: Final[float] = 600.0
LOG_BYTES_MAX: Final[int] = 16 * 1024 * 1024
SEGMENT_TARGET: Final[int] = 100 * 1024
SEGMENT_MAX: Final[int] = 150 * 1024
SEGMENT_COUNT_MAX: Final[int] = 1024
HOST_MESSAGE_MAX: Final[int] = 32 * 1024 * 1024
CONTROLLER_MESSAGE_MAX: Final[int] = 8 * 1024 * 1024
ID_MAX: Final[int] = 128
NAME_MAX: Final[int] = 256
BODY_LIMIT: Final[int] = 4096
MANUAL_ALPHABET: Final[str] = "ABCDEFGHJKMNPQRSTUVWXYZ23456789"
HTTP_OK: Final[int] = 200

GUID: Final[bytes] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
OP_CONT, OP_TEXT, OP_BINARY, OP_CLOSE, OP_PING, OP_PONG = 0x0, 0x1, 0x2, 0x8, 0x9, 0xA
CLOSE_NORMAL, CLOSE_GOING_AWAY, CLOSE_PROTOCOL, CLOSE_UNSUPPORTED = 1000, 1001, 1002, 1003
CLOSE_POLICY, CLOSE_TOO_BIG, CLOSE_RETRY = 1008, 1009, 1013
NOT_INITIALIZED: Final[int] = -32002
PARSE_ERROR: Final[int] = -32700
INVALID_REQUEST: Final[int] = -32600


def rfc3339(moment: float) -> str:
    """A UTC time as Codex parses it (`expires_at`)."""
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(moment))


def sha(text: str) -> str:
    """Hex SHA-256: tokens and codes are stored only as this."""
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def is_id(value: Any) -> TypeGuard[str]:  # noqa: ANN401
    """True for a non-empty id string of sane size."""
    return isinstance(value, str) and 0 < len(value) <= ID_MAX


def is_seq(value: Any) -> TypeGuard[int]:  # noqa: ANN401
    """True for a `seq_id` (an integer, not a bool, not negative)."""
    return isinstance(value, int) and not isinstance(value, bool) and value >= 0


# -- WebSocket, server side ------------------------------------------------------------------------


class DamagedError(Exception):
    """A message or chunk from the host that is not valid."""


class WsError(Exception):
    """A frame the connection must be closed for (`code` is the close code)."""

    def __init__(self, code: int) -> None:
        """Set up."""
        super().__init__(code)
        self.code = code


class WsConn:
    """A server-side WebSocket after the upgrade: whole text messages in and out."""

    def __init__(
        self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter, limit: int
    ) -> None:
        """Set up.

        Args:
            reader: The peer's stream.
            writer: The peer's writer.
            limit: The largest message accepted, in bytes.
        """
        self.reader = reader
        self.writer = writer
        self.limit = limit
        self.lock = asyncio.Lock()
        self.closed = False
        self.graceful = False  # the peer sent a close frame

    @classmethod
    def accept_key(cls, key: bytes) -> bytes:
        """`Sec-WebSocket-Accept` for a client's key."""
        return base64.b64encode(hashlib.sha1(key + GUID).digest())

    @classmethod
    def valid_key(cls, key: bytes | None) -> bool:
        """True for a handshake key (16 bytes in base64)."""
        if not key:
            return False
        try:
            return len(base64.b64decode(key, validate=True)) == 16  # noqa: PLR2004
        except (binascii.Error, ValueError):
            return False

    @classmethod
    def handshake_answer(cls, key: bytes, cap: int) -> bytes:
        """The 101 answer to an upgrade, with the largest unfragmented message this end takes."""
        return (
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            b"Sec-WebSocket-Accept: "
            + cls.accept_key(key)
            + b"\r\n"
            + CAP_HEADER
            + b": "
            + str(cap).encode()
            + b"\r\n\r\n"
        )

    async def read_frame(self) -> tuple[bool, int, bytes]:
        """One frame: (final, opcode, payload). A client's frame must be masked, with no RSV bits."""
        first, second = await self.reader.readexactly(2)
        if first & 0x70 or not second & 0x80:
            raise WsError(CLOSE_PROTOCOL)
        opcode = first & 0x0F
        size = second & 0x7F
        if size == 126:  # noqa: PLR2004
            size = struct.unpack("!H", await self.reader.readexactly(2))[0]
        elif size == 127:  # noqa: PLR2004
            size = struct.unpack("!Q", await self.reader.readexactly(8))[0]
        if size > self.limit or (opcode >= OP_CLOSE and (size > 125 or not first & 0x80)):  # noqa: PLR2004
            raise WsError(CLOSE_TOO_BIG if size > self.limit else CLOSE_PROTOCOL)
        mask = await self.reader.readexactly(4)
        payload = bytearray(await self.reader.readexactly(size))
        for index in range(size):
            payload[index] ^= mask[index % 4]
        return bool(first & 0x80), opcode, bytes(payload)

    async def control(self, opcode: int, payload: bytes) -> tuple[int, bytes] | None:
        """A control frame: a ping is answered, a pong ignored, a close returned."""
        if opcode == OP_CLOSE:
            return OP_CLOSE, payload
        if opcode == OP_PING:
            await self.send(OP_PONG, payload)
        elif opcode != OP_PONG:
            raise WsError(CLOSE_PROTOCOL)
        return None

    @classmethod
    def data_kind(cls, kind: int | None, opcode: int) -> int:
        """The kind of the message a data frame belongs to; a frame out of order is an error."""
        if opcode in (OP_TEXT, OP_BINARY) and kind is None:
            return opcode
        if opcode == OP_CONT and kind is not None:
            return kind
        raise WsError(CLOSE_PROTOCOL)

    async def recv(self) -> tuple[int, bytes] | None:
        """The next text message, binary message or close; pings are answered here.

        Returns:
            tuple | None: (opcode, payload), the opcode `OP_CLOSE` carrying the close payload; None
            when the peer is gone.

        Raises:
            WsError: When the peer broke the protocol (the caller closes with its code).
        """
        try:
            return await self.next_message()
        except (asyncio.IncompleteReadError, ConnectionError, OSError):
            return None

    async def next_message(self) -> tuple[int, bytes]:
        """Reads frames until one whole message (or a close) is in."""
        message = bytearray()
        kind: int | None = None
        while True:
            final, opcode, payload = await self.read_frame()
            if opcode >= OP_CLOSE:
                done = await self.control(opcode, payload)
                if done is not None:
                    return done
                continue
            kind = self.data_kind(kind, opcode)
            message += payload
            if len(message) > self.limit:
                raise WsError(CLOSE_TOO_BIG)
            if final:
                return kind, bytes(message)

    async def send(self, opcode: int, payload: bytes) -> None:
        """Writes one unmasked frame (serialised with the other writers)."""
        size = len(payload)
        if size < 126:  # noqa: PLR2004
            head = bytes([0x80 | opcode, size])
        elif size < 1 << 16:
            head = bytes([0x80 | opcode, 126]) + struct.pack("!H", size)
        else:
            head = bytes([0x80 | opcode, 127]) + struct.pack("!Q", size)
        async with self.lock:
            if self.closed:
                raise ConnectionError("closed")
            self.writer.write(head + payload)
            await self.writer.drain()

    async def send_text(self, text: str) -> None:
        """Writes one text message."""
        await self.send(OP_TEXT, text.encode("utf-8"))

    async def close(self, code: int = CLOSE_NORMAL, reason: str = "") -> None:
        """Sends a close frame (best effort), then closes the transport."""
        if self.closed:
            return
        with contextlib.suppress(OSError, ConnectionError, RuntimeError):
            await self.send(OP_CLOSE, struct.pack("!H", code) + reason.encode("utf-8")[:100])
        self.closed = True
        with contextlib.suppress(OSError, RuntimeError):
            self.writer.close()


# -- the host's envelopes ------------------------------------------------------------------------


def chunks_of(raw: bytes) -> list[tuple[int, int, int, str]]:
    """A message cut as Codex cuts it: (segment_id, segment_count, message_size_bytes, base64)."""
    count = max(1, -(-len(raw) // SEGMENT_TARGET))
    return [
        (
            index,
            count,
            len(raw),
            base64.b64encode(raw[index * SEGMENT_TARGET : (index + 1) * SEGMENT_TARGET]).decode(),
        )
        for index in range(count)
    ]


@dataclass
class Assembly:
    """The chunks of one message from the host, being put together."""

    seq_id: int
    count: int
    size: int
    next_id: int = 0
    raw: bytearray = field(default_factory=bytearray)


@dataclass
class Host:
    """One enrolled host as the primary records it (the token only as a hash)."""

    server_id: str
    user: str
    installation_id: str
    name: str
    environment_id: str
    token_hash: str
    token_expires: float
    created: float
    paired: bool = False
    last_seen: float = 0.0


@dataclass
class Pending:
    """A pairing code that was issued and not yet claimed."""

    server_id: str
    expires: float
    claimed: bool = False


@dataclass
class Stream:
    """One controller's stream on a host: what survives a dropped connection."""

    user: str
    client_id: str
    stream_id: str
    resume_hash: str = ""
    next_seq: int = 0
    seen_seq: int = -1
    ws: WsConn | None = None
    detached: bool = False
    server_closed: bool = False
    initialized: bool = False
    init_id: Any = None
    init_result: Any = None
    skip_initialized: bool = False
    queue: deque = field(default_factory=deque)
    queued_bytes: int = 0
    assembly: Assembly | None = None
    timer: asyncio.TimerHandle | None = None


class HostLink:
    """A host as it is linked: the live WebSocket (None while it is down) and its streams."""

    def __init__(self, host: Host) -> None:
        """Set up."""
        self.host = host
        self.ws: WsConn | None = None
        self.generation = ""
        self.deadline = 0.0
        self.connected_at = 0.0
        self.streams: dict[tuple[str, str], Stream] = {}
        self.counter = 0
        self.log: deque[tuple[int, str, float]] = deque()
        self.log_bytes = 0

    def live(self) -> bool:
        """True when the host's WebSocket is up."""
        return (
            self.ws is not None and not self.ws.closed and self.generation == self.host.token_hash
        )


class Relay:
    """The primary's relay: enrolments, pairing, the host links and the controller bridge."""

    def __init__(self, state_dir: str, clock: Any = time.time) -> None:  # noqa: ANN401
        """Set up.

        Args:
            state_dir: The gate's state folder (`relay.json`, `relay-hosts.json`).
            clock: Wall-clock seconds.
        """
        self.state_dir = Path(state_dir)
        self.clock = clock
        self.hosts: dict[str, Host] | None = None
        self.unusable = False
        self.links: dict[str, HostLink] = {}
        self.pending: dict[str, Pending] = {}
        self.failures: dict[str, deque] = {}
        self.detach_window = DETACH_WINDOW_S
        self.host_idle = HOST_IDLE_S

    # -- the files -------------------------------------------------------------------------------

    @staticmethod
    def read_state(path: Path) -> str:
        """Reads bounded regular state from the same file that was inspected."""
        expected = path.lstat()
        if not stat.S_ISREG(expected.st_mode) or expected.st_size > STATE_LIMIT:
            raise OSError("invalid relay state file")
        flags = os.O_RDONLY | getattr(os, "O_NONBLOCK", 0) | getattr(os, "O_NOFOLLOW", 0)
        with os.fdopen(os.open(path, flags), "rb") as stream:
            if not os.path.samestat(expected, os.fstat(stream.fileno())):
                raise OSError("relay state changed")
            raw = stream.read(STATE_LIMIT + 1)
        if len(raw) > STATE_LIMIT:
            raise OSError("oversize relay state")
        return raw.decode("utf-8")

    def enabled(self) -> bool | None:
        """True when `relay.json` enables the relay; False when absent or off; None when unusable."""
        path = self.state_dir / RELAY_FILE
        try:
            text = self.read_state(path)
        except FileNotFoundError:
            return False
        except (OSError, ValueError):
            return None
        try:
            document = json.loads(text)
        except (ValueError, RecursionError):
            return None
        if not isinstance(document, dict) or not isinstance(document.get("enabled"), bool):
            return None
        return document["enabled"]

    def load(self) -> dict[str, Host] | None:
        """The enrolled hosts; None (and `unusable`) when the file cannot be read."""
        if self.hosts is not None:
            return self.hosts
        path = self.state_dir / HOSTS_FILE
        hosts: dict[str, Host] = {}
        try:
            text = self.read_state(path)
        except FileNotFoundError:
            text = None
        except (OSError, ValueError):
            self.unusable = True
            return None
        if text is not None:
            try:
                rows = json.loads(text)["hosts"]
                if not isinstance(rows, list) or len(rows) > HOSTS_MAX:
                    raise ValueError("invalid host count")
                for item in rows:
                    host = Host(**item)
                    hosts[host.server_id] = host
            except (ValueError, KeyError, TypeError, RecursionError):
                self.unusable = True
                return None
        self.unusable = False
        self.hosts = hosts
        return hosts

    def save(self) -> bool:
        """Writes the hosts (owner-only, atomically); False when it could not."""
        if self.hosts is None:
            return False
        document = {"hosts": [host.__dict__ for host in self.hosts.values()]}
        target = self.state_dir / HOSTS_FILE
        try:
            raw = json.dumps(document).encode()
            if len(raw) > STATE_LIMIT:
                return False
            descriptor, name = tempfile.mkstemp(dir=self.state_dir)
            temporary = Path(name)
            try:
                with os.fdopen(descriptor, "wb") as handle:
                    handle.write(raw)
                temporary.replace(target)
            finally:
                temporary.unlink(missing_ok=True)
        except OSError:
            return False
        return True

    # -- the host's HTTPS calls --------------------------------------------------------------------

    @classmethod
    def refusal(cls, status: int, message: str, code: str) -> tuple[int, dict[str, Any]]:
        """An error answer."""
        return status, {
            "error": {"message": message, "type": "invalid_request_error", "code": code}
        }

    @classmethod
    def body_of(cls, body: bytes) -> dict[str, Any] | None:
        """The JSON object of a request body; None when it is not one."""
        if len(body) > BODY_LIMIT:
            return None
        try:
            document = json.loads(body.decode("utf-8")) if body else {}
        except ValueError:
            return None
        return document if isinstance(document, dict) else None

    def issue_token(self, host: Host) -> dict[str, Any]:
        """Rotates the host's token (the old one stops working) and answers as Codex expects."""
        token = "rcs_" + secrets.token_urlsafe(32)
        host.token_hash = sha(token)
        host.token_expires = self.clock() + TOKEN_TTL_S
        return {
            "server_id": host.server_id,
            "environment_id": host.environment_id,
            "remote_control_token": token,
            "expires_at": rfc3339(host.token_expires),
        }

    def enroll(
        self, user: str, document: dict[str, Any], installation: str | None
    ) -> tuple[int, dict[str, Any]]:
        """`POST .../enroll` with the account's bearer: records a host (or re-enrols it)."""
        hosts = self.load()
        name, given = document.get("name"), document.get("installation_id")
        if hosts is None:
            return self.refusal(503, "The relay is not available.", "relay_unusable")
        if (
            not isinstance(name, str)
            or not 0 < len(name) <= NAME_MAX
            or not is_id(given)
            or given != installation
        ):
            return self.refusal(400, "Invalid enrolment.", "invalid_request")
        found = next(
            (h for h in hosts.values() if h.user == user and h.installation_id == given), None
        )
        before = None if found is None else (found.name, found.token_hash, found.token_expires)
        if found is None:
            mine = sum(1 for h in hosts.values() if h.user == user)
            if mine >= HOSTS_PER_USER_MAX or len(hosts) >= HOSTS_MAX:
                return self.refusal(429, "Too many hosts.", "too_many_hosts")
            found = Host(
                server_id="srv_" + secrets.token_hex(12),
                user=user,
                installation_id=given,
                name=name,
                environment_id="env_" + secrets.token_hex(12),
                token_hash="",
                token_expires=0.0,
                created=self.clock(),
            )
            hosts[found.server_id] = found
        found.name = name
        answer = self.issue_token(found)
        if not self.save():
            if before is None:
                hosts.pop(found.server_id, None)
            else:  # a host that was already enrolled keeps its name and its working token
                found.name, found.token_hash, found.token_expires = before
            return self.refusal(503, "The relay cannot save its state.", "relay_unusable")
        return HTTP_OK, answer

    def refresh(
        self, user: str, document: dict[str, Any], installation: str | None
    ) -> tuple[int, dict[str, Any]]:
        """`POST .../refresh`: a new token for an enrolled host of this account and installation."""
        hosts = self.load()
        if hosts is None:
            return self.refusal(503, "The relay is not available.", "relay_unusable")
        wanted = document.get("server_id")
        host = hosts.get(wanted) if is_id(wanted) else None
        if (
            host is None
            or host.user != user
            or document.get("installation_id") != host.installation_id
            or installation != host.installation_id
        ):
            return self.refusal(404, "Remote app server not found", "not_found")
        before = (host.token_hash, host.token_expires)
        answer = self.issue_token(host)
        if not self.save():
            host.token_hash, host.token_expires = before  # the token on disk stays the live one
            return self.refusal(503, "The relay cannot save its state.", "relay_unusable")
        return HTTP_OK, answer

    def host_of_token(self, token: str | None) -> Host | None:
        """The host a server token belongs to; None when unknown, expired or revoked."""
        hosts = self.load()
        if hosts is None or not token:
            return None
        digest = sha(token)
        for host in hosts.values():
            if host.token_hash and hmac.compare_digest(host.token_hash, digest):
                return host if self.clock() < host.token_expires else None
        return None

    def sweep_pending(self) -> None:
        """Forgets pairing codes past their time."""
        now = self.clock()
        for key in [k for k, p in self.pending.items() if p.expires <= now]:
            self.pending.pop(key, None)

    def pair(self, host: Host, document: dict[str, Any]) -> tuple[int, dict[str, Any]]:
        """`POST .../pair` with the server token: a pairing code (and a short one on request)."""
        wanted = document.get("manual_code", False)
        if not isinstance(wanted, bool):
            return self.refusal(400, "Invalid pairing request.", "invalid_request")
        self.sweep_pending()
        mine = [k for k, p in self.pending.items() if p.server_id == host.server_id]
        while len(mine) >= PAIR_PENDING_MAX:
            old = mine.pop(0)
            self.pending.pop(old, None)
        code = secrets.token_urlsafe(24)
        expires = self.clock() + PAIR_TTL_S
        record = Pending(host.server_id, expires)
        self.pending[sha(code)] = record
        manual = None
        if wanted:
            letters = "".join(secrets.choice(MANUAL_ALPHABET) for _ in range(8))
            manual = letters[:4] + "-" + letters[4:]
            self.pending[sha(letters)] = record
        return HTTP_OK, {
            "pairing_code": code,
            "manual_pairing_code": manual,
            "server_id": host.server_id,
            "environment_id": host.environment_id,
            "expires_at": rfc3339(expires),
        }

    @classmethod
    def code_key(cls, value: Any, manual: bool) -> str | None:  # noqa: ANN401
        """The lookup key of a code a caller named; None when it cannot be one."""
        if not isinstance(value, str) or not 0 < len(value) <= 64:  # noqa: PLR2004
            return None
        return sha(value.replace("-", "").upper() if manual else value)

    def pair_status(self, host: Host, document: dict[str, Any]) -> tuple[int, dict[str, Any]]:
        """`POST .../pair/status`: whether a code of this host was claimed."""
        self.sweep_pending()
        key = self.code_key(document.get("pairing_code"), False) or self.code_key(
            document.get("manual_pairing_code"), True
        )
        record = self.pending.get(key) if key else None
        if record is None or record.server_id != host.server_id:
            return self.refusal(404, "Pairing code not found.", "not_found")
        return HTTP_OK, {"claimed": record.claimed}

    # -- the controller's calls ----------------------------------------------------------------------

    def claim(self, user: str, document: dict[str, Any]) -> tuple[int, dict[str, Any]]:
        """`POST /ragon/v1/relay/claim`: the account pairs a host with the code it shows.

        Only the account that enrolled the host can claim it; anything else is the same 404 as an
        unknown code, and repeated misses lock the account out for a while.
        """
        now = self.clock()
        misses = self.failures.setdefault(user, deque())
        while misses and misses[0] <= now - CLAIM_WINDOW_S:
            misses.popleft()
        if len(misses) >= CLAIM_FAILURES_MAX:
            return self.refusal(429, "Too many wrong codes. Wait a few minutes.", "rate_limited")
        self.sweep_pending()
        hosts = self.load()
        code = document.get("code")
        record = None
        for manual in (False, True):
            key = self.code_key(code, manual)
            record = self.pending.get(key) if key else None
            if record is not None:
                break
        host = hosts.get(record.server_id) if hosts is not None and record is not None else None
        if record is None or host is None or host.user != user:
            misses.append(now)
            return self.refusal(404, "Pairing code not found.", "not_found")
        record.claimed = True
        host.paired = True
        misses.clear()
        if not self.save():
            host.paired = False
            return self.refusal(503, "The relay cannot save its state.", "relay_unusable")
        return HTTP_OK, {"server_id": host.server_id, "name": host.name}

    def list_hosts(self, user: str) -> tuple[int, dict[str, Any]]:
        """`GET /ragon/v1/relay/hosts`: this account's hosts and whether each is linked."""
        hosts = self.load()
        if hosts is None:
            return self.refusal(503, "The relay is not available.", "relay_unusable")
        rows = [
            {
                "server_id": h.server_id,
                "name": h.name,
                "paired": h.paired,
                "linked": self.is_linked(h.server_id),
            }
            for h in hosts.values()
            if h.user == user
        ]
        return HTTP_OK, {"hosts": rows}

    async def revoke(self, user: str, document: dict[str, Any]) -> tuple[int, dict[str, Any]]:
        """`POST /ragon/v1/relay/revoke`: forgets a host of this account and ends its streams."""
        hosts = self.load()
        server_id = document.get("server_id")
        host = hosts.get(server_id) if hosts is not None and is_id(server_id) else None
        if host is None or host.user != user:
            return self.refusal(404, "Host not found.", "not_found")
        assert hosts is not None
        hosts.pop(host.server_id)
        if not self.save():
            hosts[host.server_id] = host
            return self.refusal(503, "The relay cannot save its state.", "relay_unusable")
        link = self.links.pop(host.server_id, None)
        if link is not None:
            await self.end_link(link, CLOSE_POLICY)
        for key in [k for k, p in self.pending.items() if p.server_id == host.server_id]:
            self.pending.pop(key, None)
        return HTTP_OK, {"revoked": host.server_id}

    # -- the host link -----------------------------------------------------------------------------

    def is_linked(self, server_id: str) -> bool:
        """True when the host's WebSocket is up."""
        link = self.links.get(server_id)
        return link is not None and link.live()

    @classmethod
    def token_of(cls, headers: dict[bytes, bytes]) -> str | None:
        """The bearer token of a request, or None."""
        auth = headers.get(b"authorization", b"").decode("latin-1")
        return auth[len(BEARER) :].strip() if auth.lower().startswith(BEARER) else None

    def check_link(self, headers: dict[bytes, bytes]) -> Host | None:
        """The host a `/server` upgrade is for, or None.

        The server token must be valid and unexpired, and `x-codex-server-id`,
        `x-codex-installation-id` and the protocol version must match the enrolment.
        """
        host = self.host_of_token(self.token_of(headers))
        if (
            host is None
            or headers.get(SERVER_ID_HEADER, b"").decode("latin-1") != host.server_id
            or headers.get(INSTALLATION_HEADER, b"").decode("latin-1") != host.installation_id
            or headers.get(VERSION_HEADER, b"").decode("latin-1") != PROTOCOL_VERSION
        ):
            return None
        return host

    @classmethod
    def envelope(
        cls, link: HostLink, stream: Stream, event: dict[str, Any], seq: int | None
    ) -> str:
        """A client envelope as Codex's host parses it (`cursor` is the log position)."""
        link.counter += 1
        body: dict[str, Any] = {
            **event,
            "client_id": stream.client_id,
            "stream_id": stream.stream_id,
            "cursor": str(link.counter),
        }
        if seq is not None:
            body["seq_id"] = seq
        return json.dumps(body, separators=(",", ":"))

    async def to_host(self, link: HostLink, stream: Stream, message: dict[str, Any]) -> None:
        """Hands one controller message to the host (whole, or in Codex's chunks)."""
        raw = json.dumps(message, separators=(",", ":")).encode("utf-8")
        seq = stream.next_seq
        stream.next_seq += 1
        if len(raw) <= SEGMENT_TARGET:
            events: list[dict[str, Any]] = [{"type": "client_message", "message": message}]
        else:
            events = [
                {
                    "type": "client_message_chunk",
                    "segment_id": index,
                    "segment_count": count,
                    "message_size_bytes": size,
                    "message_chunk_base64": part,
                }
                for index, count, size, part in chunks_of(raw)
            ]
        now = self.clock()
        for event in events:
            text = self.envelope(link, stream, event, seq)
            link.log.append((link.counter, text, now))
            link.log_bytes += len(text)
            await self.push(link, text)
        while link.log and (
            len(link.log) > LOG_MAX
            or link.log_bytes > LOG_BYTES_MAX
            or link.log[0][2] < now - LOG_AGE_S
        ):
            link.log_bytes -= len(link.log.popleft()[1])

    async def push(self, link: HostLink, text: str) -> None:
        """Writes to the host when it is linked; a failed write is a lost link."""
        ws = link.ws
        if ws is None or not link.live() or self.clock() >= link.deadline:
            return
        try:
            await ws.send_text(text)
        except (OSError, ConnectionError):
            if link.ws is ws:
                await self.drop_ws(link)

    async def drop_ws(self, link: HostLink) -> None:
        """The host's WebSocket is gone: controllers attached through it are told to retry."""
        ws, link.ws = link.ws, None
        if ws is not None:
            await ws.close(CLOSE_GOING_AWAY)
        if link.ws is not None:
            return
        for stream in list(link.streams.values()):
            await self.detach(link, stream, close=CLOSE_RETRY)

    async def end_link(self, link: HostLink, code: int) -> None:
        """Ends every stream of the link and closes the host's WebSocket."""
        for stream in list(link.streams.values()):
            await self.end_stream(link, stream, code)
        ws, link.ws = link.ws, None
        if ws is not None:
            await ws.close(code)

    async def serve_host(
        self, host: Host, ws: WsConn, cursor: str | None, auth: tuple[str, float]
    ) -> None:
        """Carries the host's `/server` WebSocket until it ends.

        A second connection for the same host replaces the first (the old one may be half-open).
        A valid `x-codex-subscribe-cursor` replays the client messages the host did not see.
        """
        generation, deadline = auth
        if (
            host.token_hash != generation
            or self.clock() >= deadline
            or (self.hosts or {}).get(host.server_id) is not host
        ):
            await ws.close(CLOSE_POLICY, "host authorization expired")
            return
        link = self.links.get(host.server_id)
        if link is None or link.host is not host:
            link = self.links[host.server_id] = HostLink(host)
        old, link.ws = link.ws, ws
        link.generation, link.deadline = generation, deadline
        link.connected_at = self.clock()
        if old is not None:
            await old.close(CLOSE_GOING_AWAY, "replaced")
        host.last_seen = self.clock()
        if cursor is not None and cursor.isdigit() and len(cursor) <= 18:  # noqa: PLR2004
            seen = int(cursor)
            for number, text, _ in list(link.log):
                if number > seen:
                    await self.push(link, text)
        try:
            await self.read_host(link, ws)
        finally:
            if link.ws is ws:
                await self.drop_ws(link)

    async def read_host(self, link: HostLink, ws: WsConn) -> None:
        """Reads the host's envelopes; any protocol error or silence ends the link."""
        while link.ws is ws and not ws.closed:
            remaining = link.deadline - self.clock()
            wait = min(self.host_idle, remaining)
            if remaining <= 0 or not link.live():
                await ws.close(CLOSE_POLICY, "token expired")
                return
            try:
                got = await asyncio.wait_for(ws.recv(), wait)
            except TimeoutError:
                await ws.close(CLOSE_POLICY if self.clock() >= link.deadline else CLOSE_GOING_AWAY)
                return
            except WsError as err:
                await ws.close(err.code)
                return
            if link.ws is not ws or not link.live() or self.clock() >= link.deadline:
                await ws.close(CLOSE_POLICY, "host authorization expired")
                return
            if got is None:
                break
            opcode, payload = got
            if opcode == OP_CLOSE:
                await ws.close(CLOSE_NORMAL)
                return
            if opcode != OP_TEXT or not await self.on_envelope(link, payload):
                await ws.close(CLOSE_UNSUPPORTED if opcode != OP_TEXT else CLOSE_PROTOCOL)
                return

    @classmethod
    def parse_envelope(cls, payload: bytes) -> dict[str, Any] | None:
        """The host's envelope when it is well formed (ids, type, `seq_id`); else None."""
        try:
            envelope = json.loads(payload.decode("utf-8"))
        except (ValueError, RecursionError):
            return None
        if not isinstance(envelope, dict) or not is_id(envelope.get("client_id")):
            return None
        kind = envelope.get("type")
        if kind == KIND_PONG:
            return envelope
        if kind not in (KIND_MESSAGE, KIND_CHUNK, KIND_ACK):
            return None
        if not is_id(envelope.get("stream_id")) or not is_seq(envelope.get("seq_id")):
            return None
        return envelope

    async def on_envelope(self, link: HostLink, payload: bytes) -> bool:
        """One server envelope from the host; False for one that must end the link."""
        envelope = self.parse_envelope(payload)
        if envelope is None:
            return False
        stream = link.streams.get((envelope["client_id"], str(envelope.get("stream_id"))))
        if stream is not None and envelope["type"] in (KIND_MESSAGE, KIND_CHUNK):
            await self.take(link, stream, envelope)
        return True  # a pong, an ack, or a stream we ended needs no answer

    async def take(self, link: HostLink, stream: Stream, envelope: dict[str, Any]) -> None:
        """Delivers one server message to the stream's client and acks it to the host.

        A `seq_id` already taken is acked and dropped (a replay after the host reconnected); a
        damaged chunk or message ends the stream.
        """
        seq = envelope["seq_id"]
        if seq > stream.seen_seq:
            try:
                text = self.text_of(stream, envelope)
            except DamagedError:
                await self.end_stream(link, stream, CLOSE_PROTOCOL)
                return
            if text is None:
                return  # a chunk, more to come
            stream.seen_seq = seq
            self.learn_initialize(stream, text)
            await self.deliver(link, stream, text)
        await self.ack(link, stream, seq, None)

    def text_of(self, stream: Stream, envelope: dict[str, Any]) -> str | None:
        """The JSON text of a server message; None while chunks are pending.

        Raises:
            DamagedError: When the message or a chunk is not valid.
        """
        if envelope["type"] == KIND_MESSAGE:
            message = envelope.get("message")
            if not isinstance(message, dict):
                raise DamagedError
            return json.dumps(message, separators=(",", ":"))
        return self.chunk_text(stream, envelope)

    def chunk_text(self, stream: Stream, envelope: dict[str, Any]) -> str | None:
        """The message a chunk completes, or None while more are to come."""
        segment, count, size, part = self.chunk_fields(envelope)
        assembly = stream.assembly
        if assembly is None or assembly.seq_id != envelope["seq_id"]:
            assembly = stream.assembly = Assembly(envelope["seq_id"], count, size)
        if (assembly.count, assembly.size) != (count, size) or segment > assembly.next_id:
            raise DamagedError
        if segment < assembly.next_id:
            return None  # a segment already taken (a replay)
        try:
            assembly.raw += base64.b64decode(part, validate=True)
        except (binascii.Error, ValueError) as err:
            raise DamagedError from err
        assembly.next_id += 1
        if len(assembly.raw) > size:
            raise DamagedError
        if assembly.next_id < count:
            return None
        stream.assembly = None
        if len(assembly.raw) != size:
            raise DamagedError
        try:
            return json.dumps(json.loads(bytes(assembly.raw)), separators=(",", ":"))
        except ValueError as err:
            raise DamagedError from err

    @classmethod
    def chunk_fields(cls, envelope: dict[str, Any]) -> tuple[int, int, int, str]:
        """The checked fields of a chunk: (segment_id, segment_count, message_size_bytes, data)."""
        segment, count = envelope.get("segment_id"), envelope.get("segment_count")
        size, part = envelope.get("message_size_bytes"), envelope.get("message_chunk_base64")
        if not (
            is_seq(segment)
            and is_seq(count)
            and is_seq(size)
            and 0 < count <= SEGMENT_COUNT_MAX
            and 0 < size <= HOST_MESSAGE_MAX
            and segment < count
            and isinstance(part, str)
            and 0 < len(part) <= SEGMENT_MAX
        ):
            raise DamagedError
        return segment, count, size, part

    @classmethod
    def learn_initialize(cls, stream: Stream, text: str) -> None:
        """Keeps the host's answer to the stream's `initialize` so a reconnect can be answered."""
        if stream.initialized or stream.init_id is None:
            return
        try:
            message = json.loads(text)
        except ValueError:
            return
        if (
            isinstance(message, dict)
            and message.get(KEY_ID) == stream.init_id
            and KEY_RESULT in message
        ):
            stream.initialized = True
            stream.init_result = message["result"]

    async def ack(self, link: HostLink, stream: Stream, seq: int, segment: int | None) -> None:
        """Tells the host the primary has this envelope, so it can drop it from its buffer."""
        event: dict[str, Any] = {"type": "ack"}
        if segment is not None:
            event["segment_id"] = segment
        body = {
            **event,
            "client_id": stream.client_id,
            "stream_id": stream.stream_id,
            "seq_id": seq,
        }
        await self.push(link, json.dumps(body, separators=(",", ":")))

    # -- the controller bridge -------------------------------------------------------------------------

    def choose(self, user: str, resume_hash: str | None = None) -> tuple[str, Host | None]:
        """Where a controller's attach goes: ("host", host), ("none", None) or ("down", host).

        A controller with a matching resume credential returns to its own host and is refused while the host
        is down, not served on another machine behind their back. Otherwise the account's paired
        host that is linked is the first choice (the most recently linked one).
        """
        hosts = self.load()
        if hosts is None:
            return DOWN, None
        for link in self.links.values():
            if link.host.user == user and any(
                s.user == user and s.detached and s.resume_hash == resume_hash
                for s in link.streams.values()
            ):
                return (HOST if link.live() else DOWN), link.host
        if resume_hash is not None:
            return DOWN, None
        linked = [
            link
            for link in self.links.values()
            if link.live() and link.host.user == user and link.host.paired
        ]
        if not linked:
            return NONE, None
        return HOST, max(linked, key=lambda link: link.connected_at).host

    def stream_for(self, link: HostLink, user: str, resume_hash: str | None) -> Stream | None:
        """The user's dropped stream to resume, else a new one; None when they have too many."""
        for stream in link.streams.values():
            if stream.user == user and stream.detached and stream.resume_hash == resume_hash:
                if stream.timer is not None:
                    stream.timer.cancel()
                    stream.timer = None
                stream.detached = False
                return stream
        if resume_hash is not None:
            return None
        mine = sum(1 for s in link.streams.values() if s.user == user)
        if mine >= STREAMS_PER_HOST_USER_MAX:
            return None
        stream = Stream(user, "cl_" + uuid.uuid4().hex, str(uuid.uuid4()))
        link.streams[(stream.client_id, stream.stream_id)] = stream
        return stream

    async def serve_controller(self, link: HostLink, stream: Stream, ws: WsConn) -> None:
        """Bridges the stream reserved for this controller's upgrade."""
        await self.flush(link, stream)
        await self.read_controller(link, stream, ws)

    async def after_controller(self, link: HostLink, stream: Stream, ws: WsConn) -> None:
        """What becomes of a stream whose client's connection ended.

        A close frame from the client ends the stream; a connection that just went away, or one the
        primary closed, keeps it for a reconnect.
        """
        if stream.ws is not ws:
            return  # already detached or ended elsewhere
        stream.ws = None
        if link.streams.get((stream.client_id, stream.stream_id)) is not stream:
            return
        if stream.server_closed or not ws.graceful:
            await self.detach(link, stream)
        else:
            await self.end_stream(link, stream, CLOSE_NORMAL)

    async def read_controller(self, link: HostLink, stream: Stream, ws: WsConn) -> None:
        """Reads the client's frames; a close frame from the client ends the stream for good."""
        while not ws.closed and stream.ws is ws:
            try:
                got = await ws.recv()
            except WsError as err:
                await ws.close(err.code)
                return
            if got is None:
                return  # dropped without a close: the stream stays for a reconnect
            opcode, payload = got
            if opcode == OP_CLOSE:
                ws.graceful = not stream.server_closed
                await ws.close(CLOSE_NORMAL)
                return
            if opcode != OP_TEXT:
                await ws.close(CLOSE_UNSUPPORTED)
                return
            if not link.live():
                await ws.close(CLOSE_RETRY)
                return
            await self.from_controller(link, stream, payload.decode("utf-8", "replace"))

    @classmethod
    def error_of(cls, mid: Any, code: int, text: str) -> str:  # noqa: ANN401
        """A JSON-RPC error answer."""
        return json.dumps({"id": mid, "error": {"code": code, "message": text}})

    async def from_controller(self, link: HostLink, stream: Stream, text: str) -> None:
        """One client message: answered here, or turned into the host's envelope."""
        try:
            message = json.loads(text)
        except ValueError:
            await self.deliver(link, stream, self.error_of(None, PARSE_ERROR, "Parse error"))
            return
        if not isinstance(message, dict):
            await self.deliver(
                link, stream, self.error_of(None, INVALID_REQUEST, "Invalid request")
            )
            return
        if await self.answered_here(link, stream, message):
            return
        if message.get("method") == METHOD_INITIALIZE and KEY_ID in message:
            stream.init_id = message[KEY_ID]
        await self.to_host(link, stream, message)

    async def answered_here(self, link: HostLink, stream: Stream, message: dict[str, Any]) -> bool:
        """True when the primary dealt with the message itself and the host must not see it.

        A repeated `initialize` on an initialized stream (a reconnecting client) is answered from
        the host's first answer and the `initialized` that follows is dropped, so the host sees one
        connection. A message before `initialize` is answered "not initialized".
        """
        method, has_id = message.get("method"), KEY_ID in message
        if method == METHOD_INITIALIZE and has_id and stream.initialized:
            stream.skip_initialized = True
            reply = {KEY_ID: message[KEY_ID], KEY_RESULT: stream.init_result}
            await self.deliver(link, stream, json.dumps(reply))
            return True
        if method == METHOD_INITIALIZED and stream.skip_initialized:
            stream.skip_initialized = False
            return True
        if (method == METHOD_INITIALIZE and has_id) or stream.initialized:
            return False
        if has_id:
            text = self.error_of(message[KEY_ID], NOT_INITIALIZED, "Not initialized")
            await self.deliver(link, stream, text)
        return True

    async def deliver(self, link: HostLink, stream: Stream, text: str) -> None:
        """Sends to the client now, or queues for it while it is away (bounded)."""
        ws = stream.ws
        if ws is not None and not ws.closed:
            try:
                await ws.send_text(text)
                return
            except (OSError, ConnectionError):
                await self.detach(link, stream)
        size = len(text.encode("utf-8"))
        if len(stream.queue) >= QUEUE_MESSAGES_MAX or stream.queued_bytes + size > QUEUE_BYTES_MAX:
            await self.end_stream(link, stream, CLOSE_POLICY)
            return
        stream.queue.append(text)
        stream.queued_bytes += size

    async def flush(self, link: HostLink, stream: Stream) -> None:
        """Sends what queued while the client was away, in order."""
        while stream.queue and stream.ws is not None:
            text = stream.queue.popleft()
            stream.queued_bytes -= len(text.encode("utf-8"))
            await self.deliver(link, stream, text)

    async def detach(self, link: HostLink, stream: Stream, close: int | None = None) -> None:
        """Keeps a stream whose client is gone for a reconnect, within Codex's idle window."""
        ws, stream.ws = stream.ws, None
        if ws is not None and close is not None:
            stream.server_closed = True
            await ws.close(close)
        if link.streams.get((stream.client_id, stream.stream_id)) is not stream:
            return
        stream.detached = True
        if stream.timer is not None:
            stream.timer.cancel()
        loop = asyncio.get_running_loop()
        stream.timer = loop.call_later(
            self.detach_window, lambda: asyncio.ensure_future(self.expire(link, stream))
        )

    async def expire(self, link: HostLink, stream: Stream) -> None:
        """A stream nobody came back to is closed, and the host told."""
        if stream.detached:
            await self.end_stream(link, stream, CLOSE_GOING_AWAY)

    async def end_stream(self, link: HostLink, stream: Stream, code: int) -> None:
        """Ends a stream: the client is closed, the host is told, nothing is kept."""
        if link.streams.pop((stream.client_id, stream.stream_id), None) is None:
            return
        if stream.timer is not None:
            stream.timer.cancel()
            stream.timer = None
        ws, stream.ws = stream.ws, None
        stream.queue.clear()
        stream.queued_bytes = 0
        if ws is not None:
            stream.server_closed = True
            await ws.close(code)
        await self.push(link, self.envelope(link, stream, {"type": "client_closed"}, None))
