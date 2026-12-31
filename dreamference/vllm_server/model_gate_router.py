# ruff: noqa: PLR2004 - JSON-RPC method names, error members and states are the protocol's literals
"""The router for remote sessions (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.3, row RS2).

With the router one client connection sees every node. The primary keeps the client's WebSocket
and opens one upstream per node it needs. Messages are JSON-RPC without the `jsonrpc` field. The
router is transport-neutral: a `Link` carries parsed messages (`WsLink` is the WebSocket one, the
tests use in-memory ones), so nothing reaches an upstream that the router did not parse and check.

Stdlib only; it is staged beside the gate's service like `model_gate_placement.py`. The gate loads it
for a primary with peers unless its `placement.json` says `"router": false` (the off-switch), and
for a primary without peers only when the file says `"router": true`; otherwise nothing here runs.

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
- A node that drops out (the home node included) PAUSES its threads (owner ruling S25); they
  never move to another node. Requests in flight to it answer -32603 (their result is unknown).
  Every subscribed thread of it gets `thread/status/changed` systemError and Codex's retrying
  `error` line with the reason and the time (UTC). Input to a paused thread (`HELD_METHODS` and
  approval answers) is held in order, bounded (-32001 beyond); anything else answers the pause
  sentence at once. The node is dialled again with a backoff for as long as the connection lives;
  when it answers, the handshake is replayed, each thread is re-subscribed with `thread/resume`,
  the held input is delivered in order and the thread's own status is shown again. A new thread
  is never placed on a paused node. Only the client going away ends the connection.
- The browser reverse channel (BROWSER_USE BR-4, RS-11): a frame with a top-level `ragon_browser`
  is the channel's and never JSON-RPC. The client's `attach`, `detach` and `reply` go to the node
  that holds the attached thread, that node's `call` goes to the client, and only while this
  client is attached in that epoch; the other end's kinds are dropped (`BrowserChannel`).
"""

import asyncio
import base64
import contextlib
import hashlib
import hmac
import itertools
import json
import re
import secrets
import struct
import time
from collections.abc import Awaitable, Callable
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Final, Protocol

try:
    from dreamference.vllm_server.model_gate_pause import PauseRegistry
except ImportError:  # staged beside the gate's service, where the package is not
    from model_gate_pause import PauseRegistry  # type: ignore[no-redef]

INVALID_REQUEST: Final[int] = -32600
FORK_REFUSED: Final[str] = (
    "This session is on another node and cannot be forked: nodes only compute the model, and every "
    "new session runs on the primary. Start a new session instead."
)
INVALID_PARAMS: Final[int] = -32602
INTERNAL_ERROR: Final[int] = -32603
PARSE_ERROR: Final[int] = -32700
OVERLOADED: Final[int] = -32001
FIXED_CODEX_HOME: Final[str] = "/ragon"
INTERNAL_PREFIX: Final[str] = "ragon-router:"
MAX_PENDING: Final[int] = 1024
MAX_HELD: Final[int] = 256
REDIAL_S: Final[tuple[float, ...]] = (1.0, 2.0, 4.0, 8.0, 16.0, 30.0)
SETTLE_S: Final[float] = 1.0
RESUME_TRIES: Final[int] = 5
# Input to a paused session that is kept and delivered when its node returns (owner ruling S25).
HELD_METHODS: Final[frozenset[str]] = frozenset(
    {
        "turn/start",
        "turn/steer",
        "turn/interrupt",
        "review/start",
        "thread/compact/start",
        "thread/name/set",
        "thread/archive",
        "thread/unarchive",
        "thread/rollback",
        "thread/unsubscribe",
        "thread/start",
    }
)
# Held input that is also written to the primary's registry: thread-scoped requests. A thread
# start and an unsubscribe mean something only to the connection that sent them.
PERSISTED_METHODS: Final[frozenset[str]] = HELD_METHODS - {"thread/start", "thread/unsubscribe"}
# Lists a paused node keeps its rows in (the remembered first page; D14).
REMEMBERED_LISTS: Final[frozenset[str]] = frozenset({"thread/list", "thread/loaded/list"})
MAX_SERVER_REQUESTS: Final[int] = 1024
MAX_THREADS: Final[int] = 65536
MAX_PAGE: Final[int] = 200
DEFAULT_PAGE: Final[int] = 25
MAX_HOPS: Final[int] = 8
NODE_TIMEOUT_S: Final[float] = 15.0
UPSTREAM_PING_S: Final[float] = 20.0
UPSTREAM_IDLE_S: Final[float] = 60.0
SEND_TIMEOUT_S: Final[float] = 10.0
MAX_MESSAGE: Final[int] = 16 * 1024 * 1024
WS_GUID: Final[bytes] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
WS_VERSION: Final[bytes] = b"13"
# The browser reverse channel: the names and limits of `ragon-rs/browser/src/reverse_wire.rs`.
BROWSER_TAG: Final[str] = "ragon_browser"
BROWSER_DETACHED: Final[str] = (
    "Your own browser is not reachable because this session is no longer attached to your computer."
)
BROWSER_CALL_KEYS: Final[frozenset[str]] = frozenset(
    {"session_id", "epoch", "call_id", "tool", "arguments"}
)
BROWSER_REPLY_KEYS: Final[frozenset[str]] = frozenset({"call_id", "is_error", "text", "untrusted"})
MAX_BROWSER_ID: Final[int] = 128
MAX_BROWSER_TOOL: Final[int] = 64
MAX_BROWSER_CALL: Final[int] = 64 * 1024 + 1024
MAX_BROWSER_TEXT: Final[int] = 256 * 1024
MAX_BROWSER_IMAGE: Final[int] = 4 * MAX_BROWSER_TEXT
MAX_BROWSER_CALLS: Final[int] = 8
MAX_EPOCH: Final[int] = 2**64 - 1
HEAD_END: Final[bytes] = b"\r\n\r\n"
HEAD_MAX: Final[int] = 16384
DIAL_TIMEOUT_S: Final[float] = 10.0
TICKET_HEADER: Final[bytes] = b"ragon-node-ticket"
SIZE_HEADER: Final[bytes] = b"x-codex-websocket-max-unfragmented-message-bytes"
MAX_TIED: Final[int] = 1000
MAX_CURSOR: Final[int] = 65536
# Upstream cursors can be any string, including the empty string.
DONE: Final = False
LIST_METHODS: Final[frozenset[str]] = frozenset(
    {"thread/list", "thread/loaded/list", "thread/search"}
)
LEARNING_METHODS: Final[frozenset[str]] = frozenset(
    {"thread/start", "thread/resume", "thread/fork"}
)
HOME_ONLY_PREFIXES: Final[tuple[str, ...]] = (
    "account/",
    "fs/",
    "command/",
    "process/",
    "config/",
    "model/",
    "fuzzyFileSearch/",
    "externalAgentConfig/",
    "modelProvider/",
)
# Server requests whose protocol scope is a thread: the only ones a secondary node may raise.
# Everything else (account tokens, device attestation, current time, unknown) is device or
# account scoped and comes from the home node alone.
THREAD_REQUESTS: Final[frozenset[str]] = frozenset(
    {
        "item/commandExecution/requestApproval",
        "item/fileChange/requestApproval",
        "item/tool/requestUserInput",
        "mcpServer/elicitation/request",
        "item/permissions/requestApproval",
        "item/tool/call",
        "applyPatchApproval",
        "execCommandApproval",
    }
)
# The legacy (v1) server requests name their thread `conversationId`; every v2 one `threadId`.
LEGACY_REQUESTS: Final[frozenset[str]] = frozenset({"applyPatchApproval", "execCommandApproval"})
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


def always(node_id: str) -> Placer:
    """A placement hook that names one node for every new thread."""

    async def place(_params: dict[str, Any]) -> str:
        return node_id

    return place


@dataclass
class Settings:
    """What one client connection is allowed and where it lives."""

    home: str
    nodes: frozenset[str]
    opener: Opener
    locate: Locator | None = None
    place: Placer | None = None
    search: bool = False  # without a locator, ask the connection's nodes for an unknown thread
    codex_home: str = FIXED_CODEX_HOME
    node_timeout: float = NODE_TIMEOUT_S
    redial: tuple[float, ...] = REDIAL_S
    max_held: int = MAX_HELD
    clock: Callable[[], float] = time.time
    settle: float = SETTLE_S
    registry: Any = None  # the primary's PauseRegistry; None keeps a private one in memory
    # The account's managed settings (`model_gate_managed.py`): (method, params) -> params.
    managed: Callable[[str, dict[str, Any]], dict[str, Any]] | None = None
    account: str = ""


def pause_text(node_id: str, since: float) -> str:
    """The sentence every client sees for a paused session: the reason and since when (UTC)."""
    stamp = time.strftime("%H:%M", time.gmtime(since))
    return (
        f"Paused: node {node_id} is unreachable since {stamp} UTC. "
        "Your input is kept and runs when the node returns."
    )


def paused_name(node_id: str, since: float) -> str:
    """The prefix of a paused session's name in a list the router answers for its node (D14)."""
    stamp = time.strftime("%H:%M", time.gmtime(since))
    return f"Paused since {stamp} UTC (node {node_id} unreachable): "


def retrying(thread: str, turn: str, text: str) -> dict[str, Any]:
    """Codex's `error` notification with `willRetry`: clients show it as a status, not a failure."""
    return {
        "method": "error",
        "params": {
            "error": {"message": text, "codexErrorInfo": None, "additionalDetails": None},
            "willRetry": True,
            "threadId": thread,
            "turnId": turn,
        },
    }


def fingerprint(method: str, params: Any) -> str:  # noqa: ANN401
    """What a server request asks, so a reused id (a restarted node counts from 0) is told apart."""
    raw = json.dumps([method, params], sort_keys=True, separators=(",", ":"), default=str)
    return hashlib.sha256(raw.encode()).hexdigest()


def status_changed(thread: str, status: Any) -> dict[str, Any]:  # noqa: ANN401
    """Codex's `thread/status/changed` notification."""
    return {"method": "thread/status/changed", "params": {"threadId": thread, "status": status}}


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
    """The `threadId` of a message's params (or the legacy `conversationId`), None when none."""
    if isinstance(params, dict):
        for name in ("threadId", "conversationId"):
            value = params.get(name)
            if isinstance(value, str) and value:
                return value
    return None


def ids_conflict(params: Any) -> bool:  # noqa: ANN401
    """True when `threadId` or the legacy `conversationId` is malformed, or the two disagree.

    A field that is present (not null) must be a non-empty string: an empty or non-string one
    beside the other would route by one field while the receiver reads the other.
    """
    if isinstance(params, dict):
        present = [params.get(name) for name in ("threadId", "conversationId")]
        present = [v for v in present if v is not None]
        if any(not isinstance(v, str) or not v for v in present):
            return True
        return len(present) == 2 and present[0] != present[1]
    return False


def request_thread_of(method: str, params: Any) -> str | None:  # noqa: ANN401
    """The thread of a server request, read from the one field its version deserializes."""
    if not isinstance(params, dict):
        return None
    value = params.get("conversationId" if method in LEGACY_REQUESTS else "threadId")
    return value if isinstance(value, str) and value else None


def home_only(method: str) -> bool:
    """True for the account-level (and other host-level) methods: the home node alone, always."""
    return method.startswith(HOME_ONLY_PREFIXES)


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

    @staticmethod
    def query(method: str, params: dict[str, Any]) -> str:
        """Bind a continuation to its method, filters and order, allowing a different page size."""
        filters = {k: v for k, v in params.items() if k not in ("limit", "cursor")}
        if method != "thread/loaded/list":
            filters["sortDirection"] = Order.direction(method, params)
        body = json.dumps([method, filters], separators=(",", ":"), sort_keys=True).encode()
        return hashlib.sha256(body).hexdigest()

    def encode(
        self, query: str, state: dict[str, Any], boundary: list[Any] | None, width: int
    ) -> str:
        """Signs and encodes a position."""
        raw = json.dumps(
            {"q": query, "n": state, "b": boundary, "w": width},
            separators=(",", ":"),
            sort_keys=True,
        ).encode()
        if len(raw) + 16 > MAX_CURSOR * 3 // 4:
            msg = "merged cursor exceeds the wire limit"
            raise ValueError(msg)
        return base64.urlsafe_b64encode(self.tag(raw) + raw).decode().rstrip("=")

    def decode(
        self, query: str, text: object
    ) -> tuple[dict[str, Any], list[Any] | None, int] | None:
        """The position a cursor of this connection and method holds; None for anything else."""
        if not isinstance(text, str) or len(text) > MAX_CURSOR:
            return None
        try:
            blob = base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))
            raw = blob[16:]
            if not hmac.compare_digest(blob[:16], self.tag(raw)):
                return None
            body = json.loads(raw)
        except (ValueError, RecursionError):
            return None
        if (
            not isinstance(body, dict)
            or body.get("q") != query
            or type(body.get("w")) is not int
            or not 1 <= body["w"] <= MAX_PAGE
            or not isinstance(body.get("n"), dict)
        ):
            return None
        boundary = body.get("b")
        if boundary is not None and not Order.boundary_ok(boundary, inclusive=True):
            return None
        return body["n"], boundary, body["w"]


class Order:
    """Codex's order of the lists (rust-v0.158.0 `thread.rs`, `thread_processor.rs`).

    `thread/list` and `thread/search` take `sortKey` in snake case (`created_at` by default,
    `updated_at`, `recency_at`; the list also `section_position`) and `sortDirection` (`desc` by
    default); both sort by the thread's `createdAt`, `updatedAt` or `recencyAt`. A list's items are
    threads, a search's items are `{"thread": ..., "snippet": ...}` (there is no score), and
    `thread/loaded/list` holds plain thread ids. Ties break by id so the merge is a total order.
    """

    KEYS: Final[dict[str, str]] = {
        "created_at": "createdAt",
        "updated_at": "updatedAt",
        "recency_at": "recencyAt",
        "section_position": "createdAt",
    }

    @staticmethod
    def number(value: Any) -> float:  # noqa: ANN401
        """A sort value; anything but a number sorts as 0."""
        ok = isinstance(value, (int, float)) and not isinstance(value, bool)
        return float(value) if ok else 0.0

    @classmethod
    def thread_of(cls, method: str, item: Any) -> dict[str, Any] | None:  # noqa: ANN401
        """The thread object inside a list or search item; None for any other shape."""
        thread = (
            item.get("thread") if method == "thread/search" and isinstance(item, dict) else item
        )
        if isinstance(thread, dict) and isinstance(thread.get("id"), str) and thread["id"]:
            return thread
        return None

    @classmethod
    def identity(cls, method: str, item: Any) -> str:  # noqa: ANN401
        """The thread id of an item (callers have checked the shape with `page_of`)."""
        if method == "thread/loaded/list":
            return str(item)
        thread = cls.thread_of(method, item)
        return thread["id"] if thread is not None else ""

    @classmethod
    def invalid(cls, method: str, params: dict[str, Any]) -> str | None:
        """Why a list request's sort parameters are refused; None when they are fine.

        Anything outside Codex's enums is refused (-32602), as Codex's own parser would.
        """
        if method == "thread/loaded/list":
            return None
        key = params.get("sortKey")
        if key is not None and (
            not isinstance(key, str)
            or key not in cls.KEYS
            or (key == "section_position" and method != "thread/list")
        ):
            return "Invalid sortKey"
        direction = params.get("sortDirection")
        if direction is not None and (
            not isinstance(direction, str) or direction not in ("asc", "desc")
        ):
            return "Invalid sortDirection"
        return None

    @staticmethod
    def ranked(method: str, params: dict[str, Any]) -> bool:
        """True for a list in the nodes' own section order, which has no value to merge by."""
        return method == "thread/list" and params.get("sortKey") == "section_position"

    @classmethod
    def direction(cls, method: str, params: dict[str, Any]) -> str:
        """Codex defaults section positions to ascending and timestamps to descending."""
        return params.get("sortDirection") or ("asc" if cls.ranked(method, params) else "desc")

    @staticmethod
    def place_ok(ranked: bool, value: Any, width: int) -> bool:  # noqa: ANN401
        """A ranked position keeps the cursor, rows consumed on that page and total rows consumed."""
        if value is DONE:
            return True
        if not ranked:
            return value is None or isinstance(value, str)
        return (
            isinstance(value, list)
            and len(value) == 3
            and (value[0] is DONE or value[0] is None or isinstance(value[0], str))
            and all(type(n) is int for n in value[1:])
            and 0 <= value[1] < width
            and value[1] <= value[2]
        )

    @staticmethod
    def rows(
        fetched: dict[str, dict[str, Any]],
        ranked_state: dict[str, Any] | None,
        position: Callable[[Any], tuple[float, str]],
        reverse_nodes: bool = False,
    ) -> list[tuple[tuple[float, str], str, Any]]:
        """Every fetched item with its place, in merge order.

        A ranked list (`ranked_state` given) has no value to merge by: section positions are per
        node and are not in a thread's fields. It is a round robin, the nth item of every node
        before the n+1th of any, nodes by id.
        """
        rows: list[tuple[tuple[float, str], str, Any]] = []
        through: tuple[float, str] | None = None
        for name, page in fetched.items():
            base = ranked_state[name][2] if ranked_state is not None else 0
            places = [
                (base + index, "") if ranked_state is not None else position(item)
                for index, item in enumerate(page["items"])
            ]
            rows.extend(
                (place, name, item) for place, item in zip(places, page["items"], strict=True)
            )
            if page["next"] is not None:
                # A short upstream page can hide an item that precedes other nodes' visible rows.
                # An empty scan has a checkpoint but gives no evidence about the next sort key.
                if not places:
                    return []
                last = max(places)
                through = last if through is None else min(through, last)
        if through is not None:
            rows = [row for row in rows if row[0] <= through]
        rows.sort(key=lambda row: row[1], reverse=reverse_nodes)
        return sorted(rows, key=lambda row: row[0])

    @staticmethod
    def following(
        state: dict[str, Any],
        fetched: dict[str, dict[str, Any]],
        taken: dict[str, int],
        ranked: bool,
    ) -> dict[str, Any]:
        """Where each node goes on after this page: the cursor to use, or DONE."""
        result = dict(state)
        for name, page in fetched.items():
            count = taken.get(name, 0)
            whole = count >= len(page["items"])
            if not ranked:
                result[name] = (
                    (page["next"] if page["next"] is not None else DONE) if whole else page["used"]
                )
            elif whole and page["next"] is None:
                result[name] = [DONE, 0, state[name][2] + count]
            else:
                rank = state[name][2]
                cursor = page["next"] if whole else page["used"]
                skip = page.get("remaining", 0) if whole else page["skip"] + count
                result[name] = [cursor, skip, rank + count]
        return result

    @classmethod
    def boundary_ok(cls, boundary: Any, *, inclusive: bool = False) -> bool:  # noqa: ANN401
        """True for a boundary of the form [sort value, [ids taken at that value]]."""
        if not (isinstance(boundary, list) and len(boundary) == 2):
            return False
        stamp, ids = boundary
        return (
            isinstance(stamp, (int, float))
            and not isinstance(stamp, bool)
            and isinstance(ids, list)
            and (inclusive or bool(ids))
            and len(ids) <= MAX_TIED
            and all(isinstance(name, str) for name in ids)
        )

    @classmethod
    def after(cls, method: str, position: tuple[float, str], boundary: list[Any] | None) -> bool:
        """True for an item that comes after the boundary (not yet given to the client).

        The sort values are Unix seconds, so many threads can share one. A node orders such a tie
        by its own finer clock, not by id; the boundary therefore names the ids already taken at
        its value, and a tied item is new unless named. (The loaded list is ordered by id, which
        is total, so its boundary is just the last id.)
        """
        if boundary is None:
            return True
        stamp, taken = boundary
        if method == "thread/loaded/list":
            return bool(taken) and position[1] > taken[-1]
        if position[0] != stamp:
            return position[0] > stamp
        return position[1] not in taken

    @classmethod
    def mark(cls, method: str, last: list[Any] | None, position: tuple[float, str]) -> list[Any]:
        """The boundary after giving the client an item at this position.

        Raises:
            ValueError: When more than `MAX_TIED` threads share one sort value (no cursor can name
                them; the request is answered -32603 rather than risk repeating or losing one).
        """
        if method != "thread/loaded/list" and last is not None and last[0] == position[0]:
            taken = [*last[1], position[1]]
            if len(taken) > MAX_TIED:
                msg = "too many threads share one timestamp"
                raise ValueError(msg)
            return [position[0], taken]
        return [position[0], [position[1]]]

    @classmethod
    def sorter(cls, method: str, params: dict[str, Any]) -> Callable[[Any], tuple[float, str]]:
        """A function giving an item's position (smaller comes first)."""
        descending = params.get("sortDirection") != "asc"
        asked = params.get("sortKey")
        name = cls.KEYS.get(asked, "createdAt") if isinstance(asked, str) else "createdAt"

        def position(item: Any) -> tuple[float, str]:  # noqa: ANN401
            if method == "thread/loaded/list":
                return (0.0, str(item))
            thread = cls.thread_of(method, item) or {}
            stamp = thread.get(name)
            if stamp is None and name == "recencyAt":
                stamp = thread.get("updatedAt")
            value = cls.number(stamp)
            return (-value if descending else value, str(thread.get("id", "")))

        return position

    @classmethod
    def page_of(
        cls,
        method: str,
        result: object,
        limit: int,
        visited: set[str | None],
    ) -> tuple[list[Any], str | None] | None:
        """Validate one upstream page and its opaque continuation before admitting any rows."""
        if not isinstance(result, dict) or not isinstance(result.get("data"), list):
            return None
        data = result["data"]
        if len(data) > limit:
            msg = "upstream page exceeds the requested limit"
            raise ValueError(msg)
        if method == "thread/loaded/list":
            valid = all(isinstance(item, str) for item in data)
        elif method == "thread/search":
            valid = all(
                cls.thread_of(method, item) is not None and isinstance(item.get("snippet"), str)
                for item in data
            )
        else:
            valid = all(cls.thread_of(method, item) is not None for item in data)
        following = result.get("nextCursor")
        backwards = result.get("backwardsCursor")
        if backwards is not None and (
            not isinstance(backwards, str) or len(backwards) > MAX_CURSOR
        ):
            raise ValueError("invalid upstream reverse cursor")
        if not valid or not (following is None or isinstance(following, str)):
            return None
        if following is not None and (len(following) > MAX_CURSOR or following in visited):
            msg = "invalid upstream continuation"
            raise ValueError(msg)
        return data, following


@dataclass
class Upstream:
    """One opened node of a connection."""

    node_id: str
    link: Link
    lock: asyncio.Lock = field(default_factory=asyncio.Lock)
    ready: bool = False
    reader: asyncio.Task | None = None
    watchdog: asyncio.Task | None = None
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
        # S25: a node that drops out pauses its threads; input to them waits here, in order.
        self.paused: dict[str, float] = {}
        self.held: list[tuple[str, str, Any]] = []
        self.held_numbers: set[int] = set()
        self.subscribed: set[str] = set()
        self.last_turn: dict[str, str] = {}
        self.asked: dict[int, tuple[str, str | None]] = {}
        self.replayed: set[int] = set()
        # The primary-wide pause (row 4): one `since` per node, rows and held input that outlive
        # this connection. `conn` names this connection's input in it.
        self.registry = settings.registry if settings.registry is not None else PauseRegistry(None)
        self.conn = secrets.token_hex(8)
        self.left_input = False
        self.browser = BrowserChannel(self)

    # -- the connection ------------------------------------------------------------------------

    async def run(self) -> None:
        """Serves the client until it or the home node goes away, then closes everything."""
        self.registry.attach(self.conn)
        try:
            try:
                await self.upstream(self.settings.home, replay=False)
            except NETWORK_ERRORS:
                return
            await self.read_client()
        finally:
            await self.shutdown()
            # What it held for a paused node stays in the registry for a delivery without it.
            self.left_input = self.registry.detach(self.conn)

    async def shutdown(self) -> None:
        """Closes the client, every upstream and every task."""
        self.closing.set()
        for task in [*self.tasks, *self.opening.values()]:
            task.cancel()
        for held in list(self.upstreams.values()):
            held.gone = True
            if held.watchdog is not None:
                held.watchdog.cancel()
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
        if BROWSER_TAG in message:
            await self.browser.from_client(message)
            return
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
            await self.dispatch(request_id, key, method, self.with_managed(method, params or {}))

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
        if value in self.held_numbers:
            return
        node_id, upstream_id = self.server_ids[value]
        answer = {"id": upstream_id}
        answer.update({name: message[name] for name in ("result", "error") if name in message})
        back = self.upstreams.get(node_id)
        asked_again = value in self.replayed and back is not None and not back.gone
        if node_id in self.paused and not asked_again:
            # Kept, with its id still mapped, so the node's replay after resume is not asked again.
            if len(self.held) < self.settings.max_held:
                self.held.append((node_id, "answer", (value, answer)))
                self.held_numbers.add(value)
            else:  # not kept: unmapped, so the node's replay asks the client again
                self.server_ids.pop(value, None)
                self.asked.pop(value, None)
            return
        del self.server_ids[value]
        self.asked.pop(value, None)
        held = self.upstreams.get(node_id)
        if held is None or held.gone:
            return
        await self.send_to(held, answer)

    async def dispatch(
        self,
        request_id: Any,  # noqa: ANN401
        key: tuple,
        method: str,
        params: dict[str, Any],
    ) -> None:
        """Chooses the node (or all of them) for a request and hands it on."""
        if ids_conflict(params):
            self.client_ids.discard(key)
            text = "threadId and conversationId name different threads."
            await self.to_client(error_of(request_id, INVALID_PARAMS, text))
            return
        if method in LIST_METHODS:
            self.spawn(self.merged_list(request_id, key, method, params))
            return
        thread = None if home_only(method) else thread_id_of(params)
        if thread is not None:
            node_id = await self.owner_of(thread)
            if method == "thread/fork" and node_id != self.settings.home:
                # A fork is a new thread: a node keeps the threads it has and starts none.
                self.client_ids.discard(key)
                await self.to_client(error_of(request_id, INVALID_REQUEST, FORK_REFUSED))
                return
        else:
            start = method == "thread/start"
            node_id = await self.placed(params) if start else self.settings.home
        if method == "thread/unsubscribe" and thread is not None:
            self.subscribed.discard(thread)
        if (
            node_id not in self.paused
            and node_id in self.registry.paused()
            and not self.is_open(node_id)
        ):
            await self.pause(node_id)  # another connection found it unreachable; same `since`
        try:
            held = await self.upstream(node_id)
        except NETWORK_ERRORS:
            await self.pause(node_id)
            await self.while_paused(node_id, request_id, key, (method, params))
            return
        self.pending[(node_id, key)] = (request_id, method)
        frame: dict[str, Any] = {"id": request_id, "method": method}
        if params is not None:
            frame["params"] = params
        if not await self.send_to(held, frame):
            await self.fail_pending(node_id)

    def with_managed(self, method: str, params: dict[str, Any]) -> dict[str, Any]:
        """A request's params with the account's managed settings, where it loads a thread."""
        managed = self.settings.managed
        return managed(method, params) if managed is not None else params

    async def owner_of(self, thread: str) -> str:
        """The node that holds a thread: the map, else the locator, else the home node."""
        known = self.threads.get(thread)
        if known is not None:
            return known
        locate = self.settings.locate or (self.find_owner if self.settings.search else None)
        if locate is not None:
            try:
                found = await asyncio.wait_for(locate(thread), self.settings.node_timeout)
            except NETWORK_ERRORS:
                found = None
            if isinstance(found, str) and found in self.settings.nodes:
                self.learn(str(found), thread)
                return str(found)
        return self.settings.home

    async def find_owner(self, thread: str) -> str | None:
        """A locator: asks each node of this connection for a thread; None when none holds it.

        `thread/read` loads nothing, so only the owner is ever asked to resume. A paused node is
        not asked, and the first node that has the thread answers without waiting for the others.
        """
        if self.settings.nodes == {self.settings.home}:
            return None

        async def probe(node_id: str) -> str | None:
            try:
                held = await self.upstream(node_id)
            except NETWORK_ERRORS:
                await self.unreachable(node_id)
                return None
            params = {"threadId": thread, "includeTurns": False}
            answer = await self.ask(held, "thread/read", params)
            result = (answer or {}).get("result")
            found = result.get("thread") if isinstance(result, dict) else None
            return node_id if isinstance(found, dict) and found.get("id") == thread else None

        probes = [
            asyncio.ensure_future(probe(node_id))
            for node_id in sorted(self.settings.nodes - self.stopped())
        ]
        try:
            for first in asyncio.as_completed(probes):
                node_id = await first
                if node_id is not None:
                    return node_id
            return None
        finally:
            for left in probes:
                left.cancel()

    async def placed(self, params: dict[str, Any]) -> str:
        """The node a new thread goes to; the home node when the hook fails or names a stranger.

        A hook that names the home node is obeyed while that node is paused: the start waits
        for it and does not move to another node.
        """
        if self.settings.place is None:
            return await self.unpaused(self.settings.home)
        try:
            chosen = await asyncio.wait_for(self.settings.place(params), self.settings.node_timeout)
        except NETWORK_ERRORS:
            return await self.unpaused(self.settings.home)
        if (
            isinstance(chosen, str)
            and chosen in self.settings.nodes
            and (chosen == self.settings.home or chosen not in self.stopped())
        ):
            return chosen
        return await self.unpaused(self.settings.home)

    # -- the upstreams -------------------------------------------------------------------------

    def spawn(self, coroutine: Awaitable[None]) -> None:
        """Runs a task that does not block the client's reader."""
        task = asyncio.ensure_future(coroutine)
        self.tasks.add(task)
        task.add_done_callback(self.tasks.discard)

    async def upstream(self, node_id: str, replay: bool = True, redial: bool = False) -> Upstream:
        """The opened upstream of a node; opens it (once, shared) when needed.

        Raises:
            ConnectionError: For a node outside this connection's set, or one that failed to open.
        """
        if node_id not in self.settings.nodes:
            msg = "node not allowed"
            raise ConnectionError(msg)
        if node_id in self.paused and not redial:
            msg = "node paused"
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
        if isinstance(link, WsLink):
            held.watchdog = asyncio.ensure_future(self.watch_upstream(held, link))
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
        self.registry.clear(node_id)  # it answered: no longer paused for anyone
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
        self.browser.lost(held)
        if held.watchdog is not None and held.watchdog is not asyncio.current_task():
            held.watchdog.cancel()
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
        if held.node_id == self.settings.home and self.state != "ready":
            # Without the home node's handshake the client can never be served.
            self.closing.set()
            with contextlib.suppress(Exception):
                await self.client.close()
            return
        # Its server requests stay mapped: a node keeps pending approvals across a disconnect and
        # replays them on `thread/resume` (Appendix A §3), so the client is not asked twice.
        await self.pause(held.node_id)

    async def fail_pending(self, node_id: str) -> None:
        """Answers every request waiting on a node with -32603."""
        for slot in [slot for slot in self.pending if slot[0] == node_id]:
            request_id, _ = self.pending.pop(slot)
            self.client_ids.discard(slot[1])
            await self.to_client(
                error_of(
                    request_id,
                    INTERNAL_ERROR,
                    f"Node {node_id} went away while handling this request; its result is unknown.",
                )
            )

    async def watch_upstream(self, held: Upstream, link: "WsLink") -> None:
        """Detect a dead connection even when its reader is still waiting for data."""
        while True:
            await asyncio.sleep(UPSTREAM_PING_S)
            if time.monotonic() - link.last_read >= UPSTREAM_IDLE_S:
                break
            try:
                await asyncio.wait_for(link.ping(), UPSTREAM_PING_S)
            except NETWORK_ERRORS:
                break
        await self.drop_upstream(held)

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
        if BROWSER_TAG in message:
            await self.browser.from_node(held, message)
            return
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
        await self.node_answer(held, slot, dict(message))

    async def node_answer(
        self, held: Upstream, slot: tuple[Any, str], answer: dict[str, Any]
    ) -> None:
        """A node's answer to a client request: learnt from, checked, then handed to the client."""
        if slot[1] == "initialize":
            self.initialized_answer(answer)
        elif "result" in answer and not self.learned(held.node_id, slot[1], answer["result"]):
            answer = error_of(
                answer["id"], INTERNAL_ERROR, "The node named a thread it does not hold."
            )
        elif "result" in answer and slot[1] in LEARNING_METHODS:
            for thread in threads_of(slot[1], answer["result"]):
                if len(self.subscribed) < MAX_THREADS:
                    self.subscribed.add(thread)
        await self.to_client(answer)
        if slot[1] == "initialize" and self.state == "ready" and self.early_initialized:
            await self.client_notification("initialized")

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

    def may_request(self, held: Upstream, method: str, params: Any) -> bool:  # noqa: ANN401
        """True when a node may raise this server request on this connection.

        Account-level and device-scoped requests (token refresh, attestation, ...) and requests
        with no thread come only from the home node, whatever params say (the rule of
        `may_notify`); a thread request only from the node that holds the thread, named in the
        field its version reads; a request naming two different threads (or a malformed one)
        from nobody.
        """
        if ids_conflict(params):
            return False
        home = held.node_id == self.settings.home
        thread = request_thread_of(method, params)
        if home_only(method) or method not in THREAD_REQUESTS or thread is None:
            return home
        return self.threads.get(thread, self.settings.home if home else None) == held.node_id

    async def node_request(self, held: Upstream, method: str, message: dict[str, Any]) -> None:
        """A server request: one id space for all nodes."""
        key = key_of(message["id"])
        if key is None or not held.ready:
            return
        if not self.may_request(held, method, message.get("params")):
            return
        params = message.get("params")
        known = self.reverse_ids.get((held.node_id, key))
        if known in self.server_ids:
            if self.asked.get(known, ("",))[0] == fingerprint(method, params):
                await self.replayed_request(held, known)
                return
            await self.forget_request(known)  # the id now names another request: a restart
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
        self.asked[number] = (fingerprint(method, params), thread_id_of(params))
        await self.to_client({**message, "id": number})

    async def node_notification(self, held: Upstream, method: str, params: Any) -> None:  # noqa: ANN401
        """A notification: global ones once from the home node, thread ones only from the holder."""
        if not held.ready:
            return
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
        if self.may_notify(held, method, params):
            if method == "turn/started":
                self.remember_turn(params)
            await self.to_client(out)

    def may_notify(self, held: Upstream, method: str, params: Any) -> bool:  # noqa: ANN401
        """True when this node may speak of the thread (or of nothing): its holder, or the home node.

        A host-scoped notification (files, commands, processes, searches, ...) is the home node's
        alone, whatever thread its params name.
        """
        if method == "thread/started":
            nested = params.get("thread") if isinstance(params, dict) else None
            thread = nested.get("id") if isinstance(nested, dict) else None
            return isinstance(thread, str) and bool(thread) and self.learn(held.node_id, thread)
        thread = thread_id_of(params)
        home = held.node_id == self.settings.home
        if ids_conflict(params):
            return False
        if thread is None or home_only(method):
            return home
        return self.threads.get(thread, self.settings.home if home else None) == held.node_id

    async def node_resolved(self, held: Upstream, params: Any) -> None:  # noqa: ANN401
        """`serverRequest/resolved`: the id is mapped to the client's id space; unknown ids drop."""
        if not isinstance(params, dict):
            return
        key = key_of(params.get("requestId"))
        number = self.reverse_ids.pop((held.node_id, key), None) if key is not None else None
        if number is None:
            return
        self.server_ids.pop(number, None)
        self.asked.pop(number, None)
        await self.to_client(
            {"method": "serverRequest/resolved", "params": {**params, "requestId": number}}
        )

    # -- S25: a node that drops out pauses its threads ---------------------------------------

    def remember_turn(self, params: Any) -> None:  # noqa: ANN401
        """Keeps the last turn id of a thread, for the pause line's `turnId`."""
        thread = thread_id_of(params)
        turn = params.get("turn") if isinstance(params, dict) else None
        ident = turn.get("id") if isinstance(turn, dict) else None
        if isinstance(thread, str) and isinstance(ident, str):
            if thread not in self.last_turn and len(self.last_turn) >= MAX_THREADS:
                return
            self.last_turn[thread] = ident

    def threads_on(self, node_id: str) -> list[str]:
        """The threads this connection is subscribed to that the node holds."""
        return sorted(t for t in self.subscribed if self.threads.get(t) == node_id)

    def stopped(self) -> set[str]:
        """The nodes paused here or for any client of the primary."""
        return set(self.paused) | set(self.registry.paused())

    def is_open(self, node_id: str) -> bool:
        """True when this connection has a working upstream to the node."""
        held = self.upstreams.get(node_id)
        return held is not None and held.ready and not held.gone

    async def unpaused(self, node_id: str) -> str:
        """The node itself unless it is paused; then the first live one (a new thread never waits)."""
        stopped = self.stopped()
        if node_id not in stopped:
            return node_id
        live = sorted(self.settings.nodes - stopped)
        return live[0] if live else node_id

    async def pause(self, node_id: str) -> None:
        """Pauses a node's threads: every subscribed thread is told the state, reason and time.

        Nothing is deleted and nothing moves to another node. The node is dialled again with a
        backoff for as long as the connection lives.
        """
        if node_id in self.paused or self.closing.is_set():
            return
        since = self.registry.pause(node_id, self.settings.clock(), "unreachable")
        self.paused[node_id] = since
        # A replay seen before this outage is no longer the node's question: an answer given now
        # is held until the node asks again.
        self.replayed = {n for n in self.replayed if self.server_ids.get(n, ("",))[0] != node_id}
        text = pause_text(node_id, since)
        for thread in self.threads_on(node_id):
            await self.to_client(status_changed(thread, {"type": "systemError"}))
            await self.to_client(retrying(thread, self.last_turn.get(thread, ""), text))
        self.spawn(self.redial(node_id))

    async def unreachable(self, node_id: str) -> None:
        """A dial failed: a node another client found paused is paused here too (no more waits)."""
        if node_id not in self.paused and self.registry.since(node_id) is not None:
            await self.pause(node_id)

    async def while_paused(
        self,
        node_id: str,
        request_id: Any,  # noqa: ANN401
        key: tuple,
        call: tuple[str, dict[str, Any]],
    ) -> None:
        """A request for a paused node: input is held in order, anything else answers at once."""
        method, params = call
        since = self.paused.get(node_id)
        if since is None:
            self.client_ids.discard(key)
            text = "The node holding this request is not reachable."
            await self.to_client(error_of(request_id, INTERNAL_ERROR, text))
            return
        if method not in HELD_METHODS:
            self.client_ids.discard(key)
            await self.to_client(error_of(request_id, INTERNAL_ERROR, pause_text(node_id, since)))
            return
        if len(self.held) >= self.settings.max_held:
            self.client_ids.discard(key)
            await self.to_client(
                error_of(request_id, OVERLOADED, "Server overloaded; retry later.")
            )
            return
        token = None
        if method in PERSISTED_METHODS and thread_id_of(params) is not None:
            who = (self.settings.account, self.conn)
            token = self.registry.hold(who, (node_id, method, params), self.initialize)
            if token is None:
                self.client_ids.discard(key)
                text = "Server overloaded; retry later."
                await self.to_client(error_of(request_id, OVERLOADED, text))
                return
        self.held.append((node_id, "request", (key, request_id, method, params, token)))

    async def redial(self, node_id: str) -> None:
        """Dials a paused node again until it answers and its threads are resumed."""
        delays = self.settings.redial
        attempt = 0
        while not self.closing.is_set() and node_id in self.paused:
            await asyncio.sleep(delays[min(attempt, len(delays) - 1)])
            attempt += 1
            try:
                held = await self.upstream(node_id, redial=True)
            except NETWORK_ERRORS:
                continue
            if await self.resume(held):
                return

    async def resume(self, held: Upstream) -> bool:
        """The node is back: re-subscribe its threads, deliver the held input in order, unpause."""
        node_id = held.node_id
        self.replayed = {n for n in self.replayed if self.server_ids.get(n, ("",))[0] != node_id}
        for thread in self.threads_on(node_id):
            answer = await self.resume_thread(held, thread)
            if held.gone:
                return False
            await self.after_resume(node_id, thread, answer)
        # The node replays its pending server requests after each resume; a held answer goes out
        # when its request comes back the same (`replayed_request`). What a node no longer asks
        # (it restarted) is resolved for the client.
        await asyncio.sleep(self.settings.settle)
        if held.gone:
            return False
        for number in [n for n, owner in self.server_ids.items() if owner[0] == node_id]:
            if number not in self.replayed:
                await self.forget_request(number)
        if not await self.deliver_held(held):
            return False
        self.paused.pop(node_id, None)
        await self.browser.hand_over(held)
        return True

    async def deliver_held(self, held: Upstream) -> bool:
        """The node's held input in order, then any held answer whose request it asked again.

        `client_response` sends an answer to a request already asked again at once; the second
        pass is the safety net, so no answer is stranded by the unpause.
        """
        node_id = held.node_id
        while True:
            entry = next(
                (item for item in self.held if item[0] == node_id and item[1] == "request"), None
            )
            if entry is None:
                break
            self.held.remove(entry)
            if not await self.deliver(held, entry):
                return False
        for entry in [
            item
            for item in self.held
            if item[0] == node_id and item[1] == "answer" and item[2][0] in self.replayed
        ]:
            self.held.remove(entry)
            if not await self.deliver(held, entry):
                return False
        return True

    async def resume_thread(self, held: Upstream, thread: str) -> dict[str, Any] | None:
        """`thread/resume`, retried while Codex says the thread is closing (-32600, retry)."""
        answer = None
        for _ in range(RESUME_TRIES):
            params = self.with_managed("thread/resume", {"threadId": thread})
            answer = await self.ask(held, "thread/resume", params)
            error = (answer or {}).get("error")
            text = error.get("message") if isinstance(error, dict) else None
            if not (isinstance(text, str) and "is closing" in text) or held.gone:
                return answer
            await asyncio.sleep(self.settings.settle / 2)
        return answer

    async def replayed_request(self, held: Upstream, number: int) -> None:
        """A pending request the node asked again after a return: its held answer goes out now."""
        self.replayed.add(number)
        entry = next(
            (item for item in self.held if item[1] == "answer" and item[2][0] == number), None
        )
        if entry is None:
            return
        self.held.remove(entry)
        await self.deliver(held, entry)

    async def forget_request(self, number: int) -> None:
        """A request the node no longer has: resolved for the client; a held answer is not sent."""
        owner = self.server_ids.pop(number, None)
        _, thread = self.asked.pop(number, ("", None))
        self.replayed.discard(number)
        if owner is None:
            return
        entry = next(
            (item for item in self.held if item[1] == "answer" and item[2][0] == number), None
        )
        params: dict[str, Any] = {"requestId": number}
        if thread is not None:
            params["threadId"] = thread
        await self.to_client({"method": "serverRequest/resolved", "params": params})
        if entry is None:
            return
        self.held.remove(entry)
        self.held_numbers.discard(number)
        if thread is not None:
            text = (
                f"Node {owner[0]} restarted while it was away; "
                "the answer given meanwhile was not delivered."
            )
            notice = retrying(thread, self.last_turn.get(thread, ""), text)
            notice["params"]["willRetry"] = False
            await self.to_client(notice)

    async def after_resume(
        self,
        node_id: str,
        thread: str,
        answer: dict[str, Any] | None,
    ) -> None:
        """Tells the client the thread's own status again, or why it could not be reopened."""
        result = (answer or {}).get("result")
        nested = result.get("thread") if isinstance(result, dict) else None
        status = nested.get("status") if isinstance(nested, dict) else None
        if isinstance(result, dict):
            await self.to_client(status_changed(thread, status or {"type": "idle"}))
            return
        error = (answer or {}).get("error")
        reason = error.get("message") if isinstance(error, dict) else "no answer"
        text = f"Node {node_id} is back, but this session could not be reopened: {reason}"
        notice = retrying(thread, self.last_turn.get(thread, ""), text)
        notice["params"]["willRetry"] = False
        await self.to_client(notice)

    async def deliver(self, held: Upstream, entry: tuple[str, str, Any]) -> bool:
        """Sends one held request or approval answer to the node that is back."""
        node_id, kind, payload = entry
        if kind == "answer":
            number, answer = payload
            self.held_numbers.discard(number)
            self.server_ids.pop(number, None)
            self.asked.pop(number, None)
            return await self.send_to(held, answer)
        key, request_id, method, params, token = payload
        if token is not None:
            self.registry.take(token)  # off the disk before it is sent: never delivered twice
        self.pending[(node_id, key)] = (request_id, method)
        frame: dict[str, Any] = {"id": request_id, "method": method}
        if params is not None:
            frame["params"] = params
        if not await self.send_to(held, frame):
            await self.fail_pending(node_id)
            return False
        return True

    # -- the courier: input whose client has gone (row 4b) -----------------------------------

    async def carry_left(self, conn: str, node_id: str) -> None:
        """Delivers the input a gone connection left for a node, in order, then closes.

        The router stands in for that connection: its `initialize` is replayed, the threads the
        input names are resumed, and each request goes out under a router-owned id; answers and
        anything else the node sends are discarded (the client is a `NullLink`). The node is
        dialled with the backoff until it answers or the gate stops. The connection is marked
        live meanwhile, so no second courier picks the same input.
        """
        init = self.registry.initialize_of(conn)
        if not isinstance(init, dict):
            return
        self.initialize, self.state, self.client_initialized = init, "ready", True
        self.registry.attach(conn)
        delays = self.settings.redial
        attempt = 0
        try:
            while not self.closing.is_set() and self.registry.waiting(conn, node_id):
                if attempt:
                    await asyncio.sleep(delays[min(attempt - 1, len(delays) - 1)])
                attempt += 1
                with contextlib.suppress(*NETWORK_ERRORS):
                    await self.carry_attempt(conn, await self.upstream(node_id, redial=True))
        finally:
            self.registry.detach(conn)
            await self.shutdown()

    async def carry_attempt(self, conn: str, held: Upstream) -> None:
        """One delivery round on an opened node: resume the threads, send the requests in order."""
        entries = self.registry.waiting(conn, held.node_id)
        for thread in dict.fromkeys(thread_id_of(entry["params"]) for entry in entries):
            if isinstance(thread, str) and self.learn(held.node_id, thread):
                await self.resume_thread(held, thread)
        for entry in entries:
            if not await self.carry_one(held, entry):
                return

    async def carry_one(self, held: Upstream, entry: dict[str, Any]) -> bool:
        """Sends one left-behind request; False (and kept) when it could not be sent."""
        taken = self.registry.take(entry["token"])  # off the disk first: never sent twice
        if taken is None:
            return True
        name = f"{INTERNAL_PREFIX}{next(self.internal)}"
        waiter = asyncio.get_running_loop().create_future()
        self.waiters[(held.node_id, name)] = waiter
        try:
            frame = {"id": name, "method": taken["method"], "params": taken["params"]}
            if not await self.send_to(held, frame):
                self.registry.put_back(taken)
                return False
            with contextlib.suppress(TimeoutError):
                await asyncio.wait_for(waiter, self.settings.node_timeout)
            return True
        finally:
            self.waiters.pop((held.node_id, name), None)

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
            refused = Order.invalid(method, params)
            answer = (
                {"error": {"code": INVALID_PARAMS, "message": refused}}
                if refused is not None
                else await self.merge(method, params)
            )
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
        ranked = Order.ranked(method, params)
        # A rank is relative to the upstream page. Replay that page at its original width,
        # even if the client now wants only one row. An unavailable node retains this start.
        query = self.cursor.query(method, params)
        width = limit
        initial: Any = [None, 0, 0] if ranked else None
        state: dict[str, Any] = dict.fromkeys(sorted(self.settings.nodes), initial)
        boundary: list[Any] | None = None
        if params.get("cursor") is not None:
            decoded = self.cursor.decode(query, params["cursor"])
            if decoded is None or not self.cursor_fits(decoded, ranked):
                return {"error": {"code": INVALID_REQUEST, "message": "Invalid cursor"}}
            state = {name: decoded[0].get(name, DONE) for name in sorted(self.settings.nodes)}
            _, boundary, width = decoded
        position = Order.sorter(method, params)
        live = [name for name, value in state.items() if not self.finished(value)]
        starts = {
            name: (
                (state[name][0], width, None, state[name][1])
                if ranked
                else (state[name], width, boundary, 0)
            )
            for name in live
        }
        pages = await asyncio.gather(
            *(self.node_page(name, method, params, starts[name], position) for name in live)
        )
        fetched = {
            name: page
            for name, page in zip(live, pages, strict=True)
            if page is not None and "items" in page
        }
        self.paused_rows(method, (query, params), fetched, starts, position)
        if not fetched:
            return self.no_page(live, pages, method)
        merged = Order.rows(
            fetched,
            state if ranked else None,
            position,
            ranked and Order.direction(method, params) == "desc",
        )
        taken: dict[str, int] = {}
        out: list[Any] = []
        seen: set[str] = set()
        last = boundary
        for pos, name, item in merged:
            identity = Order.identity(method, item)
            if identity not in seen:
                if len(out) >= limit:
                    break
                seen.add(identity)
                out.append(item)
                if not ranked:
                    last = Order.mark(method, last, pos)
            taken[name] = taken.get(name, 0) + 1
        following = Order.following(state, fetched, taken, ranked)
        more = any(not self.finished(value) for value in following.values())
        cursor = self.cursor.encode(query, following, last, width) if more else None
        result = self.page_result(method, out, cursor)
        if out and method != "thread/loaded/list":
            result["backwardsCursor"] = await self.reverse_cursor(
                method, params, state, fetched, merged[0]
            )
        return {"result": result}

    def paused_rows(
        self,
        method: str,
        query: tuple[str, dict[str, Any]],
        fetched: dict[str, dict[str, Any]],
        starts: dict[str, tuple[Any, int, list[Any] | None, int]],
        position: Callable[[Any], tuple[float, str]],
    ) -> None:
        """Remembers a first page per node; a paused node's page is its remembered rows (D14).

        The rows go through the same boundary and limit as a node's page and end that node's
        stream (`next` None), so they never repeat on a later page. A `thread/list` row is marked:
        status systemError and the name prefixed with since when and why.
        """
        digest, params = query
        if method not in REMEMBERED_LISTS or Order.ranked(method, params):
            return
        account = self.settings.account
        whole = params.get("cursor") is None
        for name, page in fetched.items():
            remembered = (page["items"], whole and page["next"] is None)
            self.registry.remember(account, name, digest, remembered)
        for name, start in starts.items():
            since = self.paused.get(name, self.registry.since(name))
            if name in fetched or since is None:
                continue
            rows = []
            for item in self.registry.rows_of(account, name, digest):
                row = item
                if method == "thread/list" and isinstance(item, dict):
                    shown = item.get("name") or item.get("preview") or ""
                    row = {
                        **item,
                        "status": {"type": "systemError"},
                        "name": f"{paused_name(name, since)}{shown}",
                    }
                if self.admit(name, method, row, start[2], position):
                    rows.append(row)
            if rows:
                rows.sort(key=position)
                fetched[name] = {"items": rows, "used": start[0], "next": None, "anchor": None}

    @staticmethod
    def finished(state: Any) -> bool:  # noqa: ANN401
        """Ranked streams retain their length at EOF so a reverse page can interleave them."""
        return state is DONE or (isinstance(state, list) and state[0] is DONE)

    async def reverse_cursor(
        self,
        method: str,
        params: dict[str, Any],
        state: dict[str, Any],
        fetched: dict[str, dict[str, Any]],
        first: tuple[tuple[float, str], str, Any],
    ) -> str | None:
        """Combine opaque peer anchors for the first returned row under the opposite direction."""
        opposite = "asc" if Order.direction(method, params) == "desc" else "desc"
        reverse = {**params, "sortDirection": opposite}
        ranked = Order.ranked(method, params)
        positions: dict[str, Any] = {}
        for name, old in state.items():
            page = fetched.get(name)
            anchor = page.get("anchor") if page else None
            if anchor is None:
                # The reverse traversal starts at the other end of an exhausted stream.
                positions[name] = (
                    [None, 0, MAX_THREADS - old[2] + 1]
                    if ranked and isinstance(old, list)
                    else None
                )
                continue
            before, index, identity, back = anchor
            if index:
                back = await self.item_anchor(name, method, params, before, index, identity)
            if back is None:
                # A peer without a reversible position cannot attest to a merged position.
                return None
            if ranked:
                exclude = int(name != first[1])
                positions[name] = [back, exclude, MAX_THREADS - old[2] + exclude]
            else:
                positions[name] = back
        boundary = None if ranked else [-first[0][0], []]
        return self.cursor.encode(self.cursor.query(method, reverse), positions, boundary, MAX_PAGE)

    async def item_anchor(
        self,
        name: str,
        method: str,
        params: dict[str, Any],
        before: str | None,
        index: int,
        identity: str,
    ) -> str | None:
        """Ask the peer for the opaque reverse cursor of an interior row; verify its identity."""
        held = await self.upstream(name)
        sent = {key: value for key, value in params.items() if key != "cursor"}
        if before is not None:
            sent["cursor"] = before
        prefix = await self.ask(held, method, {**sent, "limit": index})
        doc = (prefix or {}).get("result")
        page = Order.page_of(method, doc, index, {before})
        if page is None or len(page[0]) != index or page[1] is None:
            return None
        answer = await self.ask(held, method, {**sent, "limit": 1, "cursor": page[1]})
        doc = (answer or {}).get("result")
        row = Order.page_of(method, doc, 1, {page[1]})
        if row is None or not row[0] or Order.identity(method, row[0][0]) != identity:
            return None
        return doc.get("backwardsCursor") if isinstance(doc, dict) else None

    def cursor_fits(
        self, decoded: tuple[dict[str, Any], list[Any] | None, int], ranked: bool
    ) -> bool:
        """True when a decoded cursor names only this connection's nodes, in this list's shape."""
        state, boundary, width = decoded
        return (
            set(state) <= self.settings.nodes
            and all(Order.place_ok(ranked, value, width) for value in state.values())
            and not (ranked and boundary is not None)
        )

    @classmethod
    def page_result(cls, method: str, data: list[Any], cursor: str | None) -> dict[str, Any]:
        """A list answer in Codex's shape: lists and searches also carry `backwardsCursor`."""
        result: dict[str, Any] = {"data": data, "nextCursor": cursor}
        if method != "thread/loaded/list":
            result["backwardsCursor"] = None
        return result

    def no_page(
        self, live: list[str], pages: list[dict[str, Any] | None], method: str
    ) -> dict[str, Any]:
        """The answer when no node gave a page: the home node's error, else any, else -32603."""
        if not live:
            return {"result": self.page_result(method, [], None)}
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
        start: tuple[Any, int, list[Any] | None, int],
        position: Callable[[Any], tuple[float, str]],
    ) -> dict[str, Any] | None:
        """One node's page after the boundary: items, the cursor used and the next one; or an error."""
        cursor, limit, boundary, skip = start
        try:
            held = await self.upstream(node_id)
        except NETWORK_ERRORS:
            await self.unreachable(node_id)
            return None
        visited: set[str | None] = set()
        selected: list[Any] = []
        anchor = None
        used = cursor
        ranked = Order.ranked(method, params)
        for _ in range(MAX_HOPS):
            visited.add(cursor)
            sent = {**params, "limit": limit}
            sent.pop("cursor", None)
            if cursor is not None:
                sent["cursor"] = cursor
            answer = await self.ask(held, method, sent)
            if answer is None:
                return None
            if "error" in answer:
                return {"error": answer["error"]}
            page = Order.page_of(method, answer.get("result"), limit, visited)
            if page is None:
                return None
            items, following = page
            kept = [item for item in items if self.admit(node_id, method, item, boundary, position)]
            visible = kept[skip:]
            if visible and not selected:
                index = next(i for i, item in enumerate(items) if item is visible[0])
                anchor = (
                    cursor,
                    index,
                    Order.identity(method, visible[0]),
                    answer["result"].get("backwardsCursor"),
                )
            selected.extend(visible)
            if following is None or (selected and (ranked or len(selected) >= limit)):
                return {
                    "items": selected,
                    "used": used,
                    "next": following,
                    "skip": skip,
                    "anchor": anchor,
                }
            cursor = following
            if not selected:
                used = cursor
                skip -= len(kept)
        # Re-reading a partial sorted page needs its first cursor. Empty scans can advance
        # immediately, including when a ranked replay still owes a skip.
        return {
            "items": selected,
            "used": used,
            "next": cursor,
            "remaining": skip,
            "anchor": anchor,
        }

    def admit(
        self,
        node_id: str,
        method: str,
        item: Any,  # noqa: ANN401
        boundary: list[Any] | None,
        position: Callable[[Any], tuple[float, str]],
    ) -> bool:
        """True for an item after the boundary that this node may list (not another node's thread)."""
        identity = Order.identity(method, item)
        if method == "thread/list":
            if not self.learn(node_id, identity):
                return False
        elif self.threads.get(identity, node_id) != node_id:
            return False
        return Order.after(method, position(item), boundary)


def wire_bytes(message: dict[str, Any]) -> bytes:
    """The JSON text of a message.

    A browser frame is not escaped to ASCII: both ends cap the frame's bytes, and escapes would
    double a page or a form written in Cyrillic or Chinese past the cap.
    """
    if BROWSER_TAG in message:
        with contextlib.suppress(UnicodeEncodeError):  # a lone surrogate exists only escaped
            return json.dumps(message, separators=(",", ":"), ensure_ascii=False).encode()
    return json.dumps(message, separators=(",", ":")).encode()


class BrowserChannel:
    """The browser reverse channel through one router: the client's one attachment and its calls.

    The two ends (`ragon-rs/browser/src/reverse_wire.rs`) speak tagged frames on the session's
    connection; with the router that connection is two, so the frames are carried here. Every rule
    fails closed:

    - The client attaches one thread at a time, one its connection already knows, in an epoch that
      only grows. Every attach first ends the attachment before it, also a refused one, and the node
      that had it is told `detach`, in order before any later frame.
    - A `call` goes to the client only from the link the attachment was handed to, for that thread,
      in that epoch, with exactly the five envelope members. Any other call is answered to its node
      at once with the detached sentence.
    - A `reply` goes back once, to a call that waits, rebuilt from the members named here. One that
      is late, repeated or unknown is dropped; one that is malformed becomes an error.
    - A lost node ends the attachment (a node that starts again counts its calls from one, so the
      old epoch cannot go on); the client attaches again. One made while the node is paused is
      handed over when it returns.
    """

    def __init__(self, router: Router) -> None:
        """Nothing is attached."""
        self.router = router
        self.session: str | None = None
        self.epoch = 0
        self.held: Upstream | None = None
        self.waiting: set[str] = set()
        self.epochs: dict[str, int] = {}

    # -- the client's frames -------------------------------------------------------------------

    async def from_client(self, message: dict[str, Any]) -> None:
        """One tagged frame of the client; `call` is the node's kind and is dropped."""
        if self.router.state != "ready":
            return
        kind = message[BROWSER_TAG]
        if kind == "attach":
            await self.attach(message)
        elif kind == "detach" and len(message) == 1:
            await self.end()
        elif kind == "reply" and set(message) == {BROWSER_TAG, "reply"}:
            await self.reply(message["reply"])

    async def attach(self, message: dict[str, Any]) -> None:
        """Ends the attachment there is, then makes the new one when it is well formed and newer."""
        await self.end()
        session, epoch = message.get("session_id"), message.get("epoch")
        if (
            set(message) != {BROWSER_TAG, "session_id", "epoch"}
            or not isinstance(session, str)
            or not 0 < len(session.encode(errors="replace")) <= MAX_BROWSER_ID
            or type(epoch) is not int
            or not self.epochs.get(session, 0) < epoch <= MAX_EPOCH
        ):
            return
        node_id = await self.router.owner_of(session)
        if self.router.threads.get(session) != node_id:
            return  # a thread nobody named on this connection
        self.epochs[session] = epoch
        self.session, self.epoch = session, epoch
        try:
            held = await self.router.upstream(node_id)
        except NETWORK_ERRORS:
            await self.router.pause(node_id)
            return
        await self.hand_over(held)

    async def hand_over(self, held: Upstream) -> None:
        """Tells the node of an attachment it has not heard of yet."""
        session = self.session
        if session is None or self.held is not None:
            return
        if self.router.threads.get(session) != held.node_id:
            return
        self.held = held
        frame = {BROWSER_TAG: "attach", "session_id": session, "epoch": self.epoch}
        await self.router.send_to(held, frame)

    async def end(self) -> None:
        """Nothing is attached; the node that had the attachment ends its calls."""
        held = self.held
        self.forget()
        if held is not None:
            await self.router.send_to(held, {BROWSER_TAG: "detach"})

    def forget(self) -> None:
        """Nothing is attached and no call waits; an answer that still comes is dropped."""
        self.session = None
        self.held = None
        self.waiting.clear()

    def lost(self, held: Upstream) -> None:
        """A node's link is gone, and with it the attachment it had."""
        if self.held is held:
            self.forget()

    async def reply(self, reply: Any) -> None:  # noqa: ANN401
        """The client's answer: to the node, once, when a call waits for it."""
        call_id = reply.get("call_id") if isinstance(reply, dict) else None
        if not isinstance(call_id, str) or call_id not in self.waiting or self.held is None:
            return
        self.waiting.discard(call_id)
        await self.answer(self.held, self.checked(call_id, reply))

    @staticmethod
    def checked(call_id: str, reply: dict[str, Any]) -> dict[str, Any]:
        """The answer when each member is what the channel names, else an error in its place."""
        image = reply.get("image_png", "")
        fits = (
            set(reply) - {"image_png"} == BROWSER_REPLY_KEYS
            and isinstance(reply["is_error"], bool)
            and isinstance(reply["text"], str)
            and len(reply["text"].encode(errors="replace")) <= MAX_BROWSER_TEXT
            and reply["untrusted"] is True
            and isinstance(image, str)
            and len(image) <= MAX_BROWSER_IMAGE
        )
        if fits:
            return reply
        return BrowserChannel.refusal(call_id, "your own browser's answer was not usable")

    # -- the node's frames ---------------------------------------------------------------------

    async def from_node(self, held: Upstream, message: dict[str, Any]) -> None:
        """One tagged frame of a node: only a `call` is taken, and only from the attached one."""
        request = message.get("request")
        if (
            message[BROWSER_TAG] != "call"
            or set(message) != {BROWSER_TAG, "request"}
            or not isinstance(request, dict)
        ):
            return
        call_id = request.get("call_id")
        if (
            not isinstance(call_id, str)
            or not 0 < len(call_id.encode(errors="replace")) <= MAX_BROWSER_ID
            or call_id in self.waiting
        ):
            return
        problem = self.problem(held, request, len(wire_bytes(message)))
        if problem is not None:
            await self.answer(held, self.refusal(call_id, problem))
            return
        self.waiting.add(call_id)
        await self.router.to_client(message)

    def problem(self, held: Upstream, request: dict[str, Any], size: int) -> str | None:
        """Why a call may not go to the client, None when it may."""
        session, epoch, tool = (request.get(name) for name in ("session_id", "epoch", "tool"))
        if (
            self.held is not held
            or self.session is None
            or session != self.session
            or type(epoch) is not int
            or epoch != self.epoch
        ):
            return BROWSER_DETACHED
        if (
            set(request) != BROWSER_CALL_KEYS
            or not isinstance(tool, str)
            or not 0 < len(tool) <= MAX_BROWSER_TOOL
            or not isinstance(request["arguments"], dict)
            or size > MAX_BROWSER_CALL
        ):
            return "malformed browser call"
        if len(self.waiting) >= MAX_BROWSER_CALLS:
            return "too many browser calls at once"
        return None

    async def answer(self, held: Upstream, reply: dict[str, Any]) -> None:
        """Hands an answer to the node that asked."""
        await self.router.send_to(held, {BROWSER_TAG: "reply", "reply": reply})

    @staticmethod
    def refusal(call_id: str, text: str) -> dict[str, Any]:
        """An answer that says no."""
        return {"call_id": call_id, "is_error": True, "text": text, "untrusted": True}


class NullLink:
    """The client side of a courier: takes everything, says nothing, until it is closed."""

    def __init__(self) -> None:
        """Open until `close`."""
        self.closed = asyncio.Event()

    async def send(self, message: dict[str, Any]) -> None:
        """Discards the message (nobody is attached)."""
        del message

    async def recv(self) -> dict[str, Any] | None:
        """Waits for `close`; there is never a message."""
        await self.closed.wait()
        return None

    async def close(self) -> None:
        """Ends `recv`."""
        self.closed.set()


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
        self.last_read = time.monotonic()

    async def ping(self) -> None:
        """Sends a ping frame; the peer's pong (or any frame) shows in `last_read`."""
        if self.closed:
            msg = "link closed"
            raise ConnectionError(msg)
        self.writer.write(self.frame(0x9, b""))
        await self.writer.drain()

    async def send(self, message: dict[str, Any]) -> None:
        """Sends one text frame; a message over the limit is refused."""
        raw = wire_bytes(message)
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

    async def read_frame(self, limit: int = MAX_MESSAGE) -> tuple[bool, int, bytes]:
        """One frame: (final, opcode, payload). Raises ValueError for a break of the rules."""
        first, second = await self.reader.readexactly(2)
        self.last_read = time.monotonic()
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
        if size > limit:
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
        """The next JSON object, or None at a close."""
        text = await self.recv_message(0x1)
        return self.object_of(text) if text is not None else None

    async def recv_binary(self, limit: int = MAX_MESSAGE) -> bytes | None:
        """The next binary message, or None at a close."""
        return await self.recv_message(0x2, limit)

    async def send_binary(self, payload: bytes) -> None:
        """Send an opaque binary message from the executor or harness."""
        if self.closed or len(payload) > MAX_MESSAGE:
            msg = "link closed or message too large"
            raise ConnectionError(msg)
        self.writer.write(self.frame(0x2, payload))
        await self.writer.drain()

    async def recv_message(self, message_opcode: int, limit: int = MAX_MESSAGE) -> bytes | None:
        """The next message of the requested type, with control frames handled here."""
        data = bytearray()
        started = False
        while True:
            try:
                final, opcode, payload = await self.read_frame(limit)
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
            if opcode not in (0x0, message_opcode) or (opcode == 0x0) != started:
                msg = "frame order or binary"
                raise ValueError(msg)
            started = True
            if len(data) + len(payload) > limit:
                msg = "message too large"
                raise ValueError(msg)
            data.extend(payload)
            if final:
                return bytes(data)

    @classmethod
    def object_of(cls, text: bytes) -> dict[str, Any]:
        """The JSON object in a client message; ValueError for anything else, however nested."""
        try:
            message = json.loads(text.decode("utf-8"))
        except RecursionError as err:  # nested too deep: a parse error like any bad JSON
            msg = "nested too deep"
            raise ValueError(msg) from err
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


class HeldSessions:
    """A client of a node whose primary cannot be reached: it uses the sessions the node holds.

    What would start a new one is answered with the reason and never reaches the app-server.
    """

    def __init__(self, client: WsLink, reason: str) -> None:
        """Wraps the client's side of an attach."""
        self.client = client
        self.reason = reason
        self.sending = asyncio.Lock()  # held from the first part of a message to its last

    @classmethod
    def starts(cls, message: dict[str, Any]) -> bool:
        """Whether the app-server would make a new thread for this message."""
        params = message.get("params")
        given = params if isinstance(params, dict) else {}
        method = message.get("method")
        return (
            method in ("thread/start", "thread/fork")
            or (method == "thread/resume" and given.get("history") is not None)
            or (method == "review/start" and given.get("delivery") == "detached")
        )

    async def refused(self, data: bytes) -> bool:
        """Answers a client's message that would start a session; False when it may go on."""
        try:
            message = WsLink.object_of(data)
        except ValueError:
            return False  # the app-server answers it
        if not self.starts(message):
            return False
        async with self.sending:
            await self.client.send(error_of(message.get("id"), INVALID_REQUEST, self.reason))
        return True

    async def relay(self, server: WsLink) -> None:
        """Copies the app-server's frames to the client, so that a refusal goes between messages."""
        while True:
            final, opcode, payload = await server.read_frame()
            if opcode >= 0x8:
                await self.write(final, opcode, payload)
                continue
            async with self.sending:
                await self.write(final, opcode, payload)
                while not final:
                    final, opcode, payload = await server.read_frame()
                    await self.write(final, opcode, payload)

    async def write(self, final: bool, opcode: int, payload: bytes) -> None:
        """One frame to the client; a part of a message stays a part."""
        frame = self.client.frame(opcode, payload)
        self.client.writer.write(frame if final else bytes([opcode]) + frame[1:])
        await self.client.writer.drain()


class Handshake:
    """The WebSocket opening handshake of RFC 6455, both sides, with no extension and no subprotocol.

    The router only ever speaks plain text frames, so it never accepts `permessage-deflate` or any
    other extension: a client's offer is answered without one, and an upstream that answers with
    one is refused (its frames could not be read).
    """

    @classmethod
    def accept(cls, key: bytes) -> bytes:
        """The `Sec-WebSocket-Accept` value for a key."""
        return base64.b64encode(hashlib.sha1(key + WS_GUID).digest())

    @classmethod
    def key_ok(cls, key: bytes) -> bool:
        """True for a key that is base64 of exactly 16 bytes."""
        try:
            return len(base64.b64decode(key, validate=True)) == 16
        except ValueError:
            return False

    @classmethod
    def answer(cls, headers: list[tuple[bytes, bytes]]) -> bytes | None:
        """The 101 answer to a client's upgrade (lower-case header names); None refuses it.

        A missing, repeated or malformed key, or any version but 13, is refused.
        """
        keys = [value for name, value in headers if name == b"sec-websocket-key"]
        versions = [value for name, value in headers if name == b"sec-websocket-version"]
        if len(keys) != 1 or not cls.key_ok(keys[0].strip()) or versions != [WS_VERSION]:
            return None
        lines = [
            b"HTTP/1.1 101 Switching Protocols",
            b"Upgrade: websocket",
            b"Connection: Upgrade",
            b"Sec-WebSocket-Accept: " + cls.accept(keys[0].strip()),
            # as Codex's own listener answers (unix_socket.rs); it is the router's frame limit too
            SIZE_HEADER + b": " + str(MAX_MESSAGE).encode(),
        ]
        return b"\r\n".join(lines) + HEAD_END

    @classmethod
    def request(cls, host: bytes, key: bytes, ticket: bytes | None) -> bytes:
        """The router's own upgrade to a node: path `/`, a fresh key, the ticket when it has one.

        The user's bearer, origin and cookies are never part of it.
        """
        lines = [
            b"GET / HTTP/1.1",
            b"Host: " + host,
            b"Upgrade: websocket",
            b"Connection: Upgrade",
            b"Sec-WebSocket-Version: " + WS_VERSION,
            b"Sec-WebSocket-Key: " + key,
        ]
        if ticket:
            lines.append(TICKET_HEADER + b": " + ticket)
        return b"\r\n".join(lines) + HEAD_END

    @classmethod
    def verify(cls, head: bytes, key: bytes) -> bool:
        """True when a node's answer is a 101 whose accept value matches the key we sent."""
        if len(head) > HEAD_MAX or not head.endswith(HEAD_END):
            return False
        lines = head[: -len(HEAD_END)].split(b"\r\n")
        if not re.fullmatch(rb"HTTP/1\.1 101 [\t\x20-\x7e\x80-\xff]*", lines[0]):
            return False
        found: dict[bytes, list[bytes]] = {}
        for line in lines[1:]:
            field = re.fullmatch(
                rb"([!#$%&'*+.^_\x60|~0-9A-Za-z-]+):([\t\x20-\x7e\x80-\xff]*)", line
            )
            if field is None:
                return False
            found.setdefault(field[1].lower(), []).append(field[2].strip(b" \t"))
        if found.get(b"sec-websocket-extensions") or found.get(b"sec-websocket-protocol"):
            return False
        accepts = found.get(b"sec-websocket-accept", [])
        upgrades = [value.lower() for value in found.get(b"upgrade", [])]
        tokens = [
            token.strip().lower()
            for value in found.get(b"connection", [])
            for token in value.split(b",")
        ]
        return accepts == [cls.accept(key)] and upgrades == [b"websocket"] and b"upgrade" in tokens


class Dialer:
    """Opens the router's upstreams: this node's app-server, or another node over TLS with a ticket."""

    def __init__(
        self,
        local: str,
        socket_path: str | None,
        targets: dict[str, Any],
        ticket_for: Callable[[str], str | None],
        heard: Callable[[Any, Any], tuple[Any, Any]] | None = None,
    ) -> None:
        """Keeps the node set.

        Args:
            local: This node's id (its app-server is reached on `socket_path`, with no ticket).
            socket_path: The app-server's socket, or None when there is none.
            targets: Node id to target (`server_name`, `open()`).
            ticket_for: A fresh single-use ticket for a node id, None when it cannot be issued.
            heard: Reads the two streams of this node's app-server along (`ModelGateTurns.heard`).
        """
        self.heard = heard
        self.local = local
        self.socket_path = socket_path
        self.targets = targets
        self.ticket_for = ticket_for

    async def open(self, node_id: str) -> Link:
        """A `WsLink` to the node; raises ConnectionError for an unknown node or any failure."""
        ticket: bytes | None = None
        if node_id == self.local and self.socket_path:
            host = b"localhost"
        elif node_id in self.targets and node_id != self.local:
            issued = self.ticket_for(node_id)
            if not issued:
                msg = "no ticket"
                raise ConnectionError(msg)
            ticket = issued.encode("latin-1")
            host = self.targets[node_id].server_name.encode("latin-1")
        else:
            msg = "unknown node"
            raise ConnectionError(msg)
        key = base64.b64encode(secrets.token_bytes(16))
        errors = (OSError, TimeoutError, asyncio.IncompleteReadError, asyncio.LimitOverrunError)
        msg = "node not reachable"
        try:
            reader, writer = await asyncio.wait_for(self.connect(node_id), DIAL_TIMEOUT_S)
        except errors as error:
            raise ConnectionError(msg) from error
        try:
            writer.write(Handshake.request(host, key, ticket))
            await writer.drain()
            head = await asyncio.wait_for(reader.readuntil(HEAD_END), DIAL_TIMEOUT_S)
        except errors as error:
            writer.close()
            raise ConnectionError(msg) from error
        if not Handshake.verify(head, key):
            writer.close()
            msg = "node refused the upgrade"
            raise ConnectionError(msg)
        if self.heard is not None and node_id == self.local:
            reader, writer = self.heard(reader, writer)
        return WsLink(reader, writer, server_side=False)

    async def connect_local(self) -> tuple[asyncio.StreamReader, asyncio.StreamWriter]:
        """This node's app-server: its unix socket, or on Windows the loopback port in that file."""
        open_unix = getattr(asyncio, "open_unix_connection", None)
        if open_unix is not None:
            return await open_unix(str(self.socket_path), limit=HEAD_MAX)
        try:
            port = int(Path(str(self.socket_path)).read_text(encoding="utf-8").strip())
        except ValueError as error:
            msg = "invalid app-server endpoint port"
            raise OSError(msg) from error
        return await asyncio.open_connection("127.0.0.1", port, limit=HEAD_MAX)

    async def connect(self, node_id: str) -> tuple[asyncio.StreamReader, asyncio.StreamWriter]:
        """The raw stream: the unix socket for this node, TLS under the node's pinned CA otherwise."""
        if node_id == self.local:
            return await self.connect_local()
        return await self.targets[node_id].open(HEAD_MAX)
