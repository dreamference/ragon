# ruff: noqa: PLR2004 - HTTP statuses and header names are the protocol's literals
"""Remote control through the primary's gate: relayed hosts, their controllers and watchers.

specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.4 (row RS3, F23-F25) under the owner's ruling S23,
rel11-r-control plan row 5. This wires rows 1-4 into the gate's front door:

- The relay's host side: Codex's `wham/remote/control/server/*` and `environments/*` routes go to
  `RelayHosts` (which checks the account bearer or the host token itself, so the gate's own
  bearer check does not run first), and the host's WSS `/server` socket goes to `RelayHub`.
- A front-door attach (`codex --remote`, `ragon --remote`) by an account that has a linked host
  is carried to that host as an envelope stream (the host is the account's first placement
  choice while it is linked). Only the host's own account drives it (`ControlAccess.decide`),
  compared by the stable id (`sub`) the accounts service gives for the bearer, never a name.
- A Ragon client asks to watch with `Ragon-Watch: <server id>`. Another account's request is a
  watch candidate only: `Watch.run` starts it once the accounts service has said the account is
  an administrator and has written the audit start line; until then no frame passes, and a
  refusal is 403 before the upgrade. The watcher's own stream to the host (opened on the owner's
  behalf, since only the owner's streams exist on a host) carries only what `WatchFilter`
  admits (reads of stored threads, rebuilt), and the watcher's live events are a copy of the
  notifications the host sends the owner's streams, passed through the same filter. The end line
  names the thread ids the watcher read or saw.
- `GET /ragon/v1/control/hosts`: an administrator sees every linked host with its owner, any
  other account its own.

Stdlib only, staged beside the gate's service like the router and placement modules.
"""

import asyncio
import base64
import contextlib
import hashlib
import importlib
import json
import sys
from collections.abc import Awaitable, Callable, Iterable
from pathlib import Path
from typing import TYPE_CHECKING, Any, Final

try:  # in the repository; in the gate's container the modules sit beside this one
    access = importlib.import_module("dreamference.vllm_server.model_gate_control_access")
    relay = importlib.import_module("dreamference.vllm_server.model_gate_relay")
    relay_link = importlib.import_module("dreamference.vllm_server.model_gate_relay_link")
    router = importlib.import_module("dreamference.vllm_server.model_gate_router")
except ImportError:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    access = importlib.import_module("model_gate_control_access")
    relay = importlib.import_module("model_gate_relay")
    relay_link = importlib.import_module("model_gate_relay_link")
    router = importlib.import_module("model_gate_router")
END_CLOSED: Final[str] = access.END_CLOSED
END_PROTOCOL: Final[str] = access.END_PROTOCOL
REFUSE: Final[str] = access.REFUSE
WATCH: Final[str] = access.WATCH
DRIVE: Final[str] = relay_link.DRIVE
if TYPE_CHECKING:  # the names annotations use; the modules themselves are imported above
    from dreamference.vllm_server.model_gate_control_access import (
        ControlAccess,
        Watch,
        WatchFilter,
        WatchRecord,
    )
    from dreamference.vllm_server.model_gate_relay import RelayAccount, RelayHost, RelayHosts
    from dreamference.vllm_server.model_gate_relay_link import RelayHub
    from dreamference.vllm_server.model_gate_router import WsLink
else:
    ControlAccess = access.ControlAccess
    Watch = access.Watch
    WatchFilter = access.WatchFilter
    WatchRecord = access.WatchRecord
    RelayAccount = relay.RelayAccount
    RelayHost = relay.RelayHost
    RelayHosts = relay.RelayHosts
    RelayHub = relay_link.RelayHub
    WsLink = router.WsLink

SERVER_PATH: Final[str] = "/backend-api/wham/remote/control/server"
DESKTOP_SERVER_PATH: Final[str] = relay.DESKTOP_PREFIX + "server"
HOSTS_PATH: Final[str] = "/ragon/v1/control/hosts"
RELAY_CLAIM_PATH: Final[str] = "/ragon/v1/relay/claim"
RELAY_HOSTS_PATH: Final[str] = "/ragon/v1/relay/hosts"
RELAY_REVOKE_PATH: Final[str] = "/ragon/v1/relay/revoke"
ACCOUNT_ROUTES: Final[dict[str, str]] = {
    RELAY_CLAIM_PATH: "POST",
    RELAY_HOSTS_PATH: "GET",
    RELAY_REVOKE_PATH: "POST",
}
ME_PATH: Final[str] = "/ragon/v1/users/me"
WATCH_PATH: Final[str] = "/ragon/v1/control/watch"
WATCH_HEADER: Final[bytes] = b"ragon-watch"
PAIRED_CLIENT_HEADER: Final[bytes] = b"ragon-paired-client"
WS_GUID: Final[bytes] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
MAX_BODY: Final[int] = 64 * 1024
ACCOUNTS_TIMEOUT_S: Final[float] = 5.0
MIRROR_MAX: Final[int] = 1024
MAX_SEEN_THREADS: Final[int] = 64
ROLE_ADMIN: Final[str] = "admin"
# The Admin audit's client kinds (`admin_audit.CLIENTS`); any other kind is written as `cli`.
AUDIT_CLIENTS: Final[frozenset[str]] = frozenset({"desktop", "web", "phone", "api", "cli"})
REASONS: Final[dict[int, str]] = {
    200: "OK",
    400: "Bad Request",
    401: "Unauthorized",
    403: "Forbidden",
    404: "Not Found",
    405: "Method Not Allowed",
    413: "Content Too Large",
    429: "Too Many Requests",
    503: "Service Unavailable",
}

Respond = Callable[..., Awaitable[None]]
Fetch = Callable[[str, str | None], Awaitable[tuple[int, Any]]]


class ModelGateControl:
    """The gate's remote-control routes and attaches over one host registry and one hub."""

    def __init__(
        self,
        accounts: tuple[str, int],
        fetch: Fetch,
        respond: Respond,
        log: Callable[[str], None],
    ) -> None:
        """Builds the registry and the hub over the accounts service.

        Args:
            accounts: The accounts service's address (the watch audit routes are posted there).
            fetch: The gate's GET to the accounts service (`ModelGateAuth.fetch`).
            respond: The gate's JSON answer (`ModelGateService.respond`).
            log: The gate's log line (never a secret).
        """
        self.accounts = accounts
        self.fetch = fetch
        self.respond = respond
        self.log = log
        self.identify = RelayAccount.from_userinfo(fetch)
        self.hosts = RelayHosts(self.identify)
        self.hub = RelayHub(self.hosts)
        self.task: asyncio.Task | None = None
        self.recheck_s: float = access.RECHECK_S

    def begin(self) -> None:
        """Starts the hub's keepalive once the first host links (a gate with none runs nothing)."""
        if self.task is None:
            self.task = asyncio.ensure_future(self.hub.run())

    # ---- helpers -------------------------------------------------------------------------

    @staticmethod
    def header(headers: list[tuple[bytes, bytes]], name: bytes) -> str | None:
        """One header's value (names compared lower-case), else None."""
        for key, value in headers:
            if key.lower() == name:
                return value.decode("latin-1").strip()
        return None

    @staticmethod
    def bearer(headers: list[tuple[bytes, bytes]]) -> str | None:
        """The `Authorization: Bearer` credential, else None."""
        value = ModelGateControl.header(headers, b"authorization") or ""
        scheme, _, credential = value.partition(" ")
        return credential.strip() or None if scheme.lower() == "bearer" else None

    async def answer_json(self, writer: asyncio.StreamWriter, status: int, body: dict) -> None:
        """A JSON answer that closes the connection."""
        await self.respond(writer, status, REASONS.get(status, "Error"), body)

    @staticmethod
    async def accept(writer: asyncio.StreamWriter, headers: list[tuple[bytes, bytes]]) -> bool:
        """Answers a WebSocket upgrade with 101; False when the client sent no key."""
        key = ModelGateControl.header(headers, b"sec-websocket-key")
        if not key:
            return False
        digest = hashlib.sha1(key.encode("latin-1") + WS_GUID).digest()  # RFC 6455 §4.2.2
        writer.write(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            b"Sec-WebSocket-Accept: " + base64.b64encode(digest) + b"\r\n\r\n"
        )
        await writer.drain()
        return True

    async def read_body(
        self, reader: asyncio.StreamReader, headers: list[tuple[bytes, bytes]]
    ) -> bytes | None:
        """A request body of at most `MAX_BODY` bytes by Content-Length; None when too large."""
        raw = self.header(headers, b"content-length") or "0"
        size = int(raw) if raw.isascii() and raw.isdigit() and len(raw) <= 12 else -1
        if size < 0 or size > MAX_BODY:
            return None
        return await reader.readexactly(size) if size else b""

    async def post(self, target: str, body: dict, bearer: str | None = None) -> tuple[int, Any]:
        """One JSON POST to the accounts service: `(status, JSON body or None)`; OSError if down."""
        data = json.dumps(body).encode()
        extra = f"Authorization: Bearer {bearer}\r\n" if bearer else ""
        head = (
            f"POST {target} HTTP/1.1\r\nHost: accounts\r\n{extra}Content-Type: application/json"
            f"\r\nContent-Length: {len(data)}\r\nConnection: close\r\n\r\n"
        ).encode("latin-1")

        async def run() -> bytes:
            reader, writer = await asyncio.open_connection(*self.accounts)
            try:
                writer.write(head + data)
                await writer.drain()
                try:
                    await reader.readexactly(MAX_BODY + 1)
                except asyncio.IncompleteReadError as end:
                    return end.partial  # the accounts service closes after its answer
                raise OSError("accounts service answer too large")
            finally:
                writer.close()

        try:
            raw = await asyncio.wait_for(run(), ACCOUNTS_TIMEOUT_S)
        except TimeoutError as error:
            raise OSError("accounts service timed out") from error
        status_line, _, rest = raw.partition(b"\r\n")
        parts = status_line.split(b" ")
        status = int(parts[1]) if len(parts) > 1 and parts[1].isdigit() else 502
        payload = rest.partition(b"\r\n\r\n")[2]
        try:
            return status, json.loads(payload) if payload else None
        except (ValueError, RecursionError):
            return status, None

    # ---- the routes the gate answers before its own bearer check --------------------------

    def serves(self, method: str, path: str, headers: list[tuple[bytes, bytes]]) -> bool:
        """Whether `answer` takes this request."""
        route = path.split("?", 1)[0].rstrip("/")
        if (
            route in (SERVER_PATH, DESKTOP_SERVER_PATH)
            and method == "GET"
            and self.header(headers, b"upgrade")
        ):
            return True
        return route == HOSTS_PATH or self.hosts.serves(method, route)

    async def answer(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
    ) -> bool:
        """Answers a relay route, the host socket or the hosts listing; True when it did."""
        method, path, headers = request
        if not self.serves(method, path, headers):
            return False
        route = path.split("?", 1)[0].rstrip("/")
        if (
            route in (SERVER_PATH, DESKTOP_SERVER_PATH)
            and method == "GET"
            and self.header(headers, b"upgrade")
        ):
            await self.host_socket(
                reader, writer, headers, paired_only=route == DESKTOP_SERVER_PATH
            )
        elif route == HOSTS_PATH:
            await self.list_hosts(writer, method, headers)
        else:
            body = await self.read_body(reader, headers)
            if body is None:
                await self.answer_json(writer, 413, {"detail": "Body too large"})
                return True
            status, answer = await self.hosts.handle(method, path, headers, body)
            await self.answer_json(writer, status, answer)
        return True

    async def host_socket(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        headers: list[tuple[bytes, bytes]],
        *,
        paired_only: bool = False,
    ) -> None:
        """A host's `/server` socket: the handshake, then the hub serves it until it closes."""
        status, body, host = self.hub.handshake(headers)
        if status != 101 or host is None:
            await self.answer_json(writer, status, body)
            return
        if host.paired_only != paired_only:
            await self.answer_json(writer, 404, {"detail": relay.NOT_FOUND})
            return
        if not await self.accept(writer, headers):
            await self.answer_json(writer, 400, {"detail": "Missing Sec-WebSocket-Key"})
            return
        self.begin()
        await self.hub.serve_host(host, WsLink(reader, writer, server_side=True), headers)

    async def list_hosts(
        self, writer: asyncio.StreamWriter, method: str, headers: list[tuple[bytes, bytes]]
    ) -> None:
        """`GET /ragon/v1/control/hosts`: all hosts with their owner for an admin, else own."""
        if method != "GET":
            await self.respond(writer, 405, "Method Not Allowed", {}, [("Allow", "GET")])
            return
        bearer = self.bearer(headers)
        try:
            account = await self.identify(bearer) if bearer else None
            status, profile = await self.fetch(ME_PATH, bearer) if account else (401, None)
        except OSError:
            await self.answer_json(writer, 503, {"detail": "Accounts service unreachable"})
            return
        if account is None or status != 200 or not isinstance(profile, dict):
            await self.answer_json(writer, 401, {"detail": "Sign in first"})
            return
        admin = profile.get("role") == ROLE_ADMIN and not profile.get("service")
        shown = [
            self.describe(host, with_owner=admin)
            for host in self.hosts.hosts.values()
            if admin or host.owner == account.sub
        ]
        await self.answer_json(writer, 200, {"hosts": shown})

    @staticmethod
    def describe(host: RelayHost, *, with_owner: bool) -> dict[str, Any]:
        """One host as the listing shows it (never a token)."""
        shown: dict[str, Any] = {
            "server_id": host.server_id,
            "name": host.name,
            "os": host.os,
            "arch": host.arch,
            "connected": host.connected,
            "last_seen": host.last_seen,
        }
        if with_owner:
            shown.update(owner=host.owner, owner_name=host.owner_name)
        return shown

    async def answer_account(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
        enabled: bool,
    ) -> bool:
        """Answers the account's claim, list and revoke routes on the enabled primary."""
        method, path, headers = request
        route = path.split("?", 1)[0]
        wanted = ACCOUNT_ROUTES.get(route)
        if wanted is None:
            return False
        if not enabled:
            await self.answer_json(writer, 404, {"detail": "Not Found"})
            return True
        if method != wanted:
            await self.respond(writer, 405, "Method Not Allowed", {}, [("Allow", wanted)])
            return True
        try:
            answer = await self.account_reply(reader, headers, route)
        except relay.RelayError as error:
            await self.answer_json(writer, error.status, {"detail": error.detail})
        else:
            await self.answer_json(writer, 200, answer)
        return True

    async def account_reply(
        self, reader: asyncio.StreamReader, headers: list[tuple[bytes, bytes]], route: str
    ) -> dict[str, Any]:
        """Checks the account and returns the account-scoped result."""
        account = await self.hosts.account(headers)
        if route == RELAY_HOSTS_PATH:
            return {
                "hosts": [
                    {
                        "server_id": host.server_id,
                        "name": host.name,
                        "linked": host.connected,
                        "paired": bool(self.hosts.clients.get(host.environment_id)),
                        "device_only": host.paired_only,
                    }
                    for host in self.hosts.hosts.values()
                    if host.owner == account.sub
                ]
            }
        try:
            body = await asyncio.wait_for(self.read_body(reader, headers), ACCOUNTS_TIMEOUT_S)
        except (TimeoutError, asyncio.IncompleteReadError) as error:
            raise relay.RelayError(400, "Incomplete body") from error
        if body is None:
            raise relay.RelayError(413, "Body too large")
        try:
            return self.change_pairing(account, route, body)
        except RecursionError as error:
            raise relay.RelayError(400, "Request body is not JSON") from error

    def change_pairing(self, account: RelayAccount, route: str, body: bytes) -> dict[str, Any]:
        """Claims a code via the landed registry, or removes a host owned by the account."""
        data = self.hosts.json(body)
        self.hosts.sweep()
        if route == RELAY_CLAIM_PATH:
            code = data.get("code")
            if not isinstance(code, str) or not code or len(code) > 64:
                raise relay.RelayError(400, "Invalid pairing code")
            # Full codes are 32 characters. The host can also show a short XXXX-XXXX code.
            field = "manual_pairing_code" if len(code) == 9 and code[4] == "-" else "pairing_code"
            claimed = self.hosts.claim(account, {field: code}, for_account=True)
            return {**claimed, "name": self.hosts.hosts[claimed["server_id"]].name}
        server_id = data.get("server_id")
        if not isinstance(server_id, str) or self.hosts.owner_of(server_id) != account.sub:
            raise relay.RelayError(404, "Remote app server not found")
        self.hosts.drop_host(server_id)
        return {"revoked": server_id}

    def paired_target(
        self, owner: str, server_id: str | None = None
    ) -> tuple[RelayHost, str] | None:
        """Picks an owned, paired live host with the fewest active streams.

        Never a paired-only desktop: it admits its own device's credential, not the account.
        """
        hosts: Iterable[RelayHost]
        if server_id is None:
            hosts = self.hosts.hosts.values()
        else:
            host = self.hosts.hosts.get(server_id)
            hosts = (host,) if host is not None else ()
        candidates = [
            (host, clients)
            for host in hosts
            if host.owner == owner
            and host.connected
            and not host.paired_only
            and host.server_id in self.hub.sockets
            and (clients := self.hosts.clients.get(host.environment_id))
            and len(self.hub.streams.get(host.server_id, {})) < relay_link.MAX_STREAMS_PER_HOST
        ]
        if not candidates:
            return None
        host, clients = min(
            candidates,
            key=lambda row: (
                len(self.hub.streams.get(row[0].server_id, {})),
                -row[0].last_seen,
                row[0].server_id,
            ),
        )
        return host, next(iter(clients))

    async def pairing_account(
        self, headers: list[tuple[bytes, bytes]], admitted: RelayAccount | None
    ) -> RelayAccount | None:
        """Returns the stable account id for paired placement when a host may be available.

        `admitted`, the account the gate's bearer check found, counts while the lookup here gets
        no answer; a credential the lookup refuses stays refused.
        """
        if not self.hub.sockets:
            return None
        try:
            return await self.hosts.account(headers)
        except relay.RelayError as error:
            return admitted if error.status == 503 else None

    # ---- front-door attaches ------------------------------------------------------------

    async def attach(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        headers: list[tuple[bytes, bytes]],
        context: tuple[str, str],
        *,
        admitted: RelayAccount | None = None,
    ) -> bool:
        """Carries an admitted attach to a relayed host when one applies; True when handled.

        Args:
            reader: The client's stream.
            writer: The client's writer.
            headers: The upgrade headers (already admitted by the gate's bearer check).
            context: The client kind and the client's address, for the audit and the log.
            admitted: The account that check found. It places an ordinary attach while the lookup
                here gets no answer, and never stands in for a watch or a device's grant.

        Returns:
            bool: False when no relayed host applies (the gate places the attach as before).
        """
        target = self.header(headers, WATCH_HEADER)
        paired_client = self.header(headers, PAIRED_CLIENT_HEADER)
        if target is None and paired_client is None and not self.hosts.hosts:
            return False  # no host linked here: the attach is placed exactly as before
        bearer = self.bearer(headers)
        try:
            account = await self.identify(bearer) if bearer else None
        except OSError:
            account = admitted if target is None and paired_client is None else None
        except ValueError:
            account = None
        if target is None or paired_client is not None:
            return await self.attach_controller(
                reader, writer, headers, account, paired_client, target
            )
        owner = self.hosts.owner_of(target)
        host = self.hosts.hosts.get(target)
        sub = account.sub if account else None
        access = ControlAccess.decide(owner, sub, watch=True)
        if access == REFUSE or host is None or account is None or bearer is None:
            self.log(f"watch refused host={target} from {context[1]}")
            await self.answer_json(writer, 403, {"detail": "Not allowed to watch this host"})
        elif not host.connected:
            await self.answer_json(writer, 503, {"detail": "This host is not linked right now"})
        elif access == WATCH:
            await self.watch(reader, writer, (headers, host, account, bearer), context)
        else:
            await self.drive(reader, writer, (headers, host, account))
        return True

    async def attach_controller(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        headers: list[tuple[bytes, bytes]],
        account: RelayAccount | None,
        paired_client: str | None,
        watch_target: str | None,
    ) -> bool:
        """Attach a signed-in controller to its host, with a device grant for a managed desktop."""
        if paired_client is not None:
            grant = self.hosts.paired_desktop(account.sub, paired_client) if account else None
            if grant is None or account is None or watch_target is not None:
                await self.answer_json(
                    writer, 403, {"detail": "This device is not paired with an available desktop"}
                )
            else:
                host, _ = grant
                await self.drive(
                    reader, writer, (headers, host, account), desktop_credential=paired_client
                )
            return True
        linked = self.hosts.linked_host(account.sub) if account else None
        if linked is None or account is None:
            return False
        await self.drive(reader, writer, (headers, linked, account))
        return True

    async def drive(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        target: tuple[list[tuple[bytes, bytes]], RelayHost, RelayAccount],
        *,
        client_id: str | None = None,
        desktop_credential: str | None = None,
    ) -> None:
        """The owner's attach: one envelope stream to the host, bytes of JSON-RPC both ways."""
        headers, host, account = target
        access = ControlAccess.decide(self.hosts.owner_of(host.server_id), account.sub, watch=False)
        try:
            link = self.hub.open_stream(
                host, account.sub, access, client_id, desktop_credential=desktop_credential
            )
        except (PermissionError, ConnectionError):
            await self.answer_json(writer, 403, {"detail": "This host is not available to you"})
            return
        client = None
        try:
            if not await self.accept(writer, headers):
                await self.answer_json(writer, 400, {"detail": "Missing Sec-WebSocket-Key"})
                return
            client = WsLink(reader, writer, server_side=True)
            self.log(f"remote control attached host={host.server_id}")
            await self.race(
                [self.from_controller(host, client, link), self.to_controller(link, client)]
            )
        finally:
            # Also when the upgrade cannot be written or this is cancelled: a stream left open would
            # count against the host's limit for as long as the host stays linked.
            await link.close()
            if client is not None:
                with contextlib.suppress(OSError, ConnectionError):
                    await client.close()
                self.log(f"remote control closed host={host.server_id}")

    @staticmethod
    async def from_controller(host: RelayHost, client: WsLink, link: Any) -> None:  # noqa: ANN401
        """The controller's messages; a paired-only desktop keeps its remote access to itself."""
        while (message := await client.recv()) is not None:
            method = message.get("method")
            if host.paired_only and isinstance(method, str) and method.startswith("remoteControl/"):
                if "id" in message:
                    await client.send(
                        {
                            "jsonrpc": "2.0",
                            "id": message["id"],
                            "error": {
                                "code": -32600,
                                "message": "Manage remote access from the desktop.",
                            },
                        }
                    )
                continue
            await link.send(message)

    @staticmethod
    async def to_controller(link: Any, client: WsLink) -> None:  # noqa: ANN401
        """The host's messages, until its stream ends."""
        while (message := await link.recv()) is not None:
            await client.send(message)

    @staticmethod
    async def race(work: list[Awaitable[Any]]) -> Any:  # noqa: ANN401
        """Runs the pumps until the first one ends; cancels the rest; returns the first result."""
        tasks = [asyncio.ensure_future(item) for item in work]
        try:
            done, _ = await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
        finally:
            for task in tasks:
                task.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)
        first = next(iter(done))
        return None if first.cancelled() or first.exception() else first.result()

    async def watch(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        target: tuple[list[tuple[bytes, bytes]], RelayHost, RelayAccount, str],
        context: tuple[str, str],
    ) -> None:
        """An administrator's read-only watch, audited at its start and at its end."""
        headers, host, account, bearer = target
        record = WatchRecord(
            watcher=account.sub,
            watcher_name=account.name,
            owner=host.owner,
            host=host.server_id,
            session=f"watch/{host.server_id}",
            client=context[0] if context[0] in AUDIT_CLIENTS else "cli",
        )
        session = WatchSession(self, host, record)

        async def start(_record: WatchRecord) -> str | None:
            body = {
                "owner": record.owner,
                "host": record.host,
                "session": record.session,
                "client": record.client,
            }
            try:
                status, answer = await self.post(WATCH_PATH, body, bearer)
            except OSError:
                return None
            if status != 200 or not isinstance(answer, dict):
                return None
            session.secret = str(answer.get("watch", ""))
            return str(answer.get("id", "")) or None

        async def end(_audit_id: str, _record: WatchRecord, reason: str) -> None:
            body = {"watch": session.secret, "reason": reason, "threads": sorted(session.seen)}
            status, _ = await self.post(WATCH_PATH + "/end", body)
            if status != 200:
                raise OSError(f"watch end answered {status}")

        async def still_allowed(_record: WatchRecord) -> bool:
            body = {"watch": session.secret, "threads": sorted(session.seen)}
            try:
                status, _ = await self.post(WATCH_PATH + "/check", body)
            except OSError:
                return False
            return status == 200

        async def carry() -> str:
            return await session.run(reader, writer, headers)

        reason = await Watch.run(record, (start, end, still_allowed), carry, self.recheck_s)
        if reason is None:
            self.log(f"watch refused host={host.server_id} (not confirmed)")
            await self.answer_json(writer, 403, {"detail": "Not allowed to watch this host"})


class WatchSession:
    """The frames of one started watch: the watcher's filtered stream and the owner's copy."""

    def __init__(self, control: ModelGateControl, host: RelayHost, record: WatchRecord) -> None:
        """Keeps what the pumps and the audit hooks share."""
        self.control = control
        self.host = host
        self.record = record
        self.secret = ""
        self.seen: set[str] = set()
        self.filter = WatchFilter()
        self.mirror: asyncio.Queue[dict[str, Any] | None] = asyncio.Queue(MIRROR_MAX)

    def note(self, message: dict[str, Any]) -> None:
        """Remembers the thread a message names (bounded), for the end line."""
        params = message.get("params")
        thread = params.get("threadId") if isinstance(params, dict) else None
        if isinstance(thread, str) and len(self.seen) < MAX_SEEN_THREADS and len(thread) <= 256:
            self.seen.add(thread)

    async def run(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        headers: list[tuple[bytes, bytes]],
    ) -> str:
        """Upgrades and pumps until either side ends; returns the end reason."""
        hub = self.control.hub
        link = hub.open_stream(self.host, self.host.owner, DRIVE)
        own = link.stream

        def observe(server_id: str, stream: Any, message: dict[str, Any]) -> None:  # noqa: ANN401
            # Only notifications: an answer on the owner's stream carries the owner's ids.
            if server_id != self.host.server_id or stream is own or "id" in message:
                return
            try:
                self.mirror.put_nowait(message)
            except asyncio.QueueFull:
                with contextlib.suppress(asyncio.QueueEmpty):
                    self.mirror.get_nowait()
                self.mirror.put_nowait(None)

        hub.observers.append(observe)
        client = None
        try:
            if not await self.control.accept(writer, headers):
                return END_PROTOCOL
            client = WsLink(reader, writer, server_side=True)
            reason = await self.control.race(
                [self.from_watcher(client, link), self.from_host(client, link), self.copy(client)]
            )
            return reason if isinstance(reason, str) else END_CLOSED
        finally:
            # Also when `Watch.run` cancels this (revoked): the watcher's socket is closed too.
            hub.observers.remove(observe)
            await link.close()
            if client is not None:
                with contextlib.suppress(OSError, ConnectionError):
                    await client.close()
            writer.close()

    async def from_watcher(self, client: WsLink, link: Any) -> str:  # noqa: ANN401
        """The watcher's frames: only what the filter admits reaches the host."""
        while (message := await client.recv()) is not None:
            verdict = self.filter.from_watcher(message)
            if verdict.close:
                return END_PROTOCOL
            if verdict.reply is not None:
                await client.send(verdict.reply)
            if verdict.forward is not None:
                self.note(verdict.forward)
                await link.send(verdict.forward)
        return END_CLOSED

    async def from_host(self, client: WsLink, link: Any) -> str:  # noqa: ANN401
        """The host's answers on the watcher's own stream, filtered."""
        while (message := await link.recv()) is not None:
            shown = self.filter.to_watcher(message)
            if shown is not None:
                await client.send(shown)
        return END_CLOSED

    async def copy(self, client: WsLink) -> str:
        """The owner's live notifications, filtered; an overflow ends the watch."""
        while (message := await self.mirror.get()) is not None:
            shown = self.filter.to_watcher(message)
            if shown is not None:
                self.note(shown)
                await client.send(shown)
        return END_PROTOCOL
