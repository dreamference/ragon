# ruff: noqa: PLR2004 - JSON-RPC method names and error members are the protocol's literals
"""Who may drive or watch a remote-control host through the primary (owner ruling S23).

Spec: specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.4 (row RS3, F23-F25). The owner's ruling S23
(2026-12-18): only the host's own account drives it; an administrator may WATCH another account's
host read-only, and every watch writes an audit line at its start and at its end.

Stdlib only; it is staged beside the gate's service like `model_gate_router.py`. Nothing in the
gate imports it yet (the controller side wires it), so a node's behaviour is unchanged.

The rules (each one fails closed):

- The decision is made on the primary from two facts the primary holds itself: the account it
  authenticated at the upgrade (its stable id) and the account that enrolled the host (recorded
  from the enrolling bearer). No header, frame or claim from the client names an account.
- The host's own account drives it. Any other account is refused, unless it asked to watch: then
  the watch is only a candidate, and it starts only when the primary's accounts service has said
  the account is an administrator AND has written the audit start line (`Watch.run`). A failed or
  refused start is a refusal; no frame reaches the watcher before the start line exists.
- A watcher's frames pass `WatchFilter`, an allow-list in both directions. Towards the host only
  `initialize`, `initialized` and reading requests pass; `thread/resume` (which subscribes the
  connection to a thread's live events) passes with nothing but its `threadId`, and only for a
  thread the host already has loaded. Every other request is answered here with -32600 and never
  reaches the host; a watcher's answer to a server request is dropped, so a watcher can never
  send input, approvals, file writes or commands. Towards the watcher only the answers to its
  own requests and an allow-list of thread, turn and item notifications pass; server requests
  (approvals, user input, elicitations) never do.
- A frame that is not one JSON-RPC object (a batch, a non-object, an id that is not a string or an
  integer) closes the watch.
- The end line is written in a `finally`, with the start line's id and the reason. A watch is
  re-checked every `RECHECK_S` seconds (the 60 s revocation window of AUTH §7): an account that is
  no longer an administrator ends the watch with the reason `revoked`.
"""

import asyncio
import contextlib
from collections.abc import Awaitable, Callable
from dataclasses import dataclass, field
from typing import Any, Final

DRIVE: Final[str] = "drive"
WATCH: Final[str] = "watch"
REFUSE: Final[str] = "refuse"
INVALID_REQUEST: Final[int] = -32600
OVERLOADED: Final[int] = -32001
MAX_PENDING: Final[int] = 1024
MAX_LOADED: Final[int] = 65536
RECHECK_S: Final[float] = 60.0
END_TRIES: Final[int] = 3
END_RETRY_S: Final[float] = 1.0
NO_ACCOUNT: Final[frozenset[str]] = frozenset({"", "-", "?"})
END_CLOSED: Final[str] = "closed"
END_REVOKED: Final[str] = "revoked"
END_ERROR: Final[str] = "error"
END_PROTOCOL: Final[str] = "protocol"
READ_ONLY_MESSAGE: Final[str] = "This connection watches the session: {method} is not allowed."
WATCHER_NOTIFICATIONS: Final[frozenset[str]] = frozenset({"initialized"})
NOTIFICATION_KEYS: Final[frozenset[str]] = frozenset({"jsonrpc", "method", "params"})
WATCHER_REQUESTS: Final[frozenset[str]] = frozenset(
    {
        "initialize",
        "thread/list",
        "thread/loaded/list",
        "thread/read",
        "thread/turns/list",
        "thread/items/list",
        "thread/goal/get",
        "thread/resume",
        "thread/unsubscribe",
    }
)
# The only parameter `thread/resume` may carry from a watcher: every other one (history, path,
# model, cwd, sandbox, approval policy...) would change or redirect the thread.
RESUME_PARAMS: Final[frozenset[str]] = frozenset({"threadId"})
WATCHED_NOTIFICATIONS: Final[frozenset[str]] = frozenset(
    {
        "error",
        "thread/started",
        "thread/status/changed",
        "thread/archived",
        "thread/unarchived",
        "thread/closed",
        "thread/deleted",
        "thread/reverted",
        "thread/name/updated",
        "thread/goal/updated",
        "thread/goal/cleared",
        "thread/queue/changed",
        "thread/attachment/updated",
        "thread/settings/updated",
        "thread/tokenUsage/updated",
        "thread/compacted",
        "turn/started",
        "turn/completed",
        "turn/diff/updated",
        "turn/plan/updated",
        "item/started",
        "item/completed",
        "item/agentMessage/delta",
        "item/plan/delta",
        "item/reasoning/summaryTextDelta",
        "item/reasoning/summaryPartAdded",
        "item/reasoning/textDelta",
        "item/commandExecution/outputDelta",
        "item/fileChange/outputDelta",
        "item/fileChange/patchUpdated",
        "item/mcpToolCall/progress",
        "item/autoApprovalReview/started",
        "item/autoApprovalReview/completed",
        "serverRequest/resolved",
        "hook/started",
        "hook/completed",
        "model/rerouted",
    }
)


class ControlAccess:
    """The S23 decision: drive, watch (a candidate the audit start must confirm) or refuse."""

    @classmethod
    def decide(cls, owner: str | None, account: str | None, *, watch: bool) -> str:
        """Decides one attach to a relayed host from the primary's own records.

        Args:
            owner: The stable id of the account that enrolled the host, as the primary recorded it.
            account: The stable id of the account the primary authenticated at this upgrade.
            watch: Whether the client asked to watch (a Ragon client's explicit request).

        Returns:
            str: `drive` for the host's own account (a watch request changes nothing there),
            `watch` for another account that asked to watch (still to be confirmed by
            `Watch.run`), else `refuse`. A missing or anonymous identity is always `refuse`.
        """
        if not isinstance(owner, str) or not isinstance(account, str):
            return REFUSE
        if owner in NO_ACCOUNT or account in NO_ACCOUNT:
            return REFUSE
        if account == owner:
            return DRIVE
        return WATCH if watch else REFUSE


@dataclass
class Verdict:
    """What to do with one frame from a watcher.

    Attributes:
        forward: The message to send on to the host, else None.
        reply: The answer to send back to the watcher from here, else None.
        close: Whether the watch must end (the frame broke the protocol).
    """

    forward: dict[str, Any] | None = None
    reply: dict[str, Any] | None = None
    close: bool = False


@dataclass
class WatchFilter:
    """The read-only allow-list of one watcher's connection, in both directions.

    Attributes:
        pending: The watcher's requests that went to the host and await an answer: id -> method.
        loaded: The thread ids the host named in its answers to this watcher's
            `thread/loaded/list`; only these may be resumed (subscribed to).
    """

    pending: dict[Any, str] = field(default_factory=dict)
    loaded: set[str] = field(default_factory=set)

    @staticmethod
    def request_id(message: dict[str, Any]) -> tuple[bool, Any]:
        """Whether the message has a usable id (a string or an integer, never a boolean), and it."""
        if "id" not in message:
            return False, None
        value = message["id"]
        usable = isinstance(value, str) or (isinstance(value, int) and not isinstance(value, bool))
        return usable, value

    @classmethod
    def refusal(cls, request_id: Any, code: int, text: str) -> dict[str, Any]:  # noqa: ANN401
        """A JSON-RPC error answer made here."""
        return {"id": request_id, "error": {"code": code, "message": text}}

    def allowed(self, method: str, params: Any) -> bool:  # noqa: ANN401
        """Whether a watcher's request may reach the host.

        `thread/resume` passes with nothing but the `threadId` of a thread the host already has
        loaded (named in this watcher's `thread/loaded/list` answers): resuming a thread that is
        not loaded would start a session on the host (its MCP servers and hooks).
        """
        if method not in WATCHER_REQUESTS:
            return False
        if method != "thread/resume":
            return True
        return (
            isinstance(params, dict)
            and set(params) == RESUME_PARAMS
            and isinstance(params.get("threadId"), str)
            and params["threadId"] in self.loaded
        )

    def from_watcher(self, message: Any) -> Verdict:  # noqa: ANN401
        """Decides one parsed frame from the watcher.

        Args:
            message: The parsed JSON value of the frame.

        Returns:
            Verdict: Forward an allowed request or `initialized`; answer a refused request here;
            drop the watcher's answers to server requests and any other notification; close on
            anything that is not one JSON-RPC object with a usable id.
        """
        if not isinstance(message, dict):
            return Verdict(close=True)
        method = message.get("method")
        has_id, request_id = self.request_id(message)
        if ("id" in message and not has_id) or not isinstance(method, (str, type(None))):
            return Verdict(close=True)
        if method is None:
            # An answer (to an approval or any server request): a watcher never answers.
            return Verdict()
        if not has_id:
            keep = method in WATCHER_NOTIFICATIONS and set(message) <= NOTIFICATION_KEYS
            return Verdict(forward=message if keep else None)
        return self.admit(message, method, request_id)

    def admit(self, message: dict[str, Any], method: str, request_id: Any) -> Verdict:  # noqa: ANN401
        """Forwards an allowed request and remembers its id, else answers it here."""
        if not self.allowed(method, message.get("params")):
            text = READ_ONLY_MESSAGE.format(method=method)
            return Verdict(reply=self.refusal(request_id, INVALID_REQUEST, text))
        if request_id in self.pending:
            text = f"Request id {request_id!r} is already waiting for an answer."
            return Verdict(reply=self.refusal(request_id, INVALID_REQUEST, text))
        if len(self.pending) >= MAX_PENDING:
            return Verdict(reply=self.refusal(request_id, OVERLOADED, "Too many requests waiting."))
        self.pending[request_id] = method
        return Verdict(forward=message)

    def learn(self, method: str, result: Any) -> None:  # noqa: ANN401
        """Remembers the loaded thread ids of a `thread/loaded/list` answer (bounded)."""
        if method != "thread/loaded/list" or not isinstance(result, dict):
            return
        ids = result.get("data")
        if not isinstance(ids, list):
            return
        for thread_id in ids:
            if isinstance(thread_id, str) and thread_id and len(self.loaded) < MAX_LOADED:
                self.loaded.add(thread_id)

    def to_watcher(self, message: Any) -> dict[str, Any] | None:  # noqa: ANN401
        """Decides one parsed message from the host to the watcher; None means it is dropped.

        Args:
            message: The parsed JSON value from the host.

        Returns:
            dict | None: An answer to one of the watcher's own pending requests, or an allowed
            notification; never a server request.
        """
        if not isinstance(message, dict):
            return None
        method = message.get("method")
        has_id, request_id = self.request_id(message)
        if method is None:
            if has_id and request_id in self.pending:
                self.learn(self.pending.pop(request_id), message.get("result"))
                return message
            return None
        if "id" in message:
            return None
        return message if method in WATCHED_NOTIFICATIONS else None


@dataclass(frozen=True)
class WatchRecord:
    """What one watch's audit lines name.

    Attributes:
        watcher: The watching account's stable id.
        watcher_name: The watching account's name.
        owner: The host owner's stable id.
        host: The relayed host's id.
        session: The controller connection's id on that host (client and stream).
        client: The client kind (cli, web, desktop, phone).
    """

    watcher: str
    watcher_name: str
    owner: str
    host: str
    session: str
    client: str


Starter = Callable[[WatchRecord], Awaitable[str | None]]
Ender = Callable[[str, WatchRecord, str], Awaitable[None]]
Checker = Callable[[WatchRecord], Awaitable[bool]]
Body = Callable[[], Awaitable[str]]


class Watch:
    """One watch's life: audit start before any frame, periodic re-check, audit end in `finally`."""

    @classmethod
    async def run(
        cls,
        record: WatchRecord,
        hooks: tuple[Starter, Ender, Checker],
        body: Body,
        recheck_s: float = RECHECK_S,
    ) -> str | None:
        """Runs one watch.

        Args:
            record: Who watches what.
            hooks: `start` (asks the primary's accounts service, which checks that the account is
                an administrator and writes the start line; returns the line's id, None when
                refused or not written), `end` (writes the end line with the id and the reason)
                and `still_allowed` (the periodic re-check).
            body: Carries the frames once the start line exists; returns the end reason.
            recheck_s: Seconds between re-checks.

        Returns:
            str | None: The end reason, or None when the watch never started (the caller refuses
            the upgrade with 403).
        """
        start, end, still_allowed = hooks
        try:
            audit_id = await start(record)
        except (TimeoutError, OSError, ValueError):
            audit_id = None
        if not isinstance(audit_id, str) or not audit_id:
            return None
        reason = END_ERROR
        carry = asyncio.ensure_future(body())
        guard = asyncio.ensure_future(cls.guard(record, still_allowed, recheck_s))
        try:
            done, _ = await asyncio.wait({carry, guard}, return_when=asyncio.FIRST_COMPLETED)
            reason = cls.outcome(carry) if carry in done else END_REVOKED
        finally:
            for task in (carry, guard):
                task.cancel()
                with contextlib.suppress(asyncio.CancelledError, Exception):
                    await task
            await cls.finish(end, (audit_id, record, reason))
        return reason

    @staticmethod
    def outcome(carry: asyncio.Task) -> str:
        """The body's end reason; an exception or an empty answer is `error`."""
        if carry.cancelled() or carry.exception() is not None:
            return END_ERROR
        reason = carry.result()
        return reason if isinstance(reason, str) and reason else END_ERROR

    @staticmethod
    async def guard(record: WatchRecord, still_allowed: Checker, recheck_s: float) -> None:
        """Returns when a re-check says no or fails; runs as long as the watch otherwise."""
        while True:
            await asyncio.sleep(recheck_s)
            try:
                if not await still_allowed(record):
                    return
            except (TimeoutError, OSError, ValueError):
                return

    @staticmethod
    async def finish(end: Ender, line: tuple[str, WatchRecord, str]) -> None:
        """Writes the end line, retrying a few times; a last failure is left to the caller's log."""
        audit_id, record, reason = line
        for attempt in range(END_TRIES):
            try:
                await end(audit_id, record, reason)
                return
            except (TimeoutError, OSError, ValueError):
                if attempt + 1 < END_TRIES:
                    await asyncio.sleep(END_RETRY_S)
        raise OSError(f"watch {audit_id}: the audit end line could not be written")
