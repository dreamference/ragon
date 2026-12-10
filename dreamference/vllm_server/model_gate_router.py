# ruff: noqa: PLR2004 - JSON-RPC method names, error members and states are the protocol's literals
"""The router for remote sessions (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.3, row RS2).

With the router one client connection sees every node. The primary keeps the client's WebSocket
and opens one upstream per node it needs. Messages are JSON-RPC without the `jsonrpc` field. The
router is transport-neutral: a `Link` carries parsed messages (`WsLink` is the WebSocket one, the
tests use in-memory ones), so nothing reaches an upstream that the router did not parse and check.

Stdlib only; it is staged beside the gate's service like `model_gate_placement.py`. Nothing in the
gate imports it yet (the wiring is a later row), so a node's behaviour is unchanged.

The rules (each one fails closed):

- Before `initialize` succeeded every other request is refused with -32600; a second `initialize`
  too. The client's `initialize` and `initialized` are replayed to every upstream the router opens
  (same `clientInfo` and capabilities); the answer is the home node's, with `codexHome` replaced.
- A request with a `threadId` goes to the node that holds the thread. The map is learnt from the
  results of `thread/start`, `thread/resume`, `thread/fork` and `thread/list` and from
  `thread/started`; a node never takes over a thread another node holds. An unknown thread goes to
  the `locate` hook, else to the home node, which answers its own not-found.
- `thread/start` is placed per thread by the `place` hook (the §7.2 rule). A hook that fails or
  names a node outside the connection's node set means the home node.
- Everything else (`fs/*`, `command/exec`, `process/spawn`, `config/*`, `model/list`, `account/*`)
  goes to the home node.
- `thread/list`, `thread/loaded/list` and `thread/search` ask every node; the answers are merged in
  Codex's order under a cursor that the router signs (the key lives as long as the connection).
  A node that does not answer is left out of that page; when none answers, the home node's error
  (or -32603) is the answer.
- Server requests from every upstream get one id space (integers) and the answer is mapped back,
  once: a second answer to an id is dropped. `serverRequest/resolved` is mapped the same way, also
  after this client answered (it goes to every client, F11).
- Global notifications (account, config, rate limits, host name) are sent once, from the home node.
- A notification naming a thread that another node holds is dropped.
- The browser reverse channel (BROWSER_USE BR-4, REMOTE_SESSIONS RS-11, row BX5): the client sends
  `ragon/browser/attach` {session_id, epoch} and `ragon/browser/detach` {session_id} for a thread it
  knows; the router records the attachment (the client mints the epoch, which only grows) and hands
  the frame to the node holding the thread. A node's `ragon/browser/call` server request goes on
  to the client only while that attachment is live, for that node, in that epoch, with exactly the
  five envelope members; anything else is answered to the node with the detached sentence. A
  detach, a refused attach, a lost node or a closed client answers every call still waiting with
  that sentence, and an answer that arrives after it is dropped. The client's answer is rebuilt
  member by member: no member the router did not name reaches the node, and an error text of the
  client's never does. The router never forwards a `ragon/browser/call` from a client.
- When the home upstream dies the client is closed; a lost other upstream answers its pending
  requests with -32603. Every wait is bounded.
"""

import asyncio
import base64
import contextlib
import hashlib
import hmac
import itertools
import json
import secrets
import struct
from collections.abc import Awaitable, Callable
from dataclasses import dataclass, field
from typing import Any, Final, Protocol, cast

INVALID_REQUEST: Final[int] = -32600
INVALID_PARAMS: Final[int] = -32602
INTERNAL_ERROR: Final[int] = -32603
PARSE_ERROR: Final[int] = -32700
OVERLOADED: Final[int] = -32001
FIXED_CODEX_HOME: Final[str] = "/ragon"
INTERNAL_PREFIX: Final[str] = "ragon-router:"
MAX_PENDING: Final[int] = 1024
MAX_SERVER_REQUESTS: Final[int] = 1024
MAX_THREADS: Final[int] = 65536
MAX_PAGE: Final[int] = 200
DEFAULT_PAGE: Final[int] = 25
MAX_HOPS: Final[int] = 8
NODE_TIMEOUT_S: Final[float] = 15.0
SEND_TIMEOUT_S: Final[float] = 10.0
MAX_MESSAGE: Final[int] = 16 * 1024 * 1024
DONE: Final[str] = "done"
BROWSER_PREFIX: Final[str] = "ragon/browser/"
BROWSER_ATTACH: Final[str] = "ragon/browser/attach"
BROWSER_DETACH: Final[str] = "ragon/browser/detach"
BROWSER_CALL: Final[str] = "ragon/browser/call"
BROWSER_DETACHED: Final[int] = -32000
DETACHED_SENTENCE: Final[str] = (
    "Your own browser is not reachable because this session is no longer attached to your computer."
)
BROWSER_CALL_KEYS: Final[frozenset[str]] = frozenset(
    {"session_id", "epoch", "call_id", "tool", "arguments"}
)
BROWSER_ANSWER_KEYS: Final[frozenset[str]] = frozenset(
    {"call_id", "is_error", "text", "untrusted", "image_png"}
)
MAX_BROWSER_ID: Final[int] = 128
MAX_BROWSER_TOOL: Final[int] = 64
MAX_BROWSER_ARGUMENTS: Final[int] = 64 * 1024
MAX_BROWSER_TEXT: Final[int] = 256 * 1024
MAX_BROWSER_IMAGE: Final[int] = 4 * 256 * 1024
MAX_BROWSER_CALLS: Final[int] = 4
LIST_METHODS: Final[frozenset[str]] = frozenset(
    {"thread/list", "thread/loaded/list", "thread/search"}
)
LEARNING_METHODS: Final[frozenset[str]] = frozenset(
    {"thread/start", "thread/resume", "thread/fork"}
)
GLOBAL_NOTIFICATIONS: Final[frozenset[str]] = frozenset(
    {
        "account/updated",
        "account/rateLimits/updated",
        "account/gatewayOAuth/changed",
        "account/login/completed",
        "configWarning",
        "skills/changed",
        "app/list/updated",
        "remoteControl/status/changed",
        "windows/worldWritableWarning",
        "windowsSandbox/setupCompleted",
        "deprecationNotice",
    }
)
NETWORK_ERRORS: Final[tuple[type[BaseException], ...]] = (
    OSError,
    ValueError,
    ConnectionError,
    asyncio.TimeoutError,
)


class Link(Protocol):
    """One side of a connection that carries parsed JSON-RPC messages."""

    async def send(self, message: dict[str, Any]) -> None:
        """Sends one message; raises ConnectionError when the link is gone."""

    async def recv(self) -> dict[str, Any] | None:
        """The next message, None when the link closed; raises ValueError for a bad frame."""

    async def close(self) -> None:
        """Closes the link; safe to call twice."""


Opener = Callable[[str], Awaitable[Link]]
Locator = Callable[[str], Awaitable[str | None]]
Placer = Callable[[dict[str, Any]], Awaitable[str | None]]


@dataclass
class Settings:
    """What one client connection is allowed and where it lives."""

    home: str
    nodes: frozenset[str]
    opener: Opener
    locate: Locator | None = None
    place: Placer | None = None
    codex_home: str = FIXED_CODEX_HOME
    node_timeout: float = NODE_TIMEOUT_S


def key_of(value: Any) -> tuple[str, Any] | None:  # noqa: ANN401
    """An id as a dictionary key: ints and strings only (a bool, a float or null is refused)."""
    if isinstance(value, bool):
        return None
    if isinstance(value, int):
        return ("i", value)
    if isinstance(value, str):
        return ("s", value)
    return None


def error_of(request_id: Any, code: int, message: str) -> dict[str, Any]:  # noqa: ANN401
    """A JSON-RPC error answer."""
    return {"id": request_id, "error": {"code": code, "message": message}}


def thread_id_of(params: Any) -> str | None:  # noqa: ANN401
    """The `threadId` of a message's params, None when there is none."""
    if isinstance(params, dict):
        value = params.get("threadId")
        if isinstance(value, str) and value:
            return value
    return None


def threads_of(method: str, result: Any) -> list[str]:  # noqa: ANN401
    """The thread ids a result of the learning methods names."""
    if not isinstance(result, dict):
        return []
    found: list[Any] = []
    if method in LEARNING_METHODS and isinstance(result.get("thread"), dict):
        found.append(result["thread"].get("id"))
    if method == "thread/list" and isinstance(result.get("data"), list):
        found.extend(item.get("id") for item in result["data"] if isinstance(item, dict))
    return [value for value in found if isinstance(value, str) and value]


class Cursor:
    """The merged-list cursor: per node where to go on, plus the last item returned, signed."""

    def __init__(self, secret: bytes) -> None:
        """Keeps the connection's signing key."""
        self.secret = secret

    def tag(self, raw: bytes) -> bytes:
        """The signature of a body."""
        return hmac.new(self.secret, raw, hashlib.sha256).digest()[:16]

    def encode(self, method: str, state: dict[str, Any], boundary: list[Any] | None) -> str:
        """Signs and encodes a position."""
        raw = json.dumps(
            {"m": method, "n": state, "b": boundary}, separators=(",", ":"), sort_keys=True
        ).encode()
        return base64.urlsafe_b64encode(self.tag(raw) + raw).decode().rstrip("=")

    def decode(self, method: str, text: Any) -> tuple[dict[str, Any], list[Any] | None] | None:  # noqa: ANN401
        """The position a cursor of this connection and method holds; None for anything else."""
        if not isinstance(text, str) or len(text) > 65536:
            return None
        try:
            blob = base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))
            raw = blob[16:]
            if not hmac.compare_digest(blob[:16], self.tag(raw)):
                return None
            body = json.loads(raw)
        except ValueError:
            return None
        if (
            not isinstance(body, dict)
            or body.get("m") != method
            or not isinstance(body.get("n"), dict)
        ):
            return None
        boundary = body.get("b")
        if boundary is not None and not (isinstance(boundary, list) and len(boundary) == 2):
            return None
        return body["n"], boundary


class Order:
    """Codex's order of the lists: the sort key, the direction, and a total order by id."""

    @staticmethod
    def number(value: Any) -> float:  # noqa: ANN401
        """A sort value; anything but a number sorts as 0."""
        ok = isinstance(value, (int, float)) and not isinstance(value, bool)
        return float(value) if ok else 0.0

    @classmethod
    def sorter(cls, method: str, params: dict[str, Any]) -> Callable[[Any], tuple[float, str]]:
        """A function giving an item's position (smaller comes first)."""
        descending = str(params.get("sortDirection", "desc")).lower() != "asc"
        sort_key = str(params.get("sortKey", "")).lower()
        name = "updatedAt" if sort_key in ("updatedat", "updated_at") else "createdAt"

        def position(item: Any) -> tuple[float, str]:  # noqa: ANN401
            if method == "thread/loaded/list":
                return (0.0, str(item))
            identity = str(item.get("id", ""))
            if method == "thread/search":
                return (-cls.number(item.get("score")), identity)
            stamp = cls.number(item.get(name))
            return (-stamp if descending else stamp, identity)

        return position

    @classmethod
    def items_of(cls, method: str, result: Any) -> list[Any] | None:  # noqa: ANN401
        """The page's items when the result has the list shape, else None."""
        if not isinstance(result, dict) or not isinstance(result.get("data"), list):
            return None
        data = result["data"]
        if method == "thread/loaded/list":
            valid = all(isinstance(item, str) for item in data)
        else:
            valid = all(isinstance(item, dict) and isinstance(item.get("id"), str) for item in data)
        return data if valid else None


@dataclass
class Upstream:
    """One opened node of a connection."""

    node_id: str
    link: Link
    lock: asyncio.Lock = field(default_factory=asyncio.Lock)
    ready: bool = False
    reader: asyncio.Task | None = None
    gone: bool = False


class Router:
    """One client connection and the nodes behind it."""

    def __init__(self, client: Link, settings: Settings) -> None:
        """Holds the client's link and the connection's settings; nothing is opened yet."""
        self.client = client
        self.settings = settings
        self.upstreams: dict[str, Upstream] = {}
        self.opening: dict[str, asyncio.Task] = {}
        self.threads: dict[str, str] = {}
        self.pending: dict[tuple[str, tuple], tuple[Any, str]] = {}
        self.client_ids: set[tuple] = set()
        self.waiters: dict[tuple[str, str], asyncio.Future] = {}
        self.server_ids: dict[int, tuple[str, Any]] = {}
        self.reverse_ids: dict[tuple[str, tuple], int] = {}
        self.browser: dict[str, tuple[str, int]] = {}
        self.browser_epoch: dict[str, int] = {}
        self.browser_calls: dict[int, str] = {}
        self.browser_pending: dict[tuple[str, tuple], tuple[str, int | None]] = {}
        self.counter = itertools.count(1)
        self.internal = itertools.count(1)
        self.initialize: dict[str, Any] | None = None
        self.state = "new"
        self.client_initialized = False
        self.early_initialized = False
        self.cursor = Cursor(secrets.token_bytes(32))
        self.client_lock = asyncio.Lock()
        self.tasks: set[asyncio.Task] = set()
        self.closing = asyncio.Event()

    # -- the connection ------------------------------------------------------------------------

    async def run(self) -> None:
        """Serves the client until it or the home node goes away, then closes everything."""
        try:
            try:
                await self.upstream(self.settings.home, replay=False)
            except NETWORK_ERRORS:
                return
            await self.read_client()
        finally:
            await self.shutdown()

    async def shutdown(self) -> None:
        """Closes the client, every upstream and every task."""
        self.closing.set()
        for task in [*self.tasks, *self.opening.values()]:
            task.cancel()
        for held in list(self.upstreams.values()):
            held.gone = True
            if held.reader is not None and held.reader is not asyncio.current_task():
                held.reader.cancel()
            with contextlib.suppress(Exception):
                await held.link.close()
        for waiter in self.waiters.values():
            if not waiter.done():
                waiter.cancel()
        with contextlib.suppress(Exception):
            await self.client.close()

    async def to_client(self, message: dict[str, Any]) -> None:
        """Sends to the client with a bound; a client that cannot take it is closed."""
        if self.closing.is_set():
            return
        try:
            async with self.client_lock:
                await asyncio.wait_for(self.client.send(message), SEND_TIMEOUT_S)
        except NETWORK_ERRORS:
            self.closing.set()
            with contextlib.suppress(Exception):
                await self.client.close()

    async def read_client(self) -> None:
        """Reads the client's messages in order."""
        while not self.closing.is_set():
            try:
                message = await self.client.recv()
            except ValueError:
                await self.to_client(error_of(None, PARSE_ERROR, "Parse error"))
                continue
            except (OSError, ConnectionError):
                return
            if message is None:
                return
            await self.from_client(message)

    # -- what the client sends -----------------------------------------------------------------

    async def from_client(self, message: dict[str, Any]) -> None:
        """Routes one client message."""
        method = message.get("method")
        has_id = "id" in message
        if not isinstance(method, str):
            if has_id and ("result" in message or "error" in message):
                await self.client_response(message)
            else:
                await self.to_client(error_of(None, INVALID_REQUEST, "Invalid request"))
            return
        params = message.get("params")
        if params is not None and not isinstance(params, dict):
            if has_id:
                await self.to_client(error_of(message["id"], INVALID_PARAMS, "Invalid params"))
            return
        if not has_id:
            await self.client_notification(method)
            return
        request_id = message["id"]
        key = await self.admit_request(request_id)
        if key is None:
            return
        if method == "initialize":
            await self.client_initialize(request_id, key, params or {})
        elif self.state != "ready":
            await self.to_client(error_of(request_id, INVALID_REQUEST, "Not initialized"))
        else:
            self.client_ids.add(key)
            await self.dispatch(request_id, key, method, params or {})

    async def admit_request(self, request_id: Any) -> tuple | None:  # noqa: ANN401
        """The key of a client request id when it may be used now; else it answers and gives None."""
        key = key_of(request_id)
        if key is None or (isinstance(request_id, str) and request_id.startswith(INTERNAL_PREFIX)):
            await self.to_client(error_of(None, INVALID_REQUEST, "Invalid request id"))
        elif key in self.client_ids:
            await self.to_client(error_of(request_id, INVALID_REQUEST, "Request id already in use"))
        elif len(self.client_ids) >= MAX_PENDING:
            text = "Server overloaded; retry later."
            await self.to_client(error_of(request_id, OVERLOADED, text))
        else:
            return key
        return None

    async def client_notification(self, method: str) -> None:
        """`initialized` goes to every upstream that is ready; any other notification is dropped."""
        if method == "initialized" and self.state == "initializing":
            self.early_initialized = True
            return
        if method != "initialized" or self.state != "ready" or self.client_initialized:
            return
        self.client_initialized = True
        for held in list(self.upstreams.values()):
            if held.ready:
                await self.send_to(held, {"method": "initialized"})

    async def client_initialize(
        self,
        request_id: Any,  # noqa: ANN401
        key: tuple,
        params: dict[str, Any],
    ) -> None:
        """The one `initialize`: the home node answers, the others get a replay."""
        if self.state != "new":
            await self.to_client(error_of(request_id, INVALID_REQUEST, "Already initialized"))
            return
        self.state = "initializing"
        self.initialize = params
        self.client_ids.add(key)
        home = self.upstreams[self.settings.home]
        self.pending[(home.node_id, key)] = (request_id, "initialize")
        if not await self.send_to(
            home, {"id": request_id, "method": "initialize", "params": params}
        ):
            await self.fail_pending(home.node_id)

    async def client_response(self, message: dict[str, Any]) -> None:
        """The client's answer to a server request: mapped back, once; any other id is dropped."""
        value = message.get("id")
        if isinstance(value, bool) or not isinstance(value, int) or value not in self.server_ids:
            return
        node_id, upstream_id = self.server_ids.pop(value)
        held = self.upstreams.get(node_id)
        if value in self.browser_calls:
            await self.browser_answer(held, node_id, upstream_id, value, message)
            return
        if held is None or held.gone:
            return
        answer = {"id": upstream_id}
        answer.update({name: message[name] for name in ("result", "error") if name in message})
        await self.send_to(held, answer)

    async def dispatch(
        self,
        request_id: Any,  # noqa: ANN401
        key: tuple,
        method: str,
        params: dict[str, Any],
    ) -> None:
        """Chooses the node (or all of them) for a request and hands it on."""
        if method.startswith(BROWSER_PREFIX):
            await self.browser_request(request_id, key, method, params)
            return
        if method in LIST_METHODS:
            self.spawn(self.merged_list(request_id, key, method, params))
            return
        thread = thread_id_of(params)
        if thread is not None:
            node_id = await self.owner_of(thread)
        elif method == "thread/start":
            node_id = await self.placed(params)
        else:
            node_id = self.settings.home
        try:
            held = await self.upstream(node_id)
        except NETWORK_ERRORS:
            self.client_ids.discard(key)
            text = "The node holding this request is not reachable."
            await self.to_client(error_of(request_id, INTERNAL_ERROR, text))
            return
        self.pending[(node_id, key)] = (request_id, method)
        frame: dict[str, Any] = {"id": request_id, "method": method}
        if params:
            frame["params"] = params
        if not await self.send_to(held, frame):
            await self.fail_pending(node_id)

    async def owner_of(self, thread: str) -> str:
        """The node that holds a thread: the map, else the locator, else the home node."""
        known = self.threads.get(thread)
        if known is not None:
            return known
        if self.settings.locate is not None:
            try:
                found = await asyncio.wait_for(
                    self.settings.locate(thread), self.settings.node_timeout
                )
            except NETWORK_ERRORS:
                found = None
            if found in self.settings.nodes:
                self.learn(str(found), thread)
                return str(found)
        return self.settings.home

    async def placed(self, params: dict[str, Any]) -> str:
        """The node a new thread goes to; the home node when the hook fails or names a stranger."""
        if self.settings.place is None:
            return self.settings.home
        try:
            chosen = await asyncio.wait_for(self.settings.place(params), self.settings.node_timeout)
        except NETWORK_ERRORS:
            return self.settings.home
        return str(chosen) if chosen in self.settings.nodes else self.settings.home

    # -- the upstreams -------------------------------------------------------------------------

    def spawn(self, coroutine: Awaitable[None]) -> None:
        """Runs a task that does not block the client's reader."""
        task = asyncio.ensure_future(coroutine)
        self.tasks.add(task)
        task.add_done_callback(self.tasks.discard)

    async def upstream(self, node_id: str, replay: bool = True) -> Upstream:
        """The opened upstream of a node; opens it (once, shared) when needed.

        Raises:
            ConnectionError: For a node outside this connection's set, or one that failed to open.
        """
        if node_id not in self.settings.nodes:
            msg = "node not allowed"
            raise ConnectionError(msg)
        held = self.upstreams.get(node_id)
        if held is not None and held.ready and not held.gone:
            return held
        task = self.opening.get(node_id)
        if task is None:
            task = asyncio.ensure_future(self.open_node(node_id, replay))
            self.opening[node_id] = task
        try:
            return await asyncio.wait_for(asyncio.shield(task), self.settings.node_timeout * 2)
        finally:
            if task.done():
                self.opening.pop(node_id, None)
                if not task.cancelled():
                    task.exception()

    async def open_node(self, node_id: str, replay: bool) -> Upstream:
        """Dials a node, starts its reader and replays the client's handshake."""
        link = await asyncio.wait_for(self.settings.opener(node_id), self.settings.node_timeout)
        held = Upstream(node_id, link)
        self.upstreams[node_id] = held
        held.reader = asyncio.ensure_future(self.read_upstream(held))
        if replay and self.initialize is not None:
            try:
                answer = await self.ask(held, "initialize", self.initialize)
            except BaseException:
                await self.drop_upstream(held)
                raise
            if not isinstance(answer, dict) or "result" not in answer:
                await self.drop_upstream(held)
                msg = "node refused the handshake"
                raise ConnectionError(msg)
            if self.client_initialized:
                await self.send_to(held, {"method": "initialized"})
        held.ready = True
        return held

    async def ask(
        self, held: Upstream, method: str, params: dict[str, Any]
    ) -> dict[str, Any] | None:
        """Sends a router-owned request and waits (bounded) for its answer."""
        name = f"{INTERNAL_PREFIX}{next(self.internal)}"
        waiter = asyncio.get_running_loop().create_future()
        self.waiters[(held.node_id, name)] = waiter
        try:
            if not await self.send_to(held, {"id": name, "method": method, "params": params}):
                return None
            return await asyncio.wait_for(waiter, self.settings.node_timeout)
        except TimeoutError:
            return None
        finally:
            self.waiters.pop((held.node_id, name), None)

    async def send_to(self, held: Upstream, message: dict[str, Any]) -> bool:
        """Sends to an upstream with a bound; False (and the node dropped) when it fails."""
        if held.gone:
            return False
        try:
            async with held.lock:
                await asyncio.wait_for(held.link.send(message), SEND_TIMEOUT_S)
        except NETWORK_ERRORS:
            self.spawn(self.drop_upstream(held))
            return False
        return True

    async def drop_upstream(self, held: Upstream) -> None:
        """A node went away: its pending requests fail, its server requests are forgotten."""
        if held.gone:
            return
        held.gone = True
        if self.upstreams.get(held.node_id) is held:
            del self.upstreams[held.node_id]
        if held.reader is not None and held.reader is not asyncio.current_task():
            held.reader.cancel()
        with contextlib.suppress(Exception):
            await held.link.close()
        for waiter_key in [name for name in self.waiters if name[0] == held.node_id]:
            waiter = self.waiters.get(waiter_key)
            if waiter is not None and not waiter.done():
                waiter.set_result(None)
        await self.fail_pending(held.node_id)
        self.forget_browser(held.node_id)
        for number in [n for n, owner in self.server_ids.items() if owner[0] == held.node_id]:
            del self.server_ids[number]
        for slot in [slot for slot in self.reverse_ids if slot[0] == held.node_id]:
            del self.reverse_ids[slot]
        if held.node_id == self.settings.home:
            self.closing.set()
            with contextlib.suppress(Exception):
                await self.client.close()

    def forget_browser(self, node_id: str) -> None:
        """A node went away: its attachments, waiting calls and attach requests are forgotten."""
        for number in [n for n, owner in self.server_ids.items() if owner[0] == node_id]:
            self.browser_calls.pop(number, None)
        for session in [name for name, owner in self.browser.items() if owner[0] == node_id]:
            del self.browser[session]
        for slot in [slot for slot in self.browser_pending if slot[0] == node_id]:
            del self.browser_pending[slot]

    async def fail_pending(self, node_id: str) -> None:
        """Answers every request waiting on a node with -32603."""
        for slot in [slot for slot in self.pending if slot[0] == node_id]:
            request_id, _ = self.pending.pop(slot)
            self.client_ids.discard(slot[1])
            await self.to_client(
                error_of(request_id, INTERNAL_ERROR, "The node holding this request went away.")
            )

    async def read_upstream(self, held: Upstream) -> None:
        """Reads one node's messages until it closes or sends something unusable."""
        try:
            while True:
                message = await held.link.recv()
                if message is None:
                    break
                await self.from_node(held, message)
        except (ValueError, OSError, ConnectionError):
            pass
        except asyncio.CancelledError:
            return
        await self.drop_upstream(held)

    # -- what a node sends ---------------------------------------------------------------------

    async def from_node(self, held: Upstream, message: dict[str, Any]) -> None:
        """Routes one message of a node to the client, the waiting task, or nowhere."""
        method = message.get("method")
        if isinstance(method, str):
            if "id" in message:
                await self.node_request(held, method, message)
            else:
                await self.node_notification(held, method, message.get("params"))
            return
        if "id" not in message or not ("result" in message or "error" in message):
            return
        if isinstance(message["id"], str) and message["id"].startswith(INTERNAL_PREFIX):
            waiter = self.waiters.get((held.node_id, message["id"]))
            if waiter is not None and not waiter.done():
                waiter.set_result(message)
            return
        key = key_of(message["id"])
        slot = self.pending.pop((held.node_id, key), None) if key is not None else None
        if slot is None or key is None:
            return
        self.client_ids.discard(key)
        answer = await self.shaped(held, key, slot[1], dict(message))
        await self.to_client(answer)
        if slot[1] == "initialize" and self.state == "ready" and self.early_initialized:
            await self.client_notification("initialized")

    async def shaped(
        self, held: Upstream, key: tuple, method: str, answer: dict[str, Any]
    ) -> dict[str, Any]:
        """What the client gets for a node's answer to its request."""
        if method in (BROWSER_ATTACH, BROWSER_DETACH):
            return await self.browser_answered(held, key, method, answer)
        if method == "initialize":
            self.initialized_answer(answer)
        elif "result" in answer and not self.learned(held.node_id, method, answer["result"]):
            return error_of(
                answer["id"], INTERNAL_ERROR, "The node named a thread it does not hold."
            )
        return answer

    def learned(self, node_id: str, method: str, result: Any) -> bool:  # noqa: ANN401
        """Records the threads a result names; False when a node names one that another node holds."""
        learnt = [self.learn(node_id, thread) for thread in threads_of(method, result)]
        return all(learnt)

    def initialized_answer(self, answer: dict[str, Any]) -> None:
        """Marks the connection ready when the home node accepted; hides the host path."""
        if isinstance(answer.get("result"), dict):
            answer["result"] = {**answer["result"], "codexHome": self.settings.codex_home}
            self.state = "ready"
        else:
            self.state = "new"
            self.initialize = None

    def learn(self, node_id: str, thread: str) -> bool:
        """Maps a thread to a node when it is new; True when this node holds it."""
        owner = self.threads.get(thread)
        if owner is not None:
            return owner == node_id
        if len(self.threads) >= MAX_THREADS:
            return False
        self.threads[thread] = node_id
        return True

    async def node_request(self, held: Upstream, method: str, message: dict[str, Any]) -> None:
        """A server request: one id space for all nodes."""
        key = key_of(message["id"])
        if key is None or (not held.ready and held.node_id != self.settings.home):
            return
        if method.startswith(BROWSER_PREFIX):
            await self.node_browser_call(held, method, key, message)
            return
        thread = thread_id_of(message.get("params"))
        if thread is not None and self.threads.get(thread, held.node_id) != held.node_id:
            return
        if self.reverse_ids.get((held.node_id, key)) in self.server_ids:
            return
        if len(self.server_ids) >= MAX_SERVER_REQUESTS:
            await self.send_to(
                held, error_of(message["id"], OVERLOADED, "Server overloaded; retry later.")
            )
            return
        number = next(self.counter)
        while len(self.reverse_ids) >= MAX_SERVER_REQUESTS * 2:
            del self.reverse_ids[next(iter(self.reverse_ids))]
        self.server_ids[number] = (held.node_id, message["id"])
        self.reverse_ids[(held.node_id, key)] = number
        await self.to_client({**message, "id": number})

    async def node_notification(self, held: Upstream, method: str, params: Any) -> None:  # noqa: ANN401
        """A notification: global ones once from the home node, thread ones only from the holder."""
        out: dict[str, Any] = {"method": method}
        if params is not None:
            out["params"] = params
        if method in GLOBAL_NOTIFICATIONS:
            if held.node_id == self.settings.home:
                await self.to_client(out)
            return
        if method == "serverRequest/resolved":
            await self.node_resolved(held, params)
            return
        thread = thread_id_of(params)
        if thread is not None:
            if method == "thread/started":
                if not self.learn(held.node_id, thread):
                    return
            elif self.threads.get(thread, held.node_id) != held.node_id:
                return
        await self.to_client(out)

    async def node_resolved(self, held: Upstream, params: Any) -> None:  # noqa: ANN401
        """`serverRequest/resolved`: the id is mapped to the client's id space; unknown ids drop."""
        if not isinstance(params, dict):
            return
        key = key_of(params.get("requestId"))
        number = self.reverse_ids.pop((held.node_id, key), None) if key is not None else None
        if number is None:
            return
        self.server_ids.pop(number, None)
        self.browser_calls.pop(number, None)
        await self.to_client(
            {"method": "serverRequest/resolved", "params": {**params, "requestId": number}}
        )

    # -- the browser reverse channel -----------------------------------------------------------

    async def browser_request(
        self,
        request_id: Any,  # noqa: ANN401
        key: tuple,
        method: str,
        params: dict[str, Any],
    ) -> None:
        """The client's attach or detach: checked, recorded here, then handed to the node."""
        session = self.browser_params(method, params)
        node_id = self.threads.get(session) if session is not None else None
        epoch = params.get("epoch")
        problem: tuple[int, str] | None = None
        if method not in (BROWSER_ATTACH, BROWSER_DETACH):
            problem = (-32601, "Method not found")
        elif session is None or node_id is None or self.stale_epoch(method, session, epoch):
            problem = (INVALID_PARAMS, "Invalid params")
        if problem is not None or session is None or node_id is None:
            self.client_ids.discard(key)
            claimed = params.get("session_id")
            if method == BROWSER_ATTACH and isinstance(claimed, str):
                await self.end_browser(claimed)
            code, text = problem or (INVALID_PARAMS, "Invalid params")
            await self.to_client(error_of(request_id, code, text))
            return
        await self.end_browser(session)
        if method == BROWSER_ATTACH:
            self.browser[session] = (node_id, cast(int, epoch))
            self.browser_epoch[session] = cast(int, epoch)
        try:
            held = await self.upstream(node_id)
        except NETWORK_ERRORS:
            await self.end_browser(session)
            self.client_ids.discard(key)
            text = "The node holding this request is not reachable."
            await self.to_client(error_of(request_id, INTERNAL_ERROR, text))
            return
        self.pending[(node_id, key)] = (request_id, method)
        self.browser_pending[(node_id, key)] = (
            session,
            cast(int, epoch) if method == BROWSER_ATTACH else None,
        )
        if not await self.send_to(held, {"id": request_id, "method": method, "params": params}):
            await self.fail_pending(node_id)

    def stale_epoch(self, method: str, session: str, epoch: Any) -> bool:  # noqa: ANN401
        """Whether an attach names an epoch that is not larger than every one seen."""
        return method == BROWSER_ATTACH and epoch <= self.browser_epoch.get(session, 0)

    @staticmethod
    def browser_params(method: str, params: dict[str, Any]) -> str | None:
        """The session id of an attach or detach whose members are exactly the expected ones."""
        wanted = {"session_id", "epoch"} if method == BROWSER_ATTACH else {"session_id"}
        session = params.get("session_id")
        epoch = params.get("epoch")
        ok = (
            set(params) == wanted
            and isinstance(session, str)
            and 0 < len(session) <= MAX_BROWSER_ID
        )
        if method == BROWSER_ATTACH:
            ok = ok and isinstance(epoch, int) and not isinstance(epoch, bool) and epoch >= 1
        return session if ok else None

    async def end_browser(self, session: str) -> None:
        """The session is no longer attached: every call still waiting is answered, closed."""
        self.browser.pop(session, None)
        for number in [n for n, owner in self.browser_calls.items() if owner == session]:
            self.browser_calls.pop(number, None)
            owner_node, upstream_id = self.server_ids.pop(number, (None, None))
            key = key_of(upstream_id)
            if owner_node is None or key is None:
                continue
            self.reverse_ids.pop((owner_node, key), None)
            held = self.upstreams.get(owner_node)
            if held is not None and not held.gone:
                await self.send_to(held, error_of(upstream_id, BROWSER_DETACHED, DETACHED_SENTENCE))

    async def browser_answered(
        self, held: Upstream, key: tuple, method: str, answer: dict[str, Any]
    ) -> dict[str, Any]:
        """The node's answer to an attach or detach: a refused attach leaves nothing attached."""
        slot = self.browser_pending.pop((held.node_id, key), None)
        accepted = isinstance(answer.get("result"), dict) and "error" not in answer
        if slot is not None and method == BROWSER_ATTACH and not accepted:
            session, epoch = slot
            # a late refusal of an older attach must not end a newer attachment
            if self.browser.get(session) == (held.node_id, epoch):
                await self.end_browser(session)
        if accepted:
            return {"id": answer["id"], "result": {}}
        return error_of(answer.get("id"), INTERNAL_ERROR, "The node did not accept the browser.")

    async def node_browser_call(
        self,
        held: Upstream,
        method: str,
        key: tuple,
        message: dict[str, Any],
    ) -> None:
        """A node's browser call: forwarded only while the client's attachment for it is live."""
        reply = message["id"]
        params = message.get("params")
        if method != BROWSER_CALL or not self.browser_call_valid(params):
            await self.send_to(held, error_of(reply, INVALID_PARAMS, "Invalid params"))
            return
        params = cast("dict[str, Any]", params)
        session = params["session_id"]
        owner = self.browser.get(session)
        busy = sum(1 for name in self.browser_calls.values() if name == session)
        if owner != (held.node_id, params["epoch"]) or self.threads.get(session) != held.node_id:
            await self.send_to(held, error_of(reply, BROWSER_DETACHED, DETACHED_SENTENCE))
            return
        if self.reverse_ids.get((held.node_id, key)) in self.server_ids:
            return
        if busy >= MAX_BROWSER_CALLS or len(self.server_ids) >= MAX_SERVER_REQUESTS:
            await self.send_to(held, error_of(reply, OVERLOADED, "Server overloaded; retry later."))
            return
        number = next(self.counter)
        while len(self.reverse_ids) >= MAX_SERVER_REQUESTS * 2:
            del self.reverse_ids[next(iter(self.reverse_ids))]
        self.server_ids[number] = (held.node_id, reply)
        self.reverse_ids[(held.node_id, key)] = number
        self.browser_calls[number] = session
        frame = {name: params[name] for name in sorted(BROWSER_CALL_KEYS)}
        await self.to_client({"id": number, "method": BROWSER_CALL, "params": frame})

    @staticmethod
    def browser_call_valid(params: Any) -> bool:  # noqa: ANN401
        """Whether a call's params are exactly the five members, each of the expected kind."""
        if not isinstance(params, dict) or set(params) != BROWSER_CALL_KEYS:
            return False
        epoch = params["epoch"]
        texts = (
            (params["session_id"], MAX_BROWSER_ID),
            (params["call_id"], MAX_BROWSER_ID),
            (params["tool"], MAX_BROWSER_TOOL),
        )
        if any(not isinstance(value, str) or not 0 < len(value) <= limit for value, limit in texts):
            return False
        if isinstance(epoch, bool) or not isinstance(epoch, int) or epoch < 1:
            return False
        arguments = params["arguments"]
        return (
            isinstance(arguments, dict)
            and len(json.dumps(arguments).encode()) <= MAX_BROWSER_ARGUMENTS
        )

    async def browser_answer(
        self,
        held: Upstream | None,
        node_id: str,
        upstream_id: Any,  # noqa: ANN401
        number: int,
        message: dict[str, Any],
    ) -> None:
        """The client's answer to a call, rebuilt member by member; any doubt is a refusal."""
        session = self.browser_calls.pop(number)
        key = key_of(upstream_id)
        if key is not None:
            self.reverse_ids.pop((node_id, key), None)
        if held is None or held.gone:
            return
        result = message.get("result")
        live = self.browser.get(session, (None, 0))[0] == node_id
        if not live:
            await self.send_to(held, error_of(upstream_id, BROWSER_DETACHED, DETACHED_SENTENCE))
        elif "error" in message or not self.browser_answer_valid(result):
            text = "The browser's answer was not usable."
            await self.send_to(held, error_of(upstream_id, INTERNAL_ERROR, text))
        else:
            answer = cast("dict[str, Any]", result)
            clean = {name: answer[name] for name in BROWSER_ANSWER_KEYS if name in answer}
            await self.send_to(held, {"id": upstream_id, "result": clean})

    @staticmethod
    def browser_answer_valid(result: Any) -> bool:  # noqa: ANN401
        """Whether an answer carries only named members, of the expected kind and size."""
        required = {"call_id", "is_error", "text", "untrusted"}
        if not isinstance(result, dict) or not required <= set(result) <= BROWSER_ANSWER_KEYS:
            return False
        image = result.get("image_png", "")
        return (
            isinstance(result["call_id"], str)
            and len(result["call_id"]) <= MAX_BROWSER_ID
            and result["is_error"] in (True, False)
            and isinstance(result["is_error"], bool)
            and isinstance(result["text"], str)
            and len(result["text"].encode()) <= MAX_BROWSER_TEXT
            and result["untrusted"] is True
            and isinstance(image, str)
            and len(image) <= MAX_BROWSER_IMAGE
        )

    # -- lists ---------------------------------------------------------------------------------

    async def merged_list(
        self,
        request_id: Any,  # noqa: ANN401
        key: tuple,
        method: str,
        params: dict[str, Any],
    ) -> None:
        """Answers a list request from every node, merged; always ends with exactly one answer."""
        try:
            answer = await self.merge(method, params)
        except asyncio.CancelledError:
            raise
        except Exception:  # noqa: BLE001 - the one answer must go out whatever went wrong
            answer = {"error": {"code": INTERNAL_ERROR, "message": "The list could not be merged."}}
        self.client_ids.discard(key)
        await self.to_client({"id": request_id, **answer})

    async def merge(self, method: str, params: dict[str, Any]) -> dict[str, Any]:
        """The merged answer (`result` or `error`) of a list request."""
        limit = DEFAULT_PAGE if params.get("limit") is None else params["limit"]
        if isinstance(limit, bool) or not isinstance(limit, int) or limit < 1:
            return {"error": {"code": INVALID_PARAMS, "message": "Invalid limit"}}
        limit = min(limit, MAX_PAGE)
        state: dict[str, Any] = dict.fromkeys(sorted(self.settings.nodes))
        boundary: list[Any] | None = None
        if params.get("cursor") is not None:
            decoded = self.cursor.decode(method, params["cursor"])
            if decoded is None or not set(decoded[0]) <= self.settings.nodes:
                return {"error": {"code": INVALID_REQUEST, "message": "Invalid cursor"}}
            state = {name: decoded[0].get(name, DONE) for name in sorted(self.settings.nodes)}
            boundary = decoded[1]
        position = Order.sorter(method, params)
        live = [name for name, value in state.items() if value != DONE]
        pages = await asyncio.gather(
            *(
                self.node_page(name, method, params, (state[name], limit, boundary), position)
                for name in live
            )
        )
        fetched = {
            name: page
            for name, page in zip(live, pages, strict=True)
            if page is not None and "items" in page
        }
        if not fetched:
            return self.no_page(live, pages)
        merged = sorted(
            (
                (position(item), name, item)
                for name, page in fetched.items()
                for item in page["items"]
            ),
            key=lambda row: (row[0], row[1]),
        )
        taken: dict[str, int] = {}
        out: list[Any] = []
        seen: set[str] = set()
        last = None
        for pos, name, item in merged:
            identity = item if isinstance(item, str) else item["id"]
            if identity not in seen:
                if len(out) >= limit:
                    break
                seen.add(identity)
                out.append(item)
                last = [pos[0], pos[1]]
            taken[name] = taken.get(name, 0) + 1
        following = dict(state)
        for name, page in fetched.items():
            if taken.get(name, 0) >= len(page["items"]):
                following[name] = page["next"] if page["next"] is not None else DONE
            else:
                following[name] = page["used"]
        more = any(value != DONE for value in following.values())
        cursor = (
            self.cursor.encode(method, following, last if last is not None else boundary)
            if more
            else None
        )
        return {"result": {"data": out, "nextCursor": cursor}}

    def no_page(self, live: list[str], pages: list[dict[str, Any] | None]) -> dict[str, Any]:
        """The answer when no node gave a page: the home node's error, else any, else -32603."""
        if not live:
            return {"result": {"data": [], "nextCursor": None}}
        errors = {
            name: page["error"]
            for name, page in zip(live, pages, strict=True)
            if page and "error" in page
        }
        error = errors.get(self.settings.home) or next(iter(errors.values()), None)
        return {"error": error or {"code": INTERNAL_ERROR, "message": "No node answered."}}

    async def node_page(
        self,
        node_id: str,
        method: str,
        params: dict[str, Any],
        start: tuple[Any, int, list[Any] | None],
        position: Callable[[Any], tuple[float, str]],
    ) -> dict[str, Any] | None:
        """One node's page after the boundary: items, the cursor used and the next one; or an error."""
        cursor, limit, boundary = start
        try:
            held = await self.upstream(node_id)
        except NETWORK_ERRORS:
            return None
        for _ in range(MAX_HOPS):
            sent = {**params, "limit": limit}
            sent.pop("cursor", None)
            if cursor is not None:
                sent["cursor"] = cursor
            answer = await self.ask(held, method, sent)
            if answer is None:
                return None
            if "error" in answer:
                return {"error": answer["error"]}
            items = Order.items_of(method, answer.get("result"))
            following = answer["result"].get("nextCursor") if items is not None else None
            if items is None or not (following is None or isinstance(following, str)):
                return None
            kept = [item for item in items if self.admit(node_id, method, item, boundary, position)]
            if kept or following is None:
                return {"items": kept, "used": cursor, "next": following}
            cursor = following
        return None

    def admit(
        self,
        node_id: str,
        method: str,
        item: Any,  # noqa: ANN401
        boundary: list[Any] | None,
        position: Callable[[Any], tuple[float, str]],
    ) -> bool:
        """True for an item after the boundary that this node may list (not another node's thread)."""
        if method == "thread/list" and not self.learn(node_id, item["id"]):
            return False
        return boundary is None or position(item) > tuple(boundary)


class WsLink:
    """A `Link` over an upgraded WebSocket stream: text frames, RFC 6455, bounded."""

    def __init__(
        self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter, server_side: bool
    ) -> None:
        """Wraps one side of an upgraded stream."""
        self.reader = reader
        self.writer = writer
        self.server_side = server_side
        self.closed = False

    async def send(self, message: dict[str, Any]) -> None:
        """Sends one text frame; a message over the limit is refused."""
        raw = json.dumps(message, separators=(",", ":")).encode()
        if self.closed or len(raw) > MAX_MESSAGE:
            msg = "link closed or message too large"
            raise ConnectionError(msg)
        self.writer.write(self.frame(0x1, raw))
        await self.writer.drain()

    def frame(self, opcode: int, payload: bytes) -> bytes:
        """One final frame; the client side masks (RFC 6455 §5.3)."""
        size = len(payload)
        mask_bit = 0 if self.server_side else 0x80
        head = bytes([0x80 | opcode])
        if size < 126:
            head += bytes([mask_bit | size])
        elif size < 65536:
            head += bytes([mask_bit | 126]) + struct.pack(">H", size)
        else:
            head += bytes([mask_bit | 127]) + struct.pack(">Q", size)
        if self.server_side:
            return head + payload
        key = secrets.token_bytes(4)
        return head + key + bytes(byte ^ key[index % 4] for index, byte in enumerate(payload))

    async def read_frame(self) -> tuple[bool, int, bytes]:
        """One frame: (final, opcode, payload). Raises ValueError for a break of the rules."""
        first, second = await self.reader.readexactly(2)
        if first & 0x70:
            msg = "reserved bits"
            raise ValueError(msg)
        masked = bool(second & 0x80)
        if masked != self.server_side:
            msg = "mask rule"
            raise ValueError(msg)
        size = second & 0x7F
        if size == 126:
            size = struct.unpack(">H", await self.reader.readexactly(2))[0]
        elif size == 127:
            size = struct.unpack(">Q", await self.reader.readexactly(8))[0]
        if size > MAX_MESSAGE:
            msg = "frame too large"
            raise ValueError(msg)
        key = await self.reader.readexactly(4) if masked else b""
        payload = await self.reader.readexactly(size)
        if masked:
            payload = bytes(byte ^ key[index % 4] for index, byte in enumerate(payload))
        opcode = first & 0x0F
        if opcode >= 0x8 and (not first & 0x80 or size > 125):
            msg = "control frame"
            raise ValueError(msg)
        return bool(first & 0x80), opcode, payload

    async def recv(self) -> dict[str, Any] | None:
        """The next JSON object; pings are answered here; None at a close."""
        text = b""
        started = False
        while True:
            try:
                final, opcode, payload = await self.read_frame()
            except (asyncio.IncompleteReadError, ConnectionError):
                return None
            if opcode == 0x8:
                with contextlib.suppress(Exception):
                    self.writer.write(self.frame(0x8, payload[:2]))
                    await self.writer.drain()
                return None
            if opcode == 0x9:
                self.writer.write(self.frame(0xA, payload))
                await self.writer.drain()
                continue
            if opcode == 0xA:
                continue
            if opcode not in (0x0, 0x1) or (opcode == 0x0) != started:
                msg = "frame order or binary"
                raise ValueError(msg)
            started = True
            text += payload
            if len(text) > MAX_MESSAGE:
                msg = "message too large"
                raise ValueError(msg)
            if final:
                break
        message = json.loads(text.decode("utf-8"))
        if not isinstance(message, dict):
            msg = "not an object"
            raise ValueError(msg)
        return message

    async def close(self) -> None:
        """Closes the stream."""
        if self.closed:
            return
        self.closed = True
        with contextlib.suppress(Exception):
            self.writer.write(self.frame(0x8, struct.pack(">H", 1000)))
            self.writer.close()
