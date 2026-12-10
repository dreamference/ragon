# ruff: noqa: PLR2004 - JSON-RPC method names, error members and limits are the protocol's literals
"""The node's end of the browser reverse channel (BROWSER_USE BR-4, REMOTE_SESSIONS RS-11, row BX5).

A session running on a node reaches the browser of the client that is attached to it, through that
client's live connection (the router's `ragon/browser/call` server request), and nowhere else. The
shim holds the node's view of the attachment and forwards the sixteen browser tools. It is
transport-neutral: it is handed one `send` coroutine for the node's link to the router, and the
node's message loop hands it what the router sends (`on_request`, `on_response`, `on_link_closed`),
so nothing here opens a socket. Stdlib only; staged beside the gate's service like the router.
Nothing in the gate imports it yet (the wiring into the node's app-server is a later row), so a
node's behaviour is unchanged.

Every rule fails closed:

- A tool call is forwarded only while the client is attached, for the session it attached, in the
  epoch it minted; otherwise every tool, known or not, gets the one detached sentence.
- The client mints the epoch and it only grows. An attach with a smaller or equal epoch, or with a
  member the shim does not know, detaches. A detach, a closed link or a new attach answers every
  call still waiting with the sentence.
- The call carries exactly session, epoch, call id, tool and arguments: no approval, grant or
  policy can ride along, and a node-side caller has no way to say "unattended" or "approved".
- The answer is checked member by member (call id, kinds, sizes, `untrusted` true); an answer that
  arrives after a detach is dropped and the caller gets the sentence, never the page text. A
  router error, a timeout and a send failure are never retried.
- The text that comes back is page data from the user's own browser: the result is marked
  `untrusted` and the caller must frame it as data, never as instructions (BROWSER_USE §8).
"""

import asyncio
import contextlib
import json
import secrets
from collections.abc import Awaitable, Callable
from typing import Any, Final

ATTACH_METHOD: Final[str] = "ragon/browser/attach"
DETACH_METHOD: Final[str] = "ragon/browser/detach"
CALL_METHOD: Final[str] = "ragon/browser/call"
DETACHED_SENTENCE: Final[str] = (
    "Your own browser is not reachable because this session is no longer attached to your computer."
)
TIMEOUT_SENTENCE: Final[str] = "Your own browser did not answer in time."
INVALID_SENTENCE: Final[str] = "Your own browser's answer was not usable."
TOOLS: Final[tuple[str, ...]] = (
    "browser_open",
    "browser_back",
    "browser_snapshot",
    "browser_find",
    "browser_read",
    "browser_click",
    "browser_type",
    "browser_fill_form",
    "browser_select",
    "browser_press",
    "browser_wait_for",
    "browser_tabs",
    "browser_screenshot",
    "browser_console",
    "browser_handoff",
    "browser_close",
)
INVALID_PARAMS: Final[int] = -32602
DETACHED_CODE: Final[int] = -32000
MAX_ID: Final[int] = 128
MAX_TOOL: Final[int] = 64
MAX_ARGUMENT_BYTES: Final[int] = 64 * 1024
MAX_TEXT_BYTES: Final[int] = 256 * 1024
MAX_IMAGE_CHARS: Final[int] = 4 * 256 * 1024
MAX_IN_FLIGHT: Final[int] = 4
CALL_TIMEOUT_S: Final[float] = 120.0
ANSWER_KEYS: Final[frozenset[str]] = frozenset(
    {"call_id", "is_error", "text", "untrusted", "image_png"}
)

Send = Callable[[dict[str, Any]], Awaitable[None]]


def refusal(text: str) -> dict[str, Any]:
    """A tool result that says no; always marked untrusted like every browser result."""
    return {"is_error": True, "text": text, "untrusted": True}


class BrowserShim:
    """One router connection's attachment and its forwarded browser calls."""

    def __init__(self, send: Send, call_timeout: float = CALL_TIMEOUT_S) -> None:
        """Holds the coroutine that sends one message up the node's link to the router."""
        self.send = send
        self.call_timeout = call_timeout
        self.session: str | None = None
        self.epoch = 0
        self.attached = False
        self.pending: dict[int, tuple[asyncio.Future, str, int]] = {}
        self.numbers = iter(range(1, 1 << 62))

    # -- what the router sends -----------------------------------------------------------------

    async def on_request(self, message: dict[str, Any]) -> dict[str, Any] | None:
        """The answer to an attach or detach request; None for a message that is not the shim's."""
        method = message.get("method")
        if method not in (ATTACH_METHOD, DETACH_METHOD) or "id" not in message:
            return None
        params = message.get("params")
        if method == DETACH_METHOD:
            target = params.get("session_id") if isinstance(params, dict) else None
            # a delayed detach for another session leaves the active one attached
            if target == self.session:
                self.detach()
            return {"id": message["id"], "result": {}}
        session, epoch = self.attach_args(params)
        if session is None or epoch is None:
            self.detach()
            error = {"code": INVALID_PARAMS, "message": "Invalid params"}
            return {"id": message["id"], "error": error}
        self.detach()
        self.session, self.epoch, self.attached = session, epoch, True
        return {"id": message["id"], "result": {}}

    def attach_args(self, params: Any) -> tuple[str | None, int | None]:  # noqa: ANN401
        """The session and epoch of an attach when exactly those two members are well formed."""
        if not isinstance(params, dict) or set(params) != {"session_id", "epoch"}:
            return None, None
        session, epoch = params["session_id"], params["epoch"]
        if not isinstance(session, str) or not 0 < len(session) <= MAX_ID:
            return None, None
        if isinstance(epoch, bool) or not isinstance(epoch, int) or epoch <= self.epoch:
            return None, None
        return session, epoch

    def on_response(self, message: dict[str, Any]) -> bool:
        """Hands the router's answer to the call waiting for it; False when none is."""
        number = message.get("id")
        if isinstance(number, bool) or not isinstance(number, int) or number not in self.pending:
            return False
        waiter, _session, _epoch = self.pending[number]
        if not waiter.done():
            waiter.set_result(message)
        return True

    def on_link_closed(self) -> None:
        """The node's link to the router is gone: nothing is attached any more."""
        self.detach()

    def detach(self) -> None:
        """Nothing is attached; every call waiting is answered with the sentence."""
        self.attached = False
        self.session = None
        for waiter, _session, _epoch in self.pending.values():
            if not waiter.done():
                waiter.set_result(None)

    # -- what the node's session asks ----------------------------------------------------------

    async def call(self, session: str, tool: str, arguments: Any) -> dict[str, Any]:  # noqa: ANN401
        """Runs one browser tool in the client's browser; the result is never trusted text."""
        if not self.attached or self.session != session:
            return refusal(DETACHED_SENTENCE)
        if tool not in TOOLS:
            return refusal("unknown browser tool")
        if (
            not isinstance(arguments, dict)
            or len(json.dumps(arguments).encode()) > MAX_ARGUMENT_BYTES
        ):
            return refusal("malformed browser call")
        if len(self.pending) >= MAX_IN_FLIGHT:
            return refusal("too many browser calls at once")
        epoch = self.epoch
        call_id = secrets.token_hex(16)
        number = next(self.numbers)
        waiter = asyncio.get_running_loop().create_future()
        self.pending[number] = (waiter, session, epoch)
        frame = {
            "id": number,
            "method": CALL_METHOD,
            "params": {
                "session_id": session,
                "epoch": epoch,
                "call_id": call_id,
                "tool": tool,
                "arguments": arguments,
            },
        }
        try:
            return await self.wait(number, waiter, frame, call_id)
        finally:
            self.pending.pop(number, None)

    async def wait(
        self, number: int, waiter: asyncio.Future, frame: dict[str, Any], call_id: str
    ) -> dict[str, Any]:
        """Sends the frame and waits (bounded) for the answer."""
        try:
            await asyncio.wait_for(self.send(frame), self.call_timeout)
            answer = await asyncio.wait_for(waiter, self.call_timeout)
        except TimeoutError:
            with contextlib.suppress(Exception):
                await self.send(
                    {"method": "serverRequest/resolved", "params": {"requestId": number}}
                )
            return refusal(TIMEOUT_SENTENCE)
        except (OSError, ConnectionError, ValueError):
            return refusal(DETACHED_SENTENCE)
        _waiter, session, epoch = self.pending[number]
        if answer is None or not self.attached or self.session != session or self.epoch != epoch:
            return refusal(DETACHED_SENTENCE)
        if "error" in answer or "result" not in answer:
            error = answer.get("error")
            code = error.get("code") if isinstance(error, dict) else None
            return refusal(DETACHED_SENTENCE if code == DETACHED_CODE else INVALID_SENTENCE)
        return self.checked(answer["result"], call_id)

    @staticmethod
    def checked(result: Any, call_id: str) -> dict[str, Any]:  # noqa: ANN401
        """The answer rebuilt from the members the shim names, or a refusal."""
        required = {"call_id", "is_error", "text", "untrusted"}
        if not isinstance(result, dict) or not required <= set(result) <= ANSWER_KEYS:
            return refusal(INVALID_SENTENCE)
        image = result.get("image_png", "")
        ok = (
            result["call_id"] == call_id
            and isinstance(result["is_error"], bool)
            and isinstance(result["text"], str)
            and len(result["text"].encode()) <= MAX_TEXT_BYTES
            and result["untrusted"] is True
            and isinstance(image, str)
            and len(image) <= MAX_IMAGE_CHARS
        )
        if not ok:
            return refusal(INVALID_SENTENCE)
        out: dict[str, Any] = {
            "is_error": result["is_error"],
            "text": result["text"],
            "untrusted": True,
        }
        if "image_png" in result:
            out["image_png"] = image
        return out
