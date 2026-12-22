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
import importlib
import json
import sys
import urllib.parse
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Final

try:
    claude = importlib.import_module("dreamference.vllm_server.model_gate_claude")
    gate_pdf = importlib.import_module("dreamference.vllm_server.model_gate_pdf")
    gate_compat = importlib.import_module("dreamference.vllm_server.model_gate_compat")
    gate_adapters = importlib.import_module("dreamference.vllm_server.model_gate_adapters")
except ImportError:
    claude = importlib.import_module("model_gate_claude")
    gate_pdf = importlib.import_module("model_gate_pdf")
    gate_compat = importlib.import_module("model_gate_compat")
    gate_adapters = importlib.import_module("model_gate_adapters")
Claude = claude.ModelGateClaude
ClaudeError = claude.ClaudeError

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
                return  # The client left.
        except ClaudeError as error:
            call.status = call.status if call.status != HTTP_OK else claude.STATUS[error.kind]
            body = Claude.error_body(error, call.request_id)
            if error.kind == claude.OVERLOADED:
                extra.append(("retry-after", claude.RETRY_AFTER_S))
            if not call.body_read:
                await self.drain(call)
        extra += [(claude.REQUEST_ID_HEADER, call.request_id), *call.notes.header()]
        if call.model:
            extra.append((claude.SERVED_MODEL_HEADER, call.model))
        extra += self.gate.origin_headers(call.headers)
        reason = REASONS.get(call.status, "Error")
        head_only = call.method == HEAD
        await self.gate.respond(writer, call.status, reason, body, extra, head_only=head_only)

    async def serve(self, call: ClaudeCall) -> dict[str, Any] | None:
        """The answer's body; None when the client left before it."""
        if not self.gate.allows(call.state, call.peer, call.method, call.path):
            sentence = self.gate.refusal(call.state)["error"]["message"]
            self.gate.log(f"refused {call.method} {call.path} ({call.state.get('run')})")
            raise ClaudeError(claude.PERMISSION, sentence)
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
        """The gate's own credential check, refused in the API's shape."""
        outcome = await self.gate.auth.check(call.head, call.method, call.path, call.headers)
        if outcome["verdict"] != SERVE:
            kind = self.gate.auth.client_kind(call.headers)
            self.gate.log(f"auth refused {call.method} {call.path} kind={kind} from {call.peer}")
            raise ClaudeError(claude.AUTHENTICATION, outcome["body"]["error"]["message"])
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
        name = urllib.parse.unquote(call.path[len(claude.MODELS_PATH) + 1 :])
        if not name:
            query = urllib.parse.parse_qs(self.query(call.head), keep_blank_values=True)
            rows = [Claude.model_info(key, entry, pdf) for key, entry in entries.items()]
            return Claude.model_page(rows, query)
        target = Claude.served_model(name, {key: key for key in entries})
        if target not in entries:
            raise ClaudeError(claude.NOT_FOUND, f"model: {name}")
        return Claude.model_info(name, entries[target], pdf)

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
    ) -> dict[str, Any]:
        """The message for a request that was read: its documents, its mapping, the engine's answer."""
        await self.read_pdfs(record)
        chat = Claude.to_chat(record, version, served, call.notes)
        call.model = chat["model"]
        return Claude.message(await self.generate(call, chat), chat, call.model)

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
        gate = self.gate
        data = json.dumps(chat).encode("utf-8")
        listing = gate.adapters.listing()
        if listing is not None:
            refusal, data, _ = await gate.adapters.rewrite(data, listing)
            if refusal is not None:
                return refusal[0], json.dumps(refusal[1]).encode("utf-8")
        lines = [f"POST {CHAT_PATH} HTTP/1.1".encode(), b"Content-Type: application/json"]
        lines.append(f"Host: {gate.upstream[0]}:{gate.upstream[1]}".encode("latin-1"))
        lines += [name + b": " + value for name, value in call.headers if name in KEPT_HEADERS]
        head = gate.scope_head(b"\r\n".join([*lines, b"", b""]), call.subject)
        key = gate.adapters.key() if listing is not None else None
        try:
            reader, writer = await asyncio.wait_for(
                asyncio.open_connection(*gate.upstream), CONNECT_TIMEOUT_S
            )
        except (TimeoutError, OSError):
            return 0, b""
        tap = gate.usage_tap(POST, CHAT_PATH, call.headers)
        try:
            writer.write(gate.rewrite_head(head, key, len(data)) + data)
            await writer.drain()
            status, body = await self.read_answer(reader)
            if tap is not None:
                gate.feed_usage(tap, body)
            return status, body
        except (OSError, asyncio.IncompleteReadError, asyncio.LimitOverrunError, ValueError):
            return 0, b""
        finally:
            writer.close()  # A request still running is ended by it.
            if tap is not None and call.user not in ("", NO_USER):
                tap["user"] = call.user
            gate.log_usage(tap)

    async def read_answer(self, reader: asyncio.StreamReader) -> tuple[int, bytes]:
        """The engine's status and whole body, however the body is delimited."""
        while True:
            lines = (await reader.readuntil(b"\r\n\r\n")).split(b"\r\n")
            status = int(lines[0].split(b" ", 2)[1])
            if status >= HTTP_OK:
                break
        pairs = [line.partition(b":") for line in lines[1:] if line]
        headers = [(name.strip().lower(), value.strip()) for name, _, value in pairs]
        framing = self.gate.framing(headers)
        if (
            framing[0] == gate_adapters.FRAMING_LENGTH
            or framing[0] == gate_adapters.FRAMING_CHUNKED
        ):
            read = gate_adapters.ModelGateAdapters.read_body
            body = await read(reader, framing, ANSWER_LIMIT)
            if body is None:
                raise ValueError("the engine's answer is too large")
            return status, body
        if (b"content-length", b"0") in headers:
            return status, b""
        parts = bytearray()
        while part := await reader.read(1 << 16):
            parts += part
            if len(parts) > ANSWER_LIMIT:
                raise ValueError("the engine's answer is too large")
        return status, bytes(parts)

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
