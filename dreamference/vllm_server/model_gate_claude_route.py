"""The gate's side of Claude's Messages API: sign-in, the engine call and the answer.

Copied beside `model_gate_service.py` into the gate's container (standard library only) and loaded
by it only while `[features] claude_api` is on. `model_gate_claude.py` holds the shapes; this
module reads the request, asks the gate's own rules (a benchmark run, the credential check, the
adapters) and sends every answer, refusals too, in the API's shape.
"""

import asyncio
import base64
import binascii
import contextlib
import functools
import importlib
import json
import platform
import sys
import urllib.parse
from collections.abc import AsyncGenerator, AsyncIterator, Awaitable, Callable
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Final

try:
    claude = importlib.import_module("dreamference.vllm_server.model_gate_claude")
    claude_stream = importlib.import_module("dreamference.vllm_server.model_gate_claude_stream")
    claude_web = importlib.import_module("dreamference.vllm_server.model_gate_claude_web")
    claude_access = importlib.import_module("dreamference.vllm_server.model_gate_claude_access")
    gate_pdf = importlib.import_module("dreamference.vllm_server.model_gate_pdf")
    gate_compat = importlib.import_module("dreamference.vllm_server.model_gate_compat")
    gate_adapters = importlib.import_module("dreamference.vllm_server.model_gate_adapters")
    gate_auth = importlib.import_module("dreamference.vllm_server.model_gate_auth")
except ImportError:
    claude = importlib.import_module("model_gate_claude")
    claude_stream = importlib.import_module("model_gate_claude_stream")
    claude_web = importlib.import_module("model_gate_claude_web")
    claude_access = importlib.import_module("model_gate_claude_access")
    gate_pdf = importlib.import_module("model_gate_pdf")
    gate_compat = importlib.import_module("model_gate_compat")
    gate_adapters = importlib.import_module("model_gate_adapters")
    gate_auth = importlib.import_module("model_gate_auth")
Claude = claude.ModelGateClaude
ClaudeError = claude.ClaudeError
ClaudeStream = claude_stream.ModelGateClaudeStream
ClaudeWeb = claude_web.ModelGateClaudeWeb
ClaudeAccess = claude_access.ModelGateClaudeAccess

MODEL_INFO_PATH: Final[str] = "/model_info"
SEES_IMAGES: Final[str] = "has_image_understanding"
CHAT_PATH: Final[str] = "/v1/chat/completions"
NO_USER: Final[str] = "-"
SERVE: Final[str] = "serve"
HTTP_OK: Final[int] = 200
HTTP_METHOD_NOT_ALLOWED: Final[int] = 405
HEAD: Final[str] = "HEAD"
POST: Final[str] = "POST"
EXPECT: Final[bytes] = b"expect"
CONTINUE: Final[bytes] = b"100-continue"
CONNECT_TIMEOUT_S: Final[float] = 10.0
DRAIN_TIMEOUT_S: Final[float] = 30.0
# The most read of the engine's answer, which is held whole before it is turned round.
ANSWER_LIMIT: Final[int] = 64 << 20
PIECE: Final[int] = 1 << 16
CRLF: Final[bytes] = b"\r\n"
# How long a streamed answer's first event waits for the engine to accept or refuse the request, so
# that a refusal still has its HTTP status. An engine that says nothing yet is not waited for.
ACCEPT_WAIT_S: Final[float] = 1.0
# A stream with nothing to say sends a `ping` this often (CL-7).
PING_S: Final[float] = 10.0
# What a broken connection, or an answer that is no HTTP, raises.
BROKEN: Final[tuple[type[Exception], ...]] = (
    OSError,
    asyncio.IncompleteReadError,
    asyncio.LimitOverrunError,
    ValueError,
)
# Request headers the engine needs of the client's: the job the usage line names, the cache scope.
KEPT_HEADERS: Final[tuple[bytes, ...]] = (b"x-ragon-job", b"x-ragon-share-scope")
PDF_TIMEOUT_S: Final[float] = 45.0
REASONS: Final[dict[int, str]] = {
    200: "OK",
    400: "Bad Request",
    401: "Unauthorized",
    403: "Forbidden",
    404: "Not Found",
    405: "Method Not Allowed",
    413: "Request Entity Too Large",
    500: "Internal Server Error",
    529: "Overloaded",
}


@dataclass
class ClaudeCall:
    """One request of a Claude client and what its answer's headers will say."""

    reader: asyncio.StreamReader
    writer: asyncio.StreamWriter
    method: str
    path: str
    headers: list[tuple[bytes, bytes]]
    peer: str
    state: dict[str, Any]
    head: bytes
    notes: Any = field(default_factory=claude.ClaudeNotes)
    request_id: str = field(default_factory=Claude.request_id)
    model: str = ""
    user: str = ""
    subject: str | None = None
    status: int = HTTP_OK
    body_read: bool = False
    counted: bool = False  # as one request of its key
    stream: Any = None  # the `ModelGateClaudeStream` of a streamed answer
    streaming: bool = False  # its head and first event are sent


class ModelGateClaudeRoute:
    """Answers the Claude routes for one gate."""

    def __init__(self, gate: Any) -> None:  # noqa: ANN401 - the gate service, which loads this module
        """Set up the routes.

        Args:
            gate: The `ModelGateService` whose rules and engine they use.
        """
        self.gate = gate
        self.pdf_turn = asyncio.Semaphore(1)

    @classmethod
    def applies(cls, method: str, path: str, headers: list[tuple[bytes, bytes]]) -> bool:
        """Whether a request is a Claude client's."""
        return Claude.applies(method, path, headers)

    # -- one request ---------------------------------------------------------------------------

    async def answer(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        request: tuple[str, str, list[tuple[bytes, bytes]]],
        context: tuple[str, dict[str, Any], bytes],
    ) -> None:
        """Answers one request whole.

        Args:
            reader: The client's stream.
            writer: The client's writer.
            request: Method, path (without its query) and headers.
            context: The client's address, the gate's state and the raw head.
        """
        call = ClaudeCall(reader, writer, *request, *context)
        extra: list[tuple[str, str]] = []
        try:
            body = await self.serve(call)
            if body is None:
                return  # The client left, or has its whole stream.
        except ClaudeError as error:
            call.status = call.status if call.status != HTTP_OK else claude.STATUS[error.kind]
            body = Claude.error_body(error, call.request_id)
            if error.kind == claude.OVERLOADED:
                extra.append(("retry-after", claude.RETRY_AFTER_S))
            if not call.body_read:
                await self.drain(call)
        extra += self.answer_headers(call)
        reason = REASONS.get(call.status, "Error")
        head_only = call.method == HEAD
        await self.gate.respond(writer, call.status, reason, body, extra, head_only=head_only)

    def answer_headers(self, call: ClaudeCall) -> list[tuple[str, str]]:
        """The headers every answer has: its id, what was ignored or mapped, the model, CORS."""
        headers = [(claude.REQUEST_ID_HEADER, call.request_id), *call.notes.header()]
        if call.model:
            headers.append((claude.SERVED_MODEL_HEADER, call.model))
        return headers + list(self.gate.origin_headers(call.headers))

    async def serve(self, call: ClaudeCall) -> dict[str, Any] | None:
        """The answer's body; None when the client left before it, or its answer was streamed."""
        if barred := await ClaudeAccess.barred(self.gate.state_dir, call.peer):
            self.gate.log(f"refused {call.method} {call.path} from {call.peer} (air gap)")
            raise ClaudeError(claude.PERMISSION, barred)
        if not self.gate.allows(call.state, call.peer, call.method, call.path):
            sentence = self.gate.refusal(call.state)["error"]["message"]
            self.gate.log(f"refused {call.method} {call.path} ({call.state.get('run')})")
            raise ClaudeError(claude.PERMISSION, sentence)
        if ClaudeAccess.needs_https(self.gate, call):
            self.gate.log(f"refused plain {call.method} {call.path} from {call.peer}")
            raise ClaudeError(claude.PERMISSION, claude_access.PLAIN)
        await self.sign_in(call)
        if not call.path.startswith(claude.MESSAGES_PATH):
            return await self.models(call)
        if call.path != claude.MESSAGES_PATH:
            raise ClaudeError(claude.NOT_FOUND, f"This node does not serve {call.path}.")
        if call.method != POST:
            call.status = HTTP_METHOD_NOT_ALLOWED
            raise ClaudeError(claude.INVALID, "Method Not Allowed")
        return await self.messages(call)

    async def sign_in(self, call: ClaudeCall) -> None:
        """The gate's own credential check, refused in the API's shape (CL-31).

        Accounts that cannot be reached are the node's trouble, not the credential's: a client
        tries again after an `overloaded_error` (CL-30).
        """
        headers = ClaudeAccess.for_check(call.headers)
        outcome = await self.gate.auth.check(call.head, call.method, call.path, headers)
        if outcome["verdict"] != SERVE:
            kind = self.gate.auth.client_kind(call.headers)
            self.gate.log(f"auth refused {call.method} {call.path} kind={kind} from {call.peer}")
            sentence = outcome["body"]["error"]["message"]
            unreachable = sentence == gate_auth.UNREACHABLE_BODY["error"]["message"]
            raise ClaudeError(claude.OVERLOADED if unreachable else claude.AUTHENTICATION, sentence)
        call.user, call.subject = self.gate.note_caller(
            outcome, (call.method, call.path, call.peer, call.headers)
        )

    async def drain(self, call: ClaudeCall) -> None:
        """Reads a refused request's body, so closing never resets the client's connection."""
        waits = CONTINUE in dict(call.headers).get(EXPECT, b"").lower()
        await self.gate.drain(call.reader, self.gate.framing(call.headers), waits)

    # -- the model list ------------------------------------------------------------------------

    async def models(self, call: ClaudeCall) -> dict[str, Any]:
        """The model list, or one model of it (§3.5)."""
        Claude.version(call.headers)
        entries = await self.entries()
        pdf = self.pdf_library() is not None
        images = await self.sees_images()
        name = urllib.parse.unquote(call.path[len(claude.MODELS_PATH) + 1 :])
        if not name:
            query = urllib.parse.parse_qs(self.query(call.head), keep_blank_values=True)
            rows = [Claude.model_info(key, entry, pdf, images) for key, entry in entries.items()]
            return Claude.model_page(rows, query)
        target = Claude.served_model(name, {key: key for key in entries})
        if target not in entries:
            raise ClaudeError(claude.NOT_FOUND, f"model: {name}")
        return Claude.model_info(name, entries[target], pdf, images)

    async def entries(self) -> dict[str, dict[str, Any]]:
        """The engine's entry for every name of the node, the default model first."""
        gate = self.gate
        status, body = await gate.adapters.engine_call("GET", claude.MODELS_PATH, None)
        if status != HTTP_OK:
            raise Claude.engine_error(status, body)
        listing = gate.adapters.listing()
        if listing is not None:
            record = gate_adapters.ModelGateAdapters.models(body, listing)
        else:
            with contextlib.suppress(ValueError):
                record = json.loads(body)
        data = record.get("data") if isinstance(record, dict) else None
        rows = [row for row in data or [] if isinstance(row, dict) and row.get("id")]
        if not rows:
            raise ClaudeError(claude.OVERLOADED, "The model server is starting.")
        found = {str(row["id"]): row for row in rows}
        return found | {name: rows[0] for name in gate_compat.ALIASES if name not in found}

    async def sees_images(self) -> bool:
        """Whether the engine says that its model takes images; one that does not say is taken not to."""
        _, body = await self.gate.adapters.engine_call("GET", MODEL_INFO_PATH, None)
        try:
            record = json.loads(body)
        except (ValueError, RecursionError):
            return False
        return isinstance(record, dict) and record.get(SEES_IMAGES) is True

    @classmethod
    def query(cls, head: bytes) -> str:
        """The query of the request's target."""
        return head.split(b" ", 2)[1].decode("latin-1").partition("?")[2]

    # -- messages ------------------------------------------------------------------------------

    async def messages(self, call: ClaudeCall) -> dict[str, Any] | None:
        """A Messages request answered by the engine (§3.1 to §3.3)."""
        version = Claude.version(call.headers)
        record = Claude.read(await self.body(call))
        ids = await self.gate.served_ids()
        if not ids:
            raise ClaudeError(claude.OVERLOADED, "The model server is starting or not answering.")
        served = {name: name for name in ids}
        served |= {name: ids[0] for name in gate_compat.ALIASES if name not in served}
        return await self.while_present(call, self.message(call, record, version, served))

    async def message(
        self, call: ClaudeCall, record: dict[str, Any], version: str, served: dict[str, str]
    ) -> dict[str, Any] | None:
        """The message for a request that was read: its documents, its mapping, the engine's answer.

        None when the message was streamed.
        """
        await self.read_pdfs(record)
        try:
            web = ClaudeWeb.read(record)
        except claude_web.WebRefusalError as error:
            raise ClaudeError(claude.INVALID, str(error)) from None
        chat = Claude.to_chat(record, version, served, call.notes)
        call.model = chat["model"]
        if Claude.shows_images(chat) and not await self.sees_images():
            system = f"{platform.system()} {platform.machine()}"
            raise ClaudeError(
                claude.INVALID, f"The model this node serves on {system} does not take images."
            )
        again = functools.partial(self.with_results, record, version, served, chat)
        if chat["stream"]:
            await self.stream(call, chat, web, again)
            return None
        if web.tools:
            return await self.searched(call, chat, web, again)
        return Claude.message(await self.generate(call, chat), chat, call.model)

    # -- server tools --------------------------------------------------------------------------

    @classmethod
    def with_results(
        cls,
        record: dict[str, Any],
        version: str,
        served: dict[str, str],
        chat: dict[str, Any],
        messages: list[Any],
    ) -> dict[str, Any]:
        """The chat request with the results of the calls an earlier answer left to this one."""
        # Named already.
        made = Claude.to_chat(
            {**record, "messages": messages}, version, served, claude.ClaudeNotes()
        )
        return chat | {"messages": made["messages"]}

    async def searched(
        self,
        call: ClaudeCall,
        chat: dict[str, Any],
        web: Any,  # noqa: ANN401 - a ModelGateClaudeWeb
        again: Callable[[list[Any]], dict[str, Any]],
    ) -> dict[str, Any]:
        """The message for a request with server tools (§5.4), once it is whole."""
        content: list[dict[str, Any]] = []

        async def ask(asked: dict[str, Any]) -> tuple[list[dict[str, Any]], Any, dict[str, Any]]:
            answer = await self.generate(call, asked)
            message = Claude.message(answer, asked, call.model)
            blocks = web.mark(message["content"])
            content.extend(blocks)
            stopped = (message["stop_reason"], message["stop_sequence"])
            if stopped[0] == claude.TOOL_USE and all(b["type"] != claude.TOOL_USE for b in blocks):
                stopped = (claude.END_TURN, None)  # The calls are the node's to run.
            return blocks, stopped, answer.get("usage") or {}

        async def show(results: Awaitable[list[dict[str, Any]]]) -> list[dict[str, Any]]:
            content.extend(blocks := await results)
            return blocks

        stopped = await self.converse(chat, web, again, (ask, show))
        return Claude.envelope(call.model, content, stopped, self.counted(web))

    async def converse(
        self,
        chat: dict[str, Any],
        web: Any,  # noqa: ANN401 - a ModelGateClaudeWeb
        again: Callable[[list[Any]], dict[str, Any]],
        steps: tuple[Callable[..., Awaitable[Any]], Callable[..., Awaitable[Any]]],
    ) -> tuple[str, str | None]:
        """Lets the model answer, runs what it asks of the server tools, and lets it go on.

        Args:
            chat: The engine's request.
            web: The server tools and what the turn has used of them.
            again: Makes the request anew from the messages with the pending calls' results.
            steps: `ask`, one answer of the engine: its blocks, why it stopped, its usage. And
                `show`, the result blocks of some calls, put into the message.

        Returns:
            tuple[str, str | None]: Why the message ends, and the stop sequence that ended it.
        """
        ask, show = steps
        state = self.gate.state_dir
        if web.pending:
            chat = again(web.place(await show(web.run(state, web.pending))))
        for left in reversed(range(claude_web.ROUNDS)):
            try:
                blocks, stopped, usage = await ask(chat)
            except ClaudeError as error:
                if web.done and error.message.startswith(claude.TOO_LONG):
                    return claude.WINDOW_FULL, None  # The results filled it.
                raise
            web.count(usage)
            uses = [block for block in blocks if web.is_call(block)]
            if not uses or stopped[0] == claude.TOOL_USE:
                # The client's tools go first: the node's calls run when it comes back (`pending`).
                return stopped
            results = await show(web.run(state, uses))
            if stopped[0] != claude.END_TURN:
                return stopped
            room = chat["max_tokens"] - Claude.usage(usage)["output_tokens"]
            if room < 1:
                return claude.MAX_TOKENS, None
            if not left:
                break
            chat = self.onward(chat, [*blocks, *results], room)
        return claude.PAUSE_TURN, None

    @classmethod
    def onward(
        cls, chat: dict[str, Any], blocks: list[dict[str, Any]], room: int
    ) -> dict[str, Any]:
        """The next request of a turn: what was said and found, and the output that is left."""
        said = Claude.assistant_turn(blocks, "content", claude.VERSION_2023, claude.ClaudeNotes())
        messages = list(chat["messages"])
        out = {name: value for name, value in chat.items() if name != claude.GO_ON}
        if chat.get(claude.GO_ON):  # The answer went on with the client's last words.
            begun = messages.pop()["content"]
            said[0] = {**said[0], "content": begun + said[0]["content"]}
        # A choice that forces a call is met by the first one.
        return out | {
            "messages": [*messages, *said],
            "max_tokens": room,
            "tool_choice": claude.NO_TOOL if chat.get("tool_choice") == claude.NO_TOOL else "auto",
        }

    @classmethod
    def counted(cls, web: Any) -> dict[str, Any]:  # noqa: ANN401 - a ModelGateClaudeWeb
        """The usage of a whole turn, its searches and fetches with it."""
        return Claude.usage(web.usage) | {"server_tool_use": web.requests()}

    async def body(self, call: ClaudeCall) -> bytes:
        """The request's body, the client told to send it when it asks first."""
        framing = self.gate.framing(call.headers)
        too_large = framing[1] > claude.BODY_LIMIT
        if not too_large:
            if CONTINUE in dict(call.headers).get(EXPECT, b"").lower():
                call.writer.write(b"HTTP/1.1 100 Continue\r\n\r\n")
                await call.writer.drain()
            read = gate_adapters.ModelGateAdapters.read_body
            body = await read(call.reader, framing, claude.BODY_LIMIT)
            call.body_read = True
            if body is not None:
                return body
        raise ClaudeError(claude.TOO_LARGE, "Request exceeds the maximum size")

    async def while_present(self, call: ClaudeCall, work: Any) -> Any:  # noqa: ANN401 - a coroutine
        """The work's result; None, the work cancelled, when the client leaves first (CL-10)."""
        task = asyncio.ensure_future(work)
        gone = asyncio.ensure_future(self.gate.watch_client(call.reader))
        try:
            await asyncio.wait((task, gone), return_when=asyncio.FIRST_COMPLETED)
            return await task if task.done() else None
        finally:
            for one in (task, gone):
                one.cancel()
            await asyncio.gather(task, gone, return_exceptions=True)

    async def generate(self, call: ClaudeCall, chat: dict[str, Any]) -> dict[str, Any]:
        """The engine's chat completion for a request; its errors as the API's."""
        status, body = await self.engine(call, chat)
        room = Claude.room_left(status, body)
        if room is not None and room < chat["max_tokens"]:
            # `chat` keeps the limit asked for, so the answer says that the window ended it.
            status, body = await self.engine(call, chat | {"max_tokens": room})
        if status != HTTP_OK:
            raise Claude.engine_error(status, body)
        try:
            answer = json.loads(body)
        except (ValueError, RecursionError):
            answer = None
        if not isinstance(answer, dict):
            raise ClaudeError(claude.API, "The model server sent an answer the node cannot read.")
        return answer

    async def engine(self, call: ClaudeCall, chat: dict[str, Any]) -> tuple[int, bytes]:
        """One generation request to the engine: its status (0 when it does not answer) and body."""
        refusal, wire = await self.wire(call, chat)
        if refusal is not None:
            return refusal
        try:
            async with self.sent(call, wire) as (reader, tap):
                status, headers = await self.read_head(reader)
                return status, await self.read_all(self.pieces(reader, headers, tap))
        except BROKEN:
            return 0, b""

    async def wire(
        self, call: ClaudeCall, chat: dict[str, Any]
    ) -> tuple[tuple[int, bytes] | None, bytes]:
        """The bytes of a generation request, or the adapters' refusal of it (status and body)."""
        gate = self.gate
        data = json.dumps(chat).encode("utf-8")
        listing = gate.adapters.listing()
        if listing is not None:
            refusal, data, _ = await gate.adapters.rewrite(data, listing)
            if refusal is not None:
                return (refusal[0], json.dumps(refusal[1]).encode("utf-8")), b""
        lines = [f"POST {CHAT_PATH} HTTP/1.1".encode(), b"Content-Type: application/json"]
        lines.append(f"Host: {gate.upstream[0]}:{gate.upstream[1]}".encode("latin-1"))
        lines += [name + b": " + value for name, value in call.headers if name in KEPT_HEADERS]
        head = gate.scope_head(b"\r\n".join([*lines, b"", b""]), call.subject)
        key = gate.adapters.key() if listing is not None else None
        return None, gate.rewrite_head(head, key, len(data)) + data

    @contextlib.asynccontextmanager
    async def sent(
        self, call: ClaudeCall, wire: bytes
    ) -> AsyncIterator[tuple[asyncio.StreamReader, dict[str, Any] | None]]:
        """The engine's side of a request that was sent to it, and the tap its usage is read with.

        Leaving it closes the connection, which ends a request that still runs, and logs the usage.
        """
        reader, writer = await asyncio.wait_for(
            asyncio.open_connection(*self.gate.upstream), CONNECT_TIMEOUT_S
        )
        tap = self.gate.answer_tap(POST, CHAT_PATH, call.headers)
        if tap is not None and call.counted:
            tap["requests"] = 0  # A later answer of the engine for the same request.
        call.counted = True
        try:
            writer.write(wire)
            await writer.drain()
            yield reader, tap
        finally:
            writer.close()
            if tap is not None and call.user not in ("", NO_USER):
                tap["user"] = call.user
            self.gate.end_tap(tap)

    @classmethod
    async def read_head(cls, reader: asyncio.StreamReader) -> tuple[int, list[tuple[bytes, bytes]]]:
        """The status and the headers of the engine's answer."""
        while True:
            lines = (await reader.readuntil(b"\r\n\r\n")).split(CRLF)
            status = int(lines[0].split(b" ", 2)[1])
            if status >= HTTP_OK:
                pairs = [line.partition(b":") for line in lines[1:] if line]
                return status, [(name.strip().lower(), value.strip()) for name, _, value in pairs]

    async def pieces(
        self,
        reader: asyncio.StreamReader,
        headers: list[tuple[bytes, bytes]],
        tap: dict[str, Any] | None,
    ) -> AsyncIterator[bytes]:
        """The body of the engine's answer as it arrives, however it is delimited."""
        kind, left = self.gate.framing(headers)
        chunked = kind == gate_adapters.FRAMING_CHUNKED
        endless = not chunked and dict(headers).get(b"content-length") is None
        while chunked or endless or left:
            if chunked:
                size = int((await reader.readuntil(CRLF)).split(b";", 1)[0], 16)
                piece = (await reader.readexactly(size + len(CRLF)))[:size] if size else b""
            else:
                piece = await reader.read(PIECE if endless else min(left, PIECE))
                left -= 0 if endless else len(piece)
                if not piece and not endless:
                    raise asyncio.IncompleteReadError(b"", left)
            if not piece:
                return
            if tap is not None:
                self.gate.feed_usage(tap, piece)
            yield piece

    @classmethod
    async def read_all(cls, pieces: AsyncIterator[bytes]) -> bytes:
        """A whole body."""
        parts = bytearray()
        async for piece in pieces:
            parts += piece
            if len(parts) > ANSWER_LIMIT:
                raise ValueError("the engine's answer is too large")
        return bytes(parts)

    # -- streaming -----------------------------------------------------------------------------

    async def stream(
        self,
        call: ClaudeCall,
        chat: dict[str, Any],
        web: Any,  # noqa: ANN401 - a ModelGateClaudeWeb
        again: Callable[[list[Any]], dict[str, Any]],
    ) -> None:
        """Streams the engine's answer as the API's events (§3.2).

        Raises:
            ClaudeError: For an error before the first event; a later one is an event (CL-9).
        """
        call.stream = ClaudeStream(chat, call.model)
        try:
            if web.tools:
                await self.stream_searched(call, chat, web, again)
            else:
                await self.relayed(call, chat)
                await self.send(call, call.stream.finish())
        except BROKEN:
            await self.fail(call, Claude.engine_error(0, b""))
        except ClaudeError as error:
            await self.fail(call, error)

    async def relayed(self, call: ClaudeCall, chat: dict[str, Any]) -> None:
        """One answer of the engine passed on, asked again when a smaller limit is all it needs."""
        room = await self.relay(call, chat)
        if room is not None:
            await self.relay(call, chat | {"max_tokens": room})

    async def stream_searched(
        self,
        call: ClaudeCall,
        chat: dict[str, Any],
        web: Any,  # noqa: ANN401 - a ModelGateClaudeWeb
        again: Callable[[list[Any]], dict[str, Any]],
    ) -> None:
        """Streams the message of a request with server tools (§5.4)."""
        stream = call.stream
        stream.web = web

        async def ask(asked: dict[str, Any]) -> tuple[list[dict[str, Any]], Any, dict[str, Any]]:
            stream.more(asked)
            await self.relayed(call, asked)
            events, stopped = stream.end()
            await self.send(call, events)
            return stream.answered(), stopped, stream.counts

        async def show(results: Awaitable[list[dict[str, Any]]]) -> list[dict[str, Any]]:
            blocks = await self.patiently(call, results)
            await self.send(call, [event for block in blocks for event in stream.whole(block)])
            return blocks

        stopped = await self.converse(chat, web, again, (ask, show))
        await self.send(call, stream.last(stopped, self.counted(web)))

    async def fail(self, call: ClaudeCall, error: Any) -> None:  # noqa: ANN401 - a ClaudeError
        """Ends a stream with an error; one that has not started is refused as any request is."""
        if not call.streaming:
            raise error
        with contextlib.suppress(OSError):  # The client may be what broke.
            await self.send(call, [ClaudeStream.error(error, call.request_id)])

    async def relay(self, call: ClaudeCall, chat: dict[str, Any]) -> int | None:
        """One request to the engine, its answer passed on as it comes.

        Returns:
            int | None: The room left, when the engine refused a larger `max_tokens` before anything
            was sent to the client; None when the whole answer was sent.
        """
        refusal, wire = await self.wire(call, chat)
        if refusal is not None:
            raise Claude.engine_error(*refusal)
        async with self.sent(call, wire) as (reader, tap):
            status, headers = await self.patiently(call, self.read_head(reader))
            pieces = self.pieces(reader, headers, tap)
            if status != HTTP_OK:
                return self.refused(call, chat, status, await self.read_all(pieces))
            await self.send(call, [])
            await self.pass_on(call, pieces)
        return None

    async def pass_on(self, call: ClaudeCall, pieces: AsyncIterator[bytes]) -> None:
        """Sends the events of each chunk of the engine's stream as it comes."""
        async with contextlib.aclosing(self.lines(pieces)) as lines:
            while (line := await self.patiently(call, anext(lines, None))) is not None:
                chunk = ClaudeStream.read_line(line)
                events = call.stream.feed(chunk) if chunk is not None else []
                if events:
                    await self.send(call, events)

    @classmethod
    def refused(cls, call: ClaudeCall, chat: dict[str, Any], status: int, body: bytes) -> int:
        """The room left, when a smaller `max_tokens` is all a refused request needs.

        Raises:
            ClaudeError: For any other refusal, and once the client has had an event (CL-9), but
                for the answers after a search or a fetch, whose results took the room.
        """
        room = Claude.room_left(status, body)
        late = call.streaming and not call.stream.first
        if room is None or room >= chat["max_tokens"] or late:
            raise Claude.engine_error(status, body)
        return room

    @classmethod
    async def lines(cls, pieces: AsyncIterator[bytes]) -> AsyncGenerator[bytes, None]:
        """The lines of the engine's stream, of any length up to the answer's limit."""
        held = bytearray()
        async for piece in pieces:
            *whole, rest = piece.split(b"\n")
            for line in whole:
                yield bytes(held + line)
                held.clear()
            held += rest
            if len(held) > ANSWER_LIMIT:
                raise ValueError("the engine's answer is too large")
        if held:
            yield bytes(held)

    async def patiently(self, call: ClaudeCall, work: Awaitable[Any]) -> Any:  # noqa: ANN401 - the work's result
        """The work's result, the client told meanwhile that its request is being worked on."""
        task = asyncio.ensure_future(work)
        try:
            while True:
                wait = PING_S if call.streaming else ACCEPT_WAIT_S
                done, _ = await asyncio.wait((task,), timeout=wait)
                if done:
                    return task.result()
                await self.send(call, [ClaudeStream.ping()] if call.streaming else [])
        finally:
            if not task.done():
                task.cancel()
                await asyncio.gather(task, return_exceptions=True)

    async def send(self, call: ClaudeCall, events: list[dict[str, Any]]) -> None:
        """Writes events at once, after the answer's head and `message_start` when they are first."""
        data = b"".join(ClaudeStream.encode(event) for event in events)
        if not call.streaming:
            call.streaming = True
            lines = ["HTTP/1.1 200 OK", "Content-Type: text/event-stream; charset=utf-8"]
            lines += ["Cache-Control: no-cache", "X-Accel-Buffering: no", "Connection: close"]
            lines += [f"{name}: {value}" for name, value in self.answer_headers(call)]
            head = ("\r\n".join(lines) + "\r\n\r\n").encode("latin-1")
            data = head + ClaudeStream.encode(call.stream.start()) + data
        call.writer.write(data)
        await call.writer.drain()

    # -- documents -----------------------------------------------------------------------------

    def pdf_library(self) -> Path | None:
        """PDFium beside the gate's state, when the node has the local file index."""
        path = Path(self.gate.state_dir) / gate_pdf.LIBRARY_NAME
        return path if path.is_file() else None

    async def read_pdfs(self, record: dict[str, Any]) -> None:
        """Turns each PDF source into a text source (CL-49); one that cannot be read stays."""
        library = self.pdf_library()
        for source in Claude.pdf_sources(record):
            try:
                data = base64.b64decode(source.get("data") or "", validate=True)
            except (TypeError, ValueError, binascii.Error):
                raise ClaudeError(
                    claude.INVALID, "messages: a document's data is not valid base64"
                ) from None
            source["data"] = None  # Not held twice while the text is read.
            text = await self.pdf_text(library, data) if library is not None else None
            if text:
                source.clear()
                source.update({"type": "text", "data": text})

    async def pdf_text(self, library: Path, data: bytes) -> str | None:
        """One PDF's text, read by a process of its own; None when it has none or fails."""
        async with self.pdf_turn:
            process = await asyncio.create_subprocess_exec(
                sys.executable,
                "-I",
                str(gate_pdf.__file__),
                str(library),
                stdin=asyncio.subprocess.PIPE,
                stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.DEVNULL,
            )
            try:
                out, _ = await asyncio.wait_for(process.communicate(data), PDF_TIMEOUT_S)
            except TimeoutError:
                return None
            finally:
                if process.returncode is None:
                    process.kill()
                    await process.wait()
        if process.returncode != 0:
            self.gate.log(f"a PDF could not be read (exit {process.returncode})")
            return None
        return out.decode("utf-8", "replace").strip() or None
