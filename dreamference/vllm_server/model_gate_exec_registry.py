"""Primary registry and rendezvous for pinned Noise exec-server environments (V23)."""

import asyncio
import contextlib
import importlib
import json
import re
import secrets
import time
from http import HTTPStatus
from typing import TYPE_CHECKING, Final

if TYPE_CHECKING:
    from dreamference.vllm_server.model_gate_control import ModelGateControl, WsLink
    from dreamference.vllm_server.model_gate_exec_entry import PROFILE, Executor
    from dreamference.vllm_server.model_gate_exec_harness import TICKET_BYTES, Harness
    from dreamference.vllm_server.model_gate_relay import RelayError
else:
    try:
        control = importlib.import_module("dreamference.vllm_server.model_gate_control")
        relay = importlib.import_module("dreamference.vllm_server.model_gate_relay")
    except ImportError:
        control = importlib.import_module("model_gate_control")
        relay = importlib.import_module("model_gate_relay")
    try:
        entry_module = importlib.import_module("dreamference.vllm_server.model_gate_exec_entry")
        harness_module = importlib.import_module("dreamference.vllm_server.model_gate_exec_harness")
    except ImportError:
        entry_module = importlib.import_module("model_gate_exec_entry")
        harness_module = importlib.import_module("model_gate_exec_harness")
    Executor = entry_module.Executor
    PROFILE = entry_module.PROFILE
    Harness = harness_module.Harness
    TICKET_BYTES = harness_module.TICKET_BYTES
    ModelGateControl = control.ModelGateControl
    WsLink = control.WsLink
    RelayError = relay.RelayError

PREFIX: Final[str] = "/cloud/environment/"
RELAY_PATH: Final[str] = "/cloud/exec-rendezvous"
FEATURE_FILE: Final[str] = "remote-session-features.json"
ROUTE: Final[re.Pattern[str]] = re.compile(r"([A-Za-z0-9._-]{1,128})/(register|connect|validate)")
AUTHORITY: Final[re.Pattern[str]] = re.compile(
    r"(?:[A-Za-z0-9.-]+|\[[0-9a-fA-F:]+\])(?::[0-9]{1,5})?"
)
TICKET: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9_-]{43}")
MAX_REGISTRATIONS: Final[int] = 64
TICKET_TTL: Final[float] = 60.0
RECONNECT_TTL: Final[float] = 120.0
# A relay socket is pinged this often and closed after this long without any frame from its peer,
# so a client or executor that vanished without closing gives its slot free (#2420).
PING_INTERVAL: float = 20.0
IDLE_LIMIT: float = 60.0
# The pinned exec-server Noise relay uses this limit for a WebSocket message.
FRAME_LIMIT: Final[int] = 256 * 1024
BODY_LIMIT: Final[int] = 8192
MAX_PUBLIC_KEY_FIELD: Final[int] = 2048
POST: Final[str] = "POST"
GET: Final[str] = "GET"
REGISTER: Final[str] = "register"
CONNECT: Final[str] = "connect"
WEBSOCKET: Final[str] = "websocket"
NOT_FOUND: Final[dict] = {"error": {"message": "Not found.", "code": "not_found"}}


class ExecRegistry:
    """An account-scoped registry that relays opaque frames between pinned implementations."""

    def __init__(self, control: ModelGateControl) -> None:
        """Create an independent registry using the gate's account and HTTP helpers."""
        self.control = control
        self.entries: dict[tuple[str, str], Executor] = {}

    @staticmethod
    def matches(path: str) -> bool:
        """Whether the primary exclusively owns the path."""
        route = path.partition("?")[0]
        return route.startswith(PREFIX) or route == RELAY_PATH

    async def dispatch(
        self,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
        body: bytes | None,
    ) -> None:
        """Dispatch an authenticated registry operation."""
        method, path, headers = request
        match = ROUTE.fullmatch(path.removeprefix(PREFIX)) if path.startswith(PREFIX) else None
        if match is None or match[1] in (".", "..", "local"):
            await self.control.answer_json(writer, 404, NOT_FOUND)
            return
        if method != POST:
            await self.control.answer_json(writer, 405, {"detail": "Use POST"})
            return
        authority = self.control.header(headers, b"host")
        if not authority or not AUTHORITY.fullmatch(authority):
            await self.control.answer_json(writer, 400, {"detail": "Invalid host"})
            return
        try:
            account = await self.control.hosts.account(headers)
            document = json.loads(body) if body else None
            if not isinstance(document, dict):
                raise ValueError
            action = match[2]
            origin = f"{'wss' if writer.get_extra_info('ssl_object') else 'ws'}://{authority}"
            reply = self.operation((account.sub, match[1]), action, document, origin)
        except RelayError as error:
            response = (
                NOT_FOUND if error.status == HTTPStatus.NOT_FOUND else {"detail": error.detail}
            )
            if error.code is not None:
                response = {**response, "error": {"code": error.code, "message": error.detail}}
            await self.control.answer_json(writer, error.status, response)
        except (ValueError, RecursionError):
            await self.control.answer_json(writer, 400, {"detail": "Invalid registry request"})
        else:
            await self.control.answer_json(writer, 200, reply)

    @staticmethod
    def public_key(document: dict, field_name: str) -> dict[str, str]:
        """Accept only the pinned public-key shape and leave cryptographic checks to Noise."""
        key = document.get(field_name)
        fields = {"suite", "x25519_public_key", "mlkem768_public_key"}
        if not isinstance(key, dict) or key.keys() != fields:
            raise ValueError
        if any(
            not isinstance(value, str) or not 0 < len(value) <= MAX_PUBLIC_KEY_FIELD
            for value in key.values()
        ):
            raise ValueError
        return key

    def operation(
        self, identity: tuple[str, str], action: str, document: dict, origin: str
    ) -> dict:
        """Apply one registry operation atomically within the gate's event loop."""
        now = time.monotonic()
        for key, registered in list(self.entries.items()):
            if registered.link is None and registered.deadline <= now:
                del self.entries[key]
        entry = self.entries.get(identity)
        if action == REGISTER:
            return self.register(identity, entry, document, origin, now)
        if entry is not None and entry.link is None and action == CONNECT:
            # Registered but its executor is between sockets (a client's cut link closes the
            # executor's leg too): the pinned client retries this answer, never a 404 (#2420).
            raise RelayError(409, "Environment is offline", "environment_offline")
        if entry is None or entry.link is None:
            raise RelayError(404, "Environment unavailable")
        if action == CONNECT:
            return self.connect(entry, document, origin, now)
        harness = entry.harness
        return {
            "valid": bool(
                harness is not None
                and harness.link is not None
                and harness.deadline > now
                and entry.registration_id == document.get("executor_registration_id")
                and harness.key == document.get("harness_public_key")
                and harness.authorization == document.get("harness_key_authorization")
            )
        }

    def register(
        self,
        identity: tuple[str, str],
        entry: Executor | None,
        document: dict,
        origin: str,
        now: float,
    ) -> dict:
        """Allocate or renew the executor registration without replacing a live foreign key."""
        key = self.public_key(document, "executor_public_key")
        if document.get("security_profile") != PROFILE:
            raise ValueError
        if entry is not None and entry.link is not None and entry.key != key:
            raise RelayError(409, "Environment is already connected")
        if entry is None or entry.key != key:
            if entry is None and len(self.entries) >= MAX_REGISTRATIONS:
                raise RelayError(503, "Environment registry is full")
            entry = Executor(identity[1], key, now + RECONNECT_TTL)
            self.entries[identity] = entry
        entry.deadline = now + RECONNECT_TTL
        return {**entry.reply(), "url": f"{origin}{RELAY_PATH}?{entry.ticket}"}

    def connect(self, entry: Executor, document: dict, origin: str, now: float) -> dict:
        """Allocate a fresh harness ticket without interrupting an attached client."""
        key = self.public_key(document, "harness_public_key")
        current = entry.harness
        if current is not None and current.link is not None:
            raise RelayError(409, "Environment already has a client")
        harness = Harness(key, now + TICKET_TTL)
        entry.harness = harness
        return {
            **entry.reply(),
            "harness_key_authorization": harness.authorization,
            "executor_public_key": entry.key,
            "url": f"{origin}{RELAY_PATH}?{harness.ticket}",
        }

    def claim(self, ticket: str, link: WsLink) -> tuple[Executor, Harness | None] | None:
        """Claim a socket only if its rendezvous ticket is current and the slot is free."""
        now = time.monotonic()
        for entry in self.entries.values():
            if (
                entry.link is None
                and entry.deadline > now
                and secrets.compare_digest(entry.ticket, ticket)
            ):
                entry.link = link
                return entry, None
            harness = entry.harness
            if (
                entry.link is not None
                and harness is not None
                and harness.link is None
                and harness.deadline > now
                and secrets.compare_digest(harness.ticket, ticket)
            ):
                harness.link = link
                return entry, harness
        return None

    async def upgrade(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
        ticket: str,
    ) -> None:
        """Carry a binary WebSocket until either of the attached peers leaves."""
        method, _, headers = request
        upgrade = self.control.header(headers, b"upgrade")
        if (
            method != GET
            or upgrade is None
            or upgrade.lower() != WEBSOCKET
            or not TICKET.fullmatch(ticket)
        ):
            await self.control.answer_json(writer, 404, NOT_FOUND)
            return
        link = WsLink(reader, writer, server_side=True)
        claim = self.claim(ticket, link)
        if claim is None:
            await self.control.answer_json(writer, 404, NOT_FOUND)
            return
        entry, harness = claim
        accepted = False
        watchdog = asyncio.create_task(self.keepalive(link))
        try:
            accepted = await self.control.accept(writer, headers)
            if not accepted:
                await self.control.answer_json(
                    writer, 400, {"detail": "Incomplete WebSocket upgrade"}
                )
                return
            while (payload := await link.recv_binary(FRAME_LIMIT)) is not None:
                peer = self.peer(entry, harness, link)
                if peer is not None:
                    await asyncio.wait_for(peer.send_binary(payload), TICKET_TTL)
        except (ConnectionError, ValueError, TimeoutError):
            pass
        finally:
            watchdog.cancel()
            await self.detach(entry, harness, link, accepted)

    @staticmethod
    async def keepalive(link: WsLink) -> None:
        """Ping a socket and close it once its peer was silent past the idle limit."""
        while True:
            await asyncio.sleep(PING_INTERVAL)
            if time.monotonic() - link.last_read > IDLE_LIMIT:
                break
            try:
                await asyncio.wait_for(link.ping(), PING_INTERVAL)
            except (OSError, TimeoutError, ConnectionError):
                break
        with contextlib.suppress(Exception):
            await link.close()

    @staticmethod
    def peer(entry: Executor, harness: Harness | None, link: WsLink) -> WsLink | None:
        """Resolve the other end only while this socket still owns its slot."""
        if harness is not None:
            return entry.link if entry.harness is harness and harness.link is link else None
        return entry.harness.link if entry.link is link and entry.harness is not None else None

    async def detach(
        self, entry: Executor, harness: Harness | None, link: WsLink, accepted: bool
    ) -> None:
        """Release both legs after an admitted pair disconnects."""
        peer = self.peer(entry, harness, link)
        if harness is None and entry.link is link:
            entry.link = None
            entry.harness = None
        elif harness is not None and entry.harness is harness:
            entry.harness = None
            if accepted:
                entry.link = None
        else:
            return
        entry.deadline = time.monotonic() + RECONNECT_TTL
        if accepted and peer is not None:
            with contextlib.suppress(OSError):
                await peer.close()
