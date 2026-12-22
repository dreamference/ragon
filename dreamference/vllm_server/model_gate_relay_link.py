# ruff: noqa: PLR2004 - envelope types, header names and statuses are the protocol's literals
"""The relay's WSS link on the primary: a host's `/server` socket and its envelope streams.

specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.4 (row RS3), rel11-r-control plan row 4. A host
enrolled through `model_gate_relay.RelayHosts` opens `wss://<primary>/backend-api/wham/remote/
control/server` with the headers of Codex's `remote_control/websocket.rs` (`x-codex-server-id`,
`x-codex-name`, `x-codex-protocol-version: 3`, its token, `x-codex-installation-id`, optionally
`x-codex-host-device-kind` and `x-codex-subscribe-cursor`). Over it the primary sends client
envelopes (`client_message`, `client_message_chunk`, `ack`, `ping`, `client_closed`) and receives
server envelopes (`server_message`, `server_message_chunk`, `pong`), per `(client_id, stream_id)`
with the host's `seq_id`s (`remote_control/protocol.rs`, `segment.rs`, `client_tracker.rs`).

Each controller stream is an `EnvelopeLink`, a `Link` of `model_gate_router.py` (send, recv,
close of parsed JSON-RPC messages), so a relayed host is one more upstream kind. The socket itself
is any object with the same three methods (the router's `WsLink`, server side, answers WebSocket
pings). Stdlib only, staged beside the gate's service; nothing imports it yet (wiring: row 5).

The rules (each one fails closed):

- The handshake names a host by server id; an unknown one answers 404 `Remote app server not
  found` (Codex enrols again), a wrong or expired token 401 (Codex refreshes), another protocol
  version 400.
- A stream opens only for the host's own account with the S23 decision `drive`, only while the
  host is linked, and with a client id the host's environment has paired (or a fresh one).
- A host addresses only its own streams. Server envelopes are acked once they are kept for the
  controller; a replayed one (seq at or below the last kept) is acked again and dropped.
- Every client message carries a cursor. A host that comes back with a cursor gets the messages
  after it again; one that comes back without (a new process) or with a cursor older than what
  is kept has lost its clients, so their streams close.
- Revoking a client or dropping a host closes its streams (`client_closed` to the host; one owed
  to a host whose socket is down is sent after the replay when it comes back, and a closed
  stream's logged messages are never replayed). A stream
  the host answers `pong unknown` for is closed. A controller that went away (`detach`) gets its
  stream back within `DETACHED_S`; after that the host is told `client_closed`.
- Streams per host, queued messages per stream, the replay log and message sizes are bounded.
"""

import asyncio
import base64
import binascii
import collections
import contextlib
import json
import secrets
import time
from collections.abc import Callable
from dataclasses import dataclass, field
from typing import Any, Final, Protocol

PROTOCOL_VERSION: Final[str] = "3"
NOT_FOUND: Final[str] = "Remote app server not found"
DRIVE: Final[str] = "drive"
SEGMENT_MAX_BYTES: Final[int] = 150 * 1024
SEGMENT_RAW_BYTES: Final[int] = 96 * 1024
SEGMENT_COUNT_MAX: Final[int] = 1024
MAX_MESSAGE: Final[int] = 16 * 1024 * 1024
MAX_STREAMS_PER_HOST: Final[int] = 256
MAX_QUEUED: Final[int] = 4096
MAX_LOG: Final[int] = 1024
MAX_LOG_BYTES: Final[int] = 8 * 1024 * 1024
MAX_HOST_BYTES: Final[int] = 128 * 1024 * 1024
DETACHED_S: Final[float] = 300.0
HOST_GRACE_S: Final[float] = 300.0
KEEPALIVE_S: Final[float] = 60.0


class Socket(Protocol):
    """A host's upgraded socket carrying JSON objects (the router's `WsLink` is one)."""

    async def send(self, message: dict[str, Any]) -> None:
        """Sends one object; raises ConnectionError when the socket is gone."""

    async def recv(self) -> dict[str, Any] | None:
        """The next object, None at a close; raises ValueError for a bad frame."""

    async def close(self) -> None:
        """Closes the socket; safe to call twice."""


class Host(Protocol):
    """What the link needs of `model_gate_relay.RelayHost`."""

    server_id: str
    paired_only: bool
    environment_id: str
    owner: str


class Hosts(Protocol):
    """What the link needs of `model_gate_relay.RelayHosts`."""

    revoke_listeners: list[Callable[[str, str], None]]
    gone_listeners: list[Callable[[str], None]]

    def host_for_token(self, token: str, server_id: str, installation_id: str) -> Any:  # noqa: ANN401
        """The host if the token is its live one."""

    def paired_desktop(self, owner: str, credential: str) -> tuple[Host, str] | None:
        """Resolve a signed-in device's credential to its desktop and client id."""
        ...

    def owner_of(self, server_id: str) -> str | None:
        """The owning account's stable id."""

    def client_allowed(self, environment_id: str, client_id: str) -> bool:
        """True while a client stays paired."""

    def touch(self, server_id: str, *, connected: bool, device_kind: str | None = None) -> None:
        """Records the link state."""


@dataclass
class Stream:
    """One controller stream on a host, kept across host reconnects."""

    server_id: str
    environment_id: str
    client_id: str
    stream_id: str
    queue: "asyncio.Queue[tuple[dict[str, Any], int] | None]" = field(default_factory=asyncio.Queue)
    queued_bytes: int = 0
    next_seq: int = 1
    kept_seq: int = 0
    assembly: dict[str, Any] | None = None
    detached_at: float | None = None
    closed: bool = False


class EnvelopeLink:
    """A controller's `Link` to a relayed host: JSON-RPC messages in, the host's answers out."""

    def __init__(self, hub: "RelayHub", stream: Stream) -> None:
        """Wraps one stream of the hub."""
        self.hub = hub
        self.stream = stream

    async def send(self, message: dict[str, Any]) -> None:
        """Sends one message to the host; raises ConnectionError when the stream is closed."""
        await self.hub.to_host(self.stream, message)

    async def recv(self) -> dict[str, Any] | None:
        """The host's next message for this stream; None once the stream closed."""
        item = await self.stream.queue.get()
        if item is None:
            self.stream.queue.put_nowait(None)
            return None
        self.stream.queued_bytes -= item[1]
        return item[0]

    async def close(self) -> None:
        """Ends the stream; the host is told `client_closed`. Safe to call twice."""
        await self.hub.close_stream(self.stream, tell_host=True)

    def detach(self) -> None:
        """The controller went away without closing: keep the stream for `DETACHED_S`."""
        self.stream.detached_at = self.hub.now()


class RelayHub:
    """The live host sockets, their streams and the replay log."""

    def __init__(self, hosts: Hosts, *, now: Callable[[], float] = time.monotonic) -> None:
        """Listens to the registry's revocations and dropped hosts.

        Args:
            hosts: The registry (`model_gate_relay.RelayHosts`).
            now: A monotonic clock in seconds (the tests pass their own).
        """
        self.hosts = hosts
        self.now = now
        self.sockets: dict[str, Socket] = {}
        self.down_since: dict[str, float] = {}
        self.streams: dict[str, dict[tuple[str, str], Stream]] = {}
        self.log: dict[str, collections.deque[tuple[int, int, list[dict[str, Any]]]]] = {}
        self.owed: dict[str, list[dict[str, Any]]] = {}
        self.next_cursor: dict[str, int] = {}
        self.observers: list[Callable[[str, Stream, dict[str, Any]], None]] = []
        self.pending: set[asyncio.Task[Any]] = set()
        self.locks: dict[str, asyncio.Lock] = {}
        hosts.revoke_listeners.append(self.on_revoke)
        hosts.gone_listeners.append(self.on_gone)

    # -- the host side ---------------------------------------------------------------------------

    def handshake(self, headers: list[tuple[bytes, bytes]]) -> tuple[int, dict[str, Any], Any]:
        """Checks a host's upgrade request.

        Args:
            headers: The parsed headers, names lowercased.

        Returns:
            tuple[int, dict[str, Any], Any]: 101 with the host, or a refusal's status and body.
        """
        values = {name: value.decode("latin-1").strip() for name, value in headers}
        server_id = values.get(b"x-codex-server-id", "")
        installation = values.get(b"x-codex-installation-id", "")
        scheme, _, token = values.get(b"authorization", "").partition(" ")
        if not server_id or not installation or scheme.lower() != "bearer" or not token.strip():
            return 401, {"detail": "Unauthorized"}, None
        if values.get(b"x-codex-protocol-version") != PROTOCOL_VERSION:
            return 400, {"detail": f"protocol version {PROTOCOL_VERSION} only"}, None
        if self.hosts.owner_of(server_id) is None:
            return 404, {"detail": NOT_FOUND}, None
        host = self.hosts.host_for_token(token.strip(), server_id, installation)
        if host is None:
            return 401, {"detail": "Unauthorized"}, None
        return 101, {}, host

    async def serve_host(
        self, host: Host, socket: Socket, headers: list[tuple[bytes, bytes]]
    ) -> None:
        """Carries one host socket until it closes (a newer socket of the host replaces it).

        Args:
            host: The host `handshake` accepted.
            socket: The upgraded socket.
            headers: The upgrade's headers (device kind, subscribe cursor).
        """
        values = {name: value.decode("latin-1").strip() for name, value in headers}
        server_id = host.server_id
        try:
            # Under the host's lock: no new message reaches the socket ahead of the replay.
            async with self.lock(server_id):
                old = self.sockets.get(server_id)
                self.sockets[server_id] = socket
                self.down_since.pop(server_id, None)
                if old is not None:
                    await old.close()
                kind = values.get(b"x-codex-host-device-kind") or None
                self.hosts.touch(server_id, connected=True, device_kind=kind)
                await self.replay(server_id, socket, values.get(b"x-codex-subscribe-cursor"))
                owed = self.owed.get(server_id, [])
                while owed:  # an envelope stays owed until it was sent
                    await socket.send(owed[0])
                    owed.pop(0)
            while True:
                try:
                    envelope = await socket.recv()
                except ValueError:
                    break
                if envelope is None:
                    break
                await self.from_host(server_id, socket, envelope)
        except ConnectionError:
            pass
        finally:
            if self.sockets.get(server_id) is socket:
                self.disconnect(host)
            await socket.close()

    def disconnect(self, host: Host) -> None:
        """Record a lost host link. Managed desktop streams end with that link."""
        server_id = host.server_id
        del self.sockets[server_id]
        self.down_since[server_id] = self.now()
        self.hosts.touch(server_id, connected=False)
        if host.paired_only:
            for stream in list(self.streams.get(server_id, {}).values()):
                self.end(stream)
            self.log.pop(server_id, None)

    async def replay(self, server_id: str, socket: Socket, cursor: str | None) -> None:
        """Sends the logged client messages after the host's cursor, or closes lost streams."""
        log = self.log.setdefault(server_id, collections.deque())
        position = int(cursor) if cursor is not None and cursor.isdigit() else None
        if position is None or (log and position < log[0][0] - 1):
            # A new process, or one older than what is kept: its clients are gone.
            log.clear()
            self.owed.pop(server_id, None)
            for stream in list(self.streams.get(server_id, {}).values()):
                await self.close_stream(stream, tell_host=False)
            return
        while log and log[0][0] <= position:
            log.popleft()
        open_streams = self.streams.get(server_id, {})
        for _, _, envelopes in list(log):
            for envelope in envelopes:
                # A stream closed meanwhile (revoked, closed) never gets its messages run.
                if (envelope["client_id"], envelope["stream_id"]) in open_streams:
                    await socket.send(envelope)

    async def from_host(self, server_id: str, socket: Socket, envelope: dict[str, Any]) -> None:
        """Handles one server envelope; anything malformed or foreign is dropped."""
        client_id, stream_id = envelope.get("client_id"), envelope.get("stream_id")
        seq = envelope.get("seq_id")
        if not isinstance(client_id, str) or not isinstance(stream_id, str):
            return
        if not isinstance(seq, int) or isinstance(seq, bool) or seq < 0:
            return
        key = (client_id, stream_id)
        stream = self.streams.get(server_id, {}).get(key)
        kind = envelope.get("type")
        if kind == "pong":
            # A host that lost the client answers from a fresh seq counter: act on the status.
            await self.ack(socket, key, seq, None)
            if stream is not None and envelope.get("status") == "unknown":
                await self.close_stream(stream, tell_host=False)
            elif stream is not None:
                stream.kept_seq = max(stream.kept_seq, seq)
            return
        if stream is None or stream.closed or seq <= stream.kept_seq:
            await self.ack(socket, key, seq, envelope.get("segment_id"))
            return
        if kind == "server_message":
            message = envelope.get("message")
            if isinstance(message, dict):
                stream.kept_seq = seq
                await self.ack(socket, key, seq, None)
                await self.keep(stream, message, len(json.dumps(message)))
            return
        if kind == "server_message_chunk":
            await self.chunk(stream, socket, envelope, seq)

    async def chunk(
        self, stream: Stream, socket: Socket, envelope: dict[str, Any], seq: int
    ) -> None:
        """Adds one chunk; the whole message is kept once its last chunk arrived."""
        segment, count, size = (
            envelope.get("segment_id"),
            envelope.get("segment_count"),
            envelope.get("message_size_bytes"),
        )
        text = envelope.get("message_chunk_base64")
        if not (
            isinstance(segment, int)
            and isinstance(count, int)
            and isinstance(size, int)
            and isinstance(text, str)
        ):
            return
        part = stream.assembly
        if part is None or part["seq"] != seq:
            part = {"seq": seq, "count": count, "size": size, "raw": b"", "next": 0}
            stream.assembly = part
        if segment < part["next"]:
            await self.ack(socket, (stream.client_id, stream.stream_id), seq, segment)
            return
        valid = 0 < count <= SEGMENT_COUNT_MAX and 0 < size <= MAX_MESSAGE
        if not valid or (count, size) != (part["count"], part["size"]) or segment != part["next"]:
            stream.assembly = None
            await self.close_stream(stream, tell_host=True)
            return
        try:
            part["raw"] += base64.b64decode(text, validate=True)
        except (binascii.Error, ValueError):
            part["raw"] = None
        if (
            part["raw"] is None
            or len(part["raw"]) > size
            or self.held(stream.server_id) > MAX_HOST_BYTES
        ):
            stream.assembly = None
            await self.close_stream(stream, tell_host=True)
            return
        part["next"] = segment + 1
        await self.ack(socket, (stream.client_id, stream.stream_id), seq, segment)
        if part["next"] < count:
            return
        stream.assembly = None
        stream.kept_seq = seq
        try:
            message = json.loads(part["raw"])
        except (ValueError, RecursionError):
            message = None
        if not isinstance(message, dict) or len(part["raw"]) != size:
            await self.close_stream(stream, tell_host=True)
            return
        await self.keep(stream, message, size)

    async def keep(self, stream: Stream, message: dict[str, Any], size: int) -> None:
        """Queues one message for the controller (a stream that falls this far behind closes)."""
        if (
            stream.queue.qsize() >= MAX_QUEUED
            or self.held(stream.server_id) + size > MAX_HOST_BYTES
        ):
            await self.close_stream(stream, tell_host=True)
            return
        stream.queued_bytes += size
        stream.queue.put_nowait((message, size))
        for observer in self.observers:
            observer(stream.server_id, stream, message)

    def held(self, server_id: str) -> int:
        """Bytes a host's streams hold: queued for controllers and half-assembled."""
        total = 0
        for stream in self.streams.get(server_id, {}).values():
            total += stream.queued_bytes
            if stream.assembly is not None and stream.assembly["raw"] is not None:
                total += len(stream.assembly["raw"])
        return total

    async def ack(self, socket: Socket, key: tuple[str, str], seq: int, segment: object) -> None:
        """Acks the host's envelopes of a stream up to `seq` (and `segment` within it)."""
        envelope: dict[str, Any] = {
            "type": "ack",
            "client_id": key[0],
            "stream_id": key[1],
            "seq_id": seq,
        }
        if isinstance(segment, int) and not isinstance(segment, bool):
            envelope["segment_id"] = segment
        await socket.send(envelope)

    # -- the controller side ---------------------------------------------------------------------

    def open_stream(
        self,
        host: Host,
        account: str,
        access: str,
        client_id: str | None = None,
        *,
        desktop_credential: str | None = None,
    ) -> EnvelopeLink:
        """A new stream to a linked host for its own account (S23 `drive` only).

        Args:
            host: The host (`RelayHosts.hosts[server_id]` or `linked_host`).
            account: The controller's stable account id.
            access: Row 1's `ControlAccess.decide` result for this connection.
            client_id: A paired client's id, or None for a fresh one.
            desktop_credential: The device's claim credential for a paired-only desktop.

        Returns:
            EnvelopeLink: The stream's link.

        Raises:
            PermissionError: Not the owner, not `drive`, or a client the host has not paired.
            ConnectionError: The host is not linked, or has too many streams.
        """
        if access != DRIVE or self.hosts.owner_of(host.server_id) != account:
            raise PermissionError("only the host's own account drives it")
        if host.paired_only:
            grant = (
                self.hosts.paired_desktop(account, desktop_credential)
                if desktop_credential
                else None
            )
            if grant is None or grant[0].server_id != host.server_id:
                raise PermissionError("this desktop requires a paired device credential")
            client_id = grant[1]
        if client_id is not None and not self.hosts.client_allowed(host.environment_id, client_id):
            raise PermissionError("client is not paired with this host")
        if host.server_id not in self.sockets:
            raise ConnectionError("host is not linked")
        streams = self.streams.setdefault(host.server_id, {})
        if len(streams) >= MAX_STREAMS_PER_HOST:
            raise ConnectionError("too many streams on this host")
        stream = Stream(
            server_id=host.server_id,
            environment_id=host.environment_id,
            client_id=client_id or "ctl_" + secrets.token_hex(12),
            stream_id=secrets.token_hex(16),
        )
        streams[(stream.client_id, stream.stream_id)] = stream
        return EnvelopeLink(self, stream)

    def reattach(self, server_id: str, account: str, stream_id: str) -> EnvelopeLink | None:
        """A detached stream of the account's host, back to its controller; else None."""
        if self.hosts.owner_of(server_id) != account:
            return None
        for stream in self.streams.get(server_id, {}).values():
            if stream.stream_id == stream_id and not stream.closed:
                stream.detached_at = None
                return EnvelopeLink(self, stream)
        return None

    async def to_host(self, stream: Stream, message: dict[str, Any]) -> None:
        """Logs one message under a new cursor and sends it if the host is linked.

        The host's lock keeps seq ids, the log and the chunks of one message in order on the wire.
        """
        async with self.lock(stream.server_id):
            await self.send_logged(stream, message)

    async def send_logged(self, stream: Stream, message: dict[str, Any]) -> None:
        """`to_host` under the lock; a socket that breaks midway leaves the message to replay."""
        if stream.closed:
            raise ConnectionError("stream closed")
        raw = json.dumps(message, separators=(",", ":")).encode()
        if len(raw) > MAX_MESSAGE:
            raise ConnectionError("message too large")
        cursor = self.next_cursor.get(stream.server_id, 0) + 1
        self.next_cursor[stream.server_id] = cursor
        base = {
            "client_id": stream.client_id,
            "stream_id": stream.stream_id,
            "seq_id": stream.next_seq,
            "cursor": str(cursor),
        }
        stream.next_seq += 1
        envelopes = [{"type": "client_message", "message": message, **base}]
        if len(json.dumps(envelopes[0]).encode()) > SEGMENT_MAX_BYTES:
            pieces = [raw[i : i + SEGMENT_RAW_BYTES] for i in range(0, len(raw), SEGMENT_RAW_BYTES)]
            envelopes = [
                {
                    "type": "client_message_chunk",
                    "segment_id": index,
                    "segment_count": len(pieces),
                    "message_size_bytes": len(raw),
                    "message_chunk_base64": base64.b64encode(piece).decode(),
                    **base,
                }
                for index, piece in enumerate(pieces)
            ]
        self.remember(stream.server_id, cursor, len(raw), envelopes)
        socket = self.sockets.get(stream.server_id)
        if socket is not None:
            with contextlib.suppress(ConnectionError):
                for envelope in envelopes:
                    await socket.send(envelope)

    def remember(
        self, server_id: str, cursor: int, size: int, envelopes: list[dict[str, Any]]
    ) -> None:
        """Keeps a message for replay; the oldest go first when the log is full."""
        log = self.log.setdefault(server_id, collections.deque())
        log.append((cursor, size, envelopes))
        while len(log) > MAX_LOG or sum(entry[1] for entry in log) > MAX_LOG_BYTES:
            log.popleft()

    def end(self, stream: Stream) -> bool:
        """Marks a stream closed at once (its controller reads None); False if it already was."""
        if stream.closed:
            return False
        stream.closed = True
        self.streams.get(stream.server_id, {}).pop((stream.client_id, stream.stream_id), None)
        stream.queue.put_nowait(None)
        return True

    async def close_stream(self, stream: Stream, *, tell_host: bool) -> None:
        """Ends a stream; the host is told `client_closed` when it may still know it."""
        if not self.end(stream):
            return
        if tell_host:
            await self.tell_closed(stream)

    async def tell_closed(self, stream: Stream) -> None:
        """Sends `client_closed` for a stream (after its last message), or owes it to a host that is down."""
        async with self.lock(stream.server_id):
            envelope = {
                "type": "client_closed",
                "client_id": stream.client_id,
                "stream_id": stream.stream_id,
            }
            socket = self.sockets.get(stream.server_id)
            if socket is None:
                # Sent after the replay when the host comes back (`forget` drops it with the
                # host); bounded by the host's streams, which only open while it is linked.
                self.owed.setdefault(stream.server_id, []).append(envelope)
                return
            with contextlib.suppress(ConnectionError):
                await socket.send(envelope)

    # -- upkeep ----------------------------------------------------------------------------------

    async def keepalive(self) -> None:
        """One round: expiries, then a ping per stream (the host closes clients idle 10 min)."""
        for server_id in set(self.streams) | set(self.log):
            await self.expire(server_id)
            await self.ping(server_id)

    async def expire(self, server_id: str) -> None:
        """Closes a host's streams after `HOST_GRACE_S` down, and detached ones after theirs."""
        now = self.now()
        down = self.down_since.get(server_id)
        gone = down is not None and now - down >= HOST_GRACE_S
        for stream in list(self.streams.get(server_id, {}).values()):
            if gone:
                await self.close_stream(stream, tell_host=False)
            elif stream.detached_at is not None and now - stream.detached_at >= DETACHED_S:
                await self.close_stream(stream, tell_host=True)
        if not self.streams.get(server_id):
            self.streams.pop(server_id, None)
            if gone:
                self.forget(server_id)

    async def ping(self, server_id: str) -> None:
        """A `ping` envelope per open stream of a linked host."""
        socket = self.sockets.get(server_id)
        if socket is None:
            return
        for stream in list(self.streams.get(server_id, {}).values()):
            envelope = {
                "type": "ping",
                "client_id": stream.client_id,
                "stream_id": stream.stream_id,
            }
            try:
                await socket.send(envelope)
            except ConnectionError:
                return

    async def run(self) -> None:
        """Runs `keepalive` every `KEEPALIVE_S` until cancelled."""
        while True:
            await asyncio.sleep(KEEPALIVE_S)
            await self.keepalive()

    def on_revoke(self, environment_id: str, client_id: str) -> None:
        """A revoked client's streams close (the registry calls this synchronously)."""
        every = [stream for streams in self.streams.values() for stream in streams.values()]
        for stream in every:
            mine = stream.environment_id == environment_id and stream.client_id == client_id
            if mine and self.end(stream):
                self.schedule(self.tell_closed(stream))

    def on_gone(self, server_id: str) -> None:
        """A dropped host's socket and streams close."""
        for stream in list(self.streams.get(server_id, {}).values()):
            self.end(stream)
        socket = self.sockets.pop(server_id, None)
        self.forget(server_id)
        if socket is not None:
            self.schedule(socket.close())

    def lock(self, server_id: str) -> asyncio.Lock:
        """The lock that orders one host's outgoing client messages."""
        return self.locks.setdefault(server_id, asyncio.Lock())

    def forget(self, server_id: str) -> None:
        """Drops what the hub kept for a host that is gone."""
        for kept in (self.log, self.owed, self.down_since, self.next_cursor, self.locks):
            kept.pop(server_id, None)

    def schedule(self, work: Any) -> None:  # noqa: ANN401
        """Runs a close from a synchronous listener: now on the running loop, else at once."""
        try:
            loop = asyncio.get_running_loop()
        except RuntimeError:
            asyncio.run(work)
            return
        task = loop.create_task(work)
        self.pending.add(task)
        task.add_done_callback(self.pending.discard)
