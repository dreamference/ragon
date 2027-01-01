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
import hashlib
import importlib
import json
import platform
import sys
import urllib.parse
from collections.abc import AsyncGenerator, AsyncIterator, Awaitable, Callable
from dataclasses import dataclass, field, replace
from pathlib import Path
from typing import Any, Final

try:
    claude = importlib.import_module("dreamference.vllm_server.model_gate_claude")
    claude_stream = importlib.import_module("dreamference.vllm_server.model_gate_claude_stream")
    claude_access = importlib.import_module("dreamference.vllm_server.model_gate_claude_access")
    claude_keys = importlib.import_module("dreamference.vllm_server.model_gate_claude_keys")
    claude_thinking = importlib.import_module("dreamference.vllm_server.model_gate_claude_thinking")
    claude_betas = importlib.import_module("dreamference.vllm_server.model_gate_claude_betas")
    claude_images = importlib.import_module("dreamference.vllm_server.model_gate_claude_images")
    claude_web = importlib.import_module("dreamference.vllm_server.model_gate_claude_web")
    gate_pdf = importlib.import_module("dreamference.vllm_server.model_gate_pdf")
    gate_compat = importlib.import_module("dreamference.vllm_server.model_gate_compat")
    gate_adapters = importlib.import_module("dreamference.vllm_server.model_gate_adapters")
    gate_auth = importlib.import_module("dreamference.vllm_server.model_gate_auth")
except ImportError:
    claude = importlib.import_module("model_gate_claude")
    claude_stream = importlib.import_module("model_gate_claude_stream")
    claude_access = importlib.import_module("model_gate_claude_access")
    claude_keys = importlib.import_module("model_gate_claude_keys")
    claude_thinking = importlib.import_module("model_gate_claude_thinking")
    claude_betas = importlib.import_module("model_gate_claude_betas")
    claude_images = importlib.import_module("model_gate_claude_images")
    claude_web = importlib.import_module("model_gate_claude_web")
    gate_pdf = importlib.import_module("model_gate_pdf")
    gate_compat = importlib.import_module("model_gate_compat")
    gate_adapters = importlib.import_module("model_gate_adapters")
    gate_auth = importlib.import_module("model_gate_auth")
Claude = claude.ModelGateClaude
ClaudeError = claude.ClaudeError
ClaudeStream = claude_stream.ModelGateClaudeStream
ClaudeAccess = claude_access.ModelGateClaudeAccess
ClaudeThinking = claude_thinking.ModelGateClaudeThinking
ClaudeBetas = claude_betas.ModelGateClaudeBetas
ClaudeWeb = claude_web.ModelGateClaudeWeb

MODEL_INFO_PATH: Final[str] = "/model_info"
SEES_IMAGES: Final[str] = "has_image_understanding"
GET: Final[str] = "GET"
CHAT_PATH: Final[str] = "/v1/chat/completions"
# ragon-serve's route that counts a chat request's prompt without running it. A build that has it
# also keeps to a thinking budget and continues a started answer.
TOKENIZE_PATH: Final[str] = "/tokenize"
# How long the node goes by what it found of the engine; another build may be started meanwhile.
FOUND_FOR_S: Final[float] = 60.0
# How many unknown beta names a gate writes to its log, each once.
MOST_UNKNOWN_BETAS: Final[int] = 64
NO_USER: Final[str] = "-"
SERVE: Final[str] = "serve"
HTTP_OK: Final[int] = 200
HTTP_METHOD_NOT_ALLOWED: Final[int] = 405
FIRST_ENGINE_ERROR: Final[int] = 500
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
# A stream with nothing to say sends a `ping` this often (CL-7).
PING_S: Final[float] = 10.0
# What a broken connection, or an answer that is no HTTP, raises.
BROKEN: Final[tuple[type[Exception], ...]] = (
    OSError,
    asyncio.IncompleteReadError,
    asyncio.LimitOverrunError,
    ValueError,
)
# Where a client names its session (CL-33): Claude Code in a header, others in `metadata`.
SESSION_HEADER: Final[bytes] = b"x-claude-code-session-id"
# What the primary's nodes know a session by (`group_endpoint/session_key.py`): the history's, then
# the one a user's cap on sessions counts. Both get the same opaque value.
SESSION_NAMES: Final[tuple[bytes, ...]] = (b"thread-id", b"session-id")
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
    429: "Too Many Requests",
    500: "Internal Server Error",
    504: "Gateway Timeout",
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
    betas: list[str] = field(default_factory=list)
    thinking: Any = None  # the `ModelGateClaudeThinking` of a request that was read
    web: Any = None  # and its `ModelGateClaudeWeb`
    fetched: dict[str, str] = field(default_factory=dict)  # its images by URL, as data URLs
    user: str = ""
    subject: str | None = None
    status: int = HTTP_OK
    body_read: bool = False
    counted: bool = False  # as one request of its key
    session: str = ""  # an opaque name of the client's session, for the cluster's nodes
    for_nodes: bool = False  # let in, held or not, because the cluster has nodes
    adapted: bool = False  # for an adapter, which only the own engine serves
    keyed: bool = False  # refused without a credential, whatever its path
    stream: Any = None  # the `ModelGateClaudeStream` of a streamed answer
    streaming: bool = False  # its head and first event are sent
    answers: list[Any] = field(default_factory=list)  # what each answer of the engine used
    failed: bool = False  # it ended in an error, so nobody pays for it
    gone: bool = False  # its client left


class ModelGateClaudeRoute:
    """Answers the Claude routes for one gate."""

    def __init__(self, gate: Any) -> None:  # noqa: ANN401 - the gate service, which loads this module
        """Set up the routes.

        Args:
            gate: The `ModelGateService` whose rules and engine they use.
        """
        self.gate = gate
        self.pdf_turn = asyncio.Semaphore(1)
        self.images = claude_images.ModelGateClaudeImages(gate.auth)
        self.keys = claude_keys.ThinkingKeys(gate.state_dir)
        self.unknown_betas: set[str] = set()
        self.found: tuple[float, bool] | None = None  # when the engine was last looked at, and how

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
            call.failed = True
            call.status = call.status if call.status != HTTP_OK else claude.STATUS[error.kind]
            body = Claude.error_body(error, call.request_id)
            passing = error.kind in claude.PASSING
            extra.append((claude.RETRY_HEADER, "true" if passing else "false"))
            if error.kind == claude.OVERLOADED:
                extra.append(("retry-after", claude.RETRY_AFTER_S))
            if not call.body_read:
                await self.drain(call)
        finally:
            if call.gone or not call.failed:
                self.gate.end_answers(call.subject, call.answers)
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

    async def enter(self, call: ClaudeCall) -> None:
        """The rules before any route: the air gap, a held gate, HTTPS and the credential."""
        if barred := await ClaudeAccess.barred(self.gate.auth, call.peer):
            self.gate.log(f"refused {call.method} {call.path} from {call.peer} (air gap)")
            raise ClaudeError(claude.PERMISSION, barred)
        self.let_in(call)
        if ClaudeAccess.needs_https(self.gate, call):
            self.gate.log(f"refused plain {call.method} {call.path} from {call.peer}")
            raise ClaudeError(claude.PERMISSION, claude_access.PLAIN)
        await self.sign_in(call)

    async def serve(self, call: ClaudeCall) -> dict[str, Any] | None:
        """The answer's body; None when the client left before it, or its answer was streamed."""
        await self.enter(call)
        call.betas = ClaudeBetas.names(call.headers)
        for name in ClaudeBetas.note(call.betas, call.notes):
            if name not in self.unknown_betas and len(self.unknown_betas) < MOST_UNKNOWN_BETAS:
                self.unknown_betas.add(name)
                self.gate.log(f"a Claude client sent the unknown beta {name[:64]!r}")
        if call.path.startswith(claude.MODELS_PATH):
            return await self.models(call)
        if call.path not in (claude.MESSAGES_PATH, claude.COUNT_PATH):
            raise ClaudeError(claude.NOT_FOUND, f"This node does not serve {call.path}.")
        if call.method != POST:
            call.status = HTTP_METHOD_NOT_ALLOWED
            raise ClaudeError(claude.INVALID, "Method Not Allowed")
        if call.path == claude.COUNT_PATH:
            return await self.count(call)
        return await self.messages(call)

    def let_in(self, call: ClaudeCall) -> None:
        """Refuses what a run stops: a hold on this machine does not stop the others."""
        nodes = self.gate.nodes
        if (
            call.method == POST
            and call.path in (claude.MESSAGES_PATH, claude.COUNT_PATH)
            and nodes is not None
        ):
            call.for_nodes = nodes.has_nodes()
        if not call.for_nodes:
            self.check_run(call, call.state)

    def check_run(self, call: ClaudeCall, state: dict[str, Any]) -> None:
        """Refuses a request that a benchmark run keeps from this machine's engine (CL-30)."""
        if not self.gate.allows(state, call.peer, call.method, call.path):
            sentence = self.gate.refusal(state)["error"]["message"]
            self.gate.log(f"refused {call.method} {call.path} ({state.get('run')})")
            raise ClaudeError(claude.PERMISSION, sentence)

    def check_own(self, call: ClaudeCall) -> None:
        """Refuses what the nodes cannot answer while the own engine is held: `let_in` let it in.

        Also when the last node left after that.
        """
        nodes = self.gate.nodes
        if call.for_nodes or (nodes is not None and nodes.has_nodes()):
            state = self.gate.state(self.gate.state_dir)
            self.check_run(call, state)
            self.check_maintenance(call, state)

    def is_held(self, call: ClaudeCall) -> bool:
        """Whether a run or a maintenance keeps the own engine from this request."""
        gate = self.gate
        state = gate.state(gate.state_dir)
        return (
            not gate.allows(state, call.peer, call.method, call.path)
            or gate.maintenance_here(state, call.peer, call.method) is not None
        )

    def check_maintenance(self, call: ClaudeCall, state: dict[str, Any]) -> None:
        """Refuses what only the engine of a primary under maintenance could answer."""
        held = self.gate.maintenance_here(state, call.peer, call.method)
        if held is not None:
            self.gate.log(f"refused {call.method} {call.path} from {call.peer} (maintenance)")
            raise ClaudeError(claude.OVERLOADED, held.message)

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
        keyed = call.keyed or call.path.startswith(claude.MESSAGES_PATH)
        if keyed and not outcome.get("credentialed"):
            # The grace for older clients (AUTH §5) is the OpenAI routes': nothing older calls this.
            self.gate.log(
                f"auth refused {call.method} {call.path} (no credential) from {call.peer}"
            )
            raise ClaudeError(claude.AUTHENTICATION, gate_auth.SIGN_IN_BODY["error"]["message"])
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
        budgets = await self.counts_tokens()
        name = urllib.parse.unquote(call.path[len(claude.MODELS_PATH) + 1 :])
        if not name:
            query = urllib.parse.parse_qs(self.query(call.head), keep_blank_values=True)
            rows = [
                Claude.model_info(key, entry, pdf, images, budgets)
                for key, entry in entries.items()
            ]
            page = Claude.model_page(rows, query)
            if call.method == GET:
                page["ragon_node_status"] = await self.gate.benchmark_node_status()
            return page
        target = Claude.served_model(name, {key: key for key in entries})
        if target not in entries:
            raise ClaudeError(claude.NOT_FOUND, f"model: {name}")
        return Claude.model_info(name, entries[target], pdf, images, budgets)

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

    async def sees_images(self, *, silent: bool = False) -> bool:
        """Whether the engine says that its model takes images; one that does not say is taken not to.

        Args:
            silent: The answer for an engine that is down: a node that takes none says so itself.
        """
        status, body = await self.gate.adapters.engine_call("GET", MODEL_INFO_PATH, None)
        if not status:
            return silent
        if status != HTTP_OK:
            return False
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
        return await self.while_present(call, self.message(call, record, version))

    async def count(self, call: ClaudeCall) -> dict[str, Any] | None:
        """The tokens of a request, counted by the engine and not run (CL-19)."""
        version = Claude.version(call.headers)
        record = Claude.read(await self.body(call))
        return await self.while_present(call, self.counted(call, record, version))

    async def counted(
        self, call: ClaudeCall, record: dict[str, Any], version: str
    ) -> dict[str, Any]:
        """The answer of the token count route."""
        # The API asks for no limit here; the engine's request has one.
        record = {"max_tokens": 1} | record | {"stream": False}
        nodes = self.gate.nodes
        model = record.get("model")
        routed = (
            call.for_nodes
            and nodes is not None
            and not self.gate.is_of_run(call.peer)
            and not (isinstance(model, str) and gate_adapters.ADAPTER_SEPARATOR in model)
        )
        held = routed and self.is_held(call)
        if not routed:
            self.check_own(call)
        call.session = self.session(call.headers, record)
        chat = await self.chat(call, record, version, peer_count=held)
        # The session's node first, as for its messages (CL-33). The own engine counts what that
        # node cannot, unless it is held.
        status, body = await self.count_at_front_door(call, chat) if routed else (0, b"")
        count = self.tokenizer_count(status, body)
        if count is None and not held:
            status, body = await self.count_on_own_engine(call, chat, (status, body), routed=routed)
            count = self.tokenizer_count(status, body)
        if count is not None:
            return {"input_tokens": count}
        if routed:
            if status in (0, HTTP_OK, 404, 502, 503):
                self.check_own(call)
            if status not in (0, HTTP_OK, 404):
                raise Claude.engine_error(status, body)
        raise ClaudeError(
            claude.NOT_FOUND, f"This node's model server cannot count tokens for {call.path}."
        )

    @classmethod
    def tokenizer_count(cls, status: int, body: bytes) -> int | None:
        """Return a count only from a usable tokenizer response."""
        if status != HTTP_OK:
            return None
        try:
            answer = json.loads(body)
        except (ValueError, RecursionError):
            return None
        count = answer.get("count") if isinstance(answer, dict) else None
        return count if type(count) is int and count >= 0 else None

    async def count_on_own_engine(
        self,
        call: ClaudeCall,
        chat: dict[str, Any],
        nodes_answer: tuple[int, bytes],
        *,
        routed: bool,
    ) -> tuple[int, bytes]:
        """The own engine's count of what no node has counted, or the answer that stands instead."""
        self.check_own(call)
        ragon_serve = Claude.is_ragon_serve(self.gate.listed)
        if ragon_serve and not await self.counts_tokens():
            return nodes_answer
        refusal, data = await self.adapted(call, chat)
        if refusal is not None:
            raise Claude.engine_error(*refusal)
        self.check_own(call)
        status, body = await self.gate.adapters.engine_call(
            POST,
            TOKENIZE_PATH,
            json.loads(data),
            before_send=functools.partial(self.check_own, call),
        )
        if not routed:
            if status != HTTP_OK and ragon_serve:
                raise Claude.engine_error(status, body)
            return status, body
        # An engine that is down or has no count route leaves the node's answer standing.
        down = status == 0 or status >= FIRST_ENGINE_ERROR
        return nodes_answer if down or status == claude.STATUS[claude.NOT_FOUND] else (status, body)

    async def count_at_front_door(
        self, call: ClaudeCall, chat: dict[str, Any]
    ) -> tuple[int, bytes]:
        """Get a tokenizer response through the same placement used by Messages."""
        refusal, wire = await self.wire(call, chat, path=TOKENIZE_PATH)
        if refusal is not None:
            return refusal
        nodes = self.gate.nodes
        if nodes is None:
            return 0, b""
        asked = nodes.asked_by_gate(wire, (call.subject, call.peer), call.headers)
        if asked is None:
            return 0, b""
        asked = replace(asked, forward=replace(asked.forward, count_in=self.tokenizer_count))
        try:
            async with nodes.opened(asked) as reader:
                status, headers = await self.read_head(reader)
                return status, await self.read_all(self.pieces(reader, headers, None))
        except BROKEN:
            return 0, b""

    async def counts_tokens(self) -> bool:
        """Whether the engine is a ragon-serve that has the token count route."""
        now = asyncio.get_running_loop().time()
        if self.found is not None and now - self.found[0] < FOUND_FOR_S:
            return self.found[1]
        if self.gate.listed is None:
            await self.gate.served_ids()
        if not Claude.is_ragon_serve(self.gate.listed):
            return False
        # An empty body is refused by the route itself; without it there is no such path.
        status, _ = await self.gate.adapters.engine_call(POST, TOKENIZE_PATH, {})
        has = status == claude.STATUS[claude.INVALID]
        if has or status == claude.STATUS[claude.NOT_FOUND]:  # Else it is starting or in trouble.
            self.found = (now, has)
        return has

    async def chat(
        self, call: ClaudeCall, record: dict[str, Any], version: str, *, peer_count: bool = False
    ) -> dict[str, Any]:
        """The engine's request for a Messages request; `call` learns its model and its thinking."""
        served = await self.served(call, record)
        call.thinking = ClaudeThinking(self.keys, record)
        if call.path == claude.MESSAGES_PATH:
            interleaved = claude_betas.INTERLEAVED in call.betas and bool(record.get("tools"))
            call.thinking.check(record, interleaved)
        call.thinking.settle(record, call.notes)
        await self.read_pdfs(record)
        try:
            call.web = ClaudeWeb.read(record)
        except claude_web.WebRefusalError as error:
            raise ClaudeError(claude.INVALID, str(error)) from None
        newer = peer_count or await self.counts_tokens()
        continues = newer or not Claude.is_ragon_serve(self.gate.listed)
        chat = Claude.to_chat(record, version, served, call.notes, continues=continues)
        chat |= call.thinking.options(chat, call.notes, newer)
        call.model = chat["model"]
        if Claude.shows_images(chat) and not await self.sees_images(silent=call.for_nodes):
            system = f"{platform.system()} {platform.machine()}"
            raise ClaudeError(
                claude.INVALID, f"The model this node serves on {system} does not take images."
            )
        self.images.refuse_gif(chat)
        # Last: a request that is refused fetches nothing. Before any call that is still to run: one
        # whose images are refused runs none.
        await self.images.fill(chat, call.fetched)
        return chat

    async def served(self, call: ClaudeCall, record: dict[str, Any]) -> dict[str, str]:
        """The names a request may give, each with the id the engine serves it by.

        A name the kept list lacks is looked for in a fresh one before it is refused (#4932).
        """
        ids = await self.gate.served_ids()
        if not ids and call.for_nodes:  # The own engine is down; the nodes serve what it served.
            ids = self.gate.ids
            if not ids:  # No list of the engine, so none that could be older than the name.
                return self.names(self.names_for_nodes(record))
        asked = record.get("model")
        # No engine serves a name with control characters, so that one needs no question.
        named = bool(ids) and isinstance(asked, str) and asked != "" and asked.isprintable()
        if named and Claude.served_model(asked, self.names(ids)) is None:
            ids = await self.gate.ids_afresh()
        if not ids:
            raise ClaudeError(claude.OVERLOADED, "The model server is starting or not answering.")
        return self.names(ids)

    @classmethod
    def names(cls, ids: list[str]) -> dict[str, str]:
        """The served ids by their own names, and the first one by the aliases too."""
        served = {name: name for name in ids}
        return served | {name: ids[0] for name in gate_compat.ALIASES if name not in served}

    @classmethod
    def names_for_nodes(cls, record: dict[str, Any]) -> list[str]:
        """The names to serve while this gate has not seen its engine's list since it started.

        A node answers to any name, so the one asked for is taken as it is, as on the OpenAI
        routes. A name of the API stands for the default model.
        """
        names, asked = [gate_compat.ALIASES[0]], record.get("model")
        known = isinstance(asked, str) and Claude.served_model(asked, {names[0]: names[0]})
        if isinstance(asked, str) and not known and asked.isascii() and asked.isprintable():
            names.append(asked)
        return names

    async def message(
        self, call: ClaudeCall, record: dict[str, Any], version: str
    ) -> dict[str, Any] | None:
        """The message for a request that was read: its documents, its mapping, the engine's answer.

        None when the message was streamed.
        """
        call.session = self.session(call.headers, record)
        chat = await self.chat(call, record, version)
        again = functools.partial(self.with_results, call, record, version, chat)
        succeeded = False
        self.gate.benchmark_start()
        try:
            answer = None
            if chat["stream"]:
                await self.stream(call, chat, again)
            elif call.web.tools:
                answer = await self.searched(call, chat, again)
            else:
                generated = await self.generate(call, chat)
                answer = Claude.message(generated, chat, call.model, call.thinking)
            succeeded = not call.failed
            return answer
        finally:
            self.gate.benchmark_finish(succeeded)

    @classmethod
    def session(cls, headers: list[tuple[bytes, bytes]], record: dict[str, Any]) -> str:
        """An opaque name of the session a client names (CL-33); empty when it names none."""
        named = dict(headers).get(SESSION_HEADER, b"").strip()
        metadata = record.get("metadata")
        user = metadata.get("user_id") if isinstance(metadata, dict) else None
        if not named and isinstance(user, str):
            named = user.strip().encode("utf-8", "replace")
        return hashlib.sha256(b"messages:" + named).hexdigest() if named else ""

    # -- server tools --------------------------------------------------------------------------

    async def with_results(
        self,
        call: ClaudeCall,
        record: dict[str, Any],
        version: str,
        chat: dict[str, Any],
        messages: list[Any],
    ) -> dict[str, Any]:
        """The chat request with the results of the calls an earlier answer left to this one."""
        made = Claude.to_chat(
            {**record, "model": chat["model"], "messages": messages},
            version,
            {chat["model"]: chat["model"]},
            claude.ClaudeNotes(),  # Named already.
        )
        await self.images.fill(made, call.fetched)
        return chat | {"messages": made["messages"]}

    async def searched(
        self,
        call: ClaudeCall,
        chat: dict[str, Any],
        again: Callable[[list[Any]], Awaitable[dict[str, Any]]],
    ) -> dict[str, Any]:
        """The message for a request with server tools (§5.4), once it is whole."""
        content: list[dict[str, Any]] = []
        web = call.web

        async def ask(asked: dict[str, Any]) -> tuple[list[dict[str, Any]], Any, dict[str, Any]]:
            answer = await self.generate(call, asked)
            message = Claude.message(answer, asked, call.model, call.thinking)
            blocks = web.mark(message["content"])
            content.extend(blocks)
            stopped = (message["stop_reason"], message["stop_sequence"])
            if stopped[0] == claude.TOOL_USE and all(b["type"] != claude.TOOL_USE for b in blocks):
                stopped = (claude.END_TURN, None)  # The calls are the node's to run.
            return blocks, stopped, answer.get("usage") or {}

        async def show(results: Awaitable[list[dict[str, Any]]]) -> list[dict[str, Any]]:
            content.extend(blocks := await results)
            return blocks

        stopped = await self.converse(web, chat, again, (ask, show))
        return Claude.envelope(call.model, content, stopped, self.turn_usage(web))

    async def converse(
        self,
        web: Any,  # noqa: ANN401 - a ModelGateClaudeWeb
        chat: dict[str, Any],
        again: Callable[[list[Any]], Awaitable[dict[str, Any]]],
        steps: tuple[Callable[..., Awaitable[Any]], Callable[..., Awaitable[Any]]],
    ) -> tuple[str, str | None]:
        """Lets the model answer, runs what it asks of the server tools, and lets it go on.

        Args:
            web: The server tools and what the turn has used of them.
            chat: The engine's request.
            again: Makes the request anew from the messages with the pending calls' results.
            steps: `ask`, one answer of the engine: its blocks, why it stopped, its usage. And
                `show`, the result blocks of some calls, put into the message.

        Returns:
            tuple[str, str | None]: Why the message ends, and the stop sequence that ended it.
        """
        ask, show = steps
        state = self.gate.state_dir
        if web.pending:
            chat = await again(web.place(await show(web.run(state, web.pending))))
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
    def turn_usage(cls, web: Any) -> dict[str, Any]:  # noqa: ANN401 - a ModelGateClaudeWeb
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
                self.note_status(tap, status)
                return status, await self.read_all(self.pieces(reader, headers, tap))
        except BROKEN:
            return 0, b""

    async def wire(
        self, call: ClaudeCall, chat: dict[str, Any], *, path: str = CHAT_PATH
    ) -> tuple[tuple[int, bytes] | None, bytes]:
        """The bytes of an engine request, or the adapters' refusal of it (status and body)."""
        gate = self.gate
        if gate_adapters.ADAPTER_SEPARATOR in chat["model"]:
            self.check_own(call)  # Before the adapter is loaded into an engine that is held.
        refusal, data = await self.adapted(call, chat)
        if refusal is not None:
            return refusal, b""
        lines = [f"POST {path} HTTP/1.1".encode(), b"Content-Type: application/json"]
        lines.append(f"Host: {gate.upstream[0]}:{gate.upstream[1]}".encode("latin-1"))
        lines += [name + b": " + value for name, value in call.headers if name in KEPT_HEADERS]
        if call.session:
            lines += [name + b": " + call.session.encode("ascii") for name in SESSION_NAMES]
        head = gate.scope_head(b"\r\n".join([*lines, b"", b""]), call.subject)
        key = gate.adapters.key() if gate.adapters.listing() is not None else None
        return None, gate.rewrite_head(head, key, len(data)) + data

    async def adapted(
        self, call: ClaudeCall, chat: dict[str, Any]
    ) -> tuple[tuple[int, bytes] | None, bytes]:
        """A request's body after the adapters' rules, or their refusal (status and body).

        `call` learns whether it is for an adapter.
        """
        data = json.dumps(chat).encode("utf-8")
        listing = self.gate.adapters.listing()
        if listing is not None:
            refusal, data, swapped = await self.gate.adapters.rewrite(data, listing)
            call.adapted = swapped is not None
        else:
            refusal = await self.gate.unserved(chat["model"])
        if refusal is not None:
            return (refusal[0], json.dumps(refusal[1]).encode("utf-8")), b""
        return None, data

    @contextlib.asynccontextmanager
    async def sent(
        self, call: ClaudeCall, wire: bytes
    ) -> AsyncIterator[tuple[asyncio.StreamReader, dict[str, Any] | None]]:
        """The engine's side of a request that was sent to it, and the tap its usage is read with.

        Leaving it closes the connection, which ends a request that still runs, and logs the usage.
        """
        tap = self.gate.answer_tap(POST, CHAT_PATH, call.headers, wire.partition(b"\r\n\r\n")[2])
        if tap is not None:
            # One request of the person, however often the engine is asked: one row at its end.
            tap["answers"] = call.answers
            _, _, tap["headers"] = self.gate.parse_head(wire.partition(b"\r\n\r\n")[0] + CRLF * 2)
        entered = left = False
        try:
            async with self.connected(call, wire, tap) as reader:
                if tap is not None and call.counted:
                    tap["requests"] = 0  # A later answer of the engine for the same request.
                call.counted = entered = True
                yield reader, tap
        except asyncio.CancelledError:
            left = True
            raise
        finally:
            # Once the connection is closed: by then the FrontDoor knows how its answer ended.
            if entered:
                if tap is not None and call.user not in ("", NO_USER):
                    tap["user"] = call.user
                self.gate.end_tap(tap, left=left or call.gone)

    @contextlib.asynccontextmanager
    async def connected(
        self, call: ClaudeCall, wire: bytes, tap: dict[str, Any] | None
    ) -> AsyncIterator[asyncio.StreamReader]:
        """The answer to a request, from one of the cluster's nodes when it has any (CL-33).

        An adapter's request, and a benchmark run's own, go to the own engine and take a seat there.
        `tap` learns whether the FrontDoor counts the request.

        Raises:
            ClaudeError: Only the own engine could answer, and it is held.
        """
        nodes = self.gate.nodes
        if nodes is not None and not call.adapted and not self.gate.is_of_run(call.peer):
            asked = nodes.asked_by_gate(wire, (call.subject, call.peer), call.headers)
            if asked is not None:
                async with nodes.opened(asked, tap) as answer:
                    yield answer
                return
            # The headers as the own engine gets them: they name the session as a node's would.
            _, _, headers = self.gate.parse_head(wire.partition(b"\r\n\r\n")[0] + b"\r\n\r\n")
            nodes.goes_direct((POST, CHAT_PATH, headers), call.subject, call.peer)
        self.check_own(call)
        with contextlib.nullcontext() if nodes is None else nodes.seat(POST, CHAT_PATH):
            reader, writer = await asyncio.wait_for(
                asyncio.open_connection(*self.gate.upstream), CONNECT_TIMEOUT_S
            )
            try:
                writer.write(wire)
                await writer.drain()
                yield reader
            finally:
                writer.close()

    @classmethod
    def note_status(cls, tap: dict[str, Any] | None, status: int) -> None:
        """Keeps the engine's status: what it refused used no tokens."""
        if tap is not None:
            tap["status"] = status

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
            if tap is not None and not tap.get("routed"):  # else the FrontDoor's client read it
                if tap.get("meter") is None:
                    self.gate.feed_usage(tap, piece)
                else:
                    tap["meter"].feed(piece)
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
        again: Callable[[list[Any]], Awaitable[dict[str, Any]]],
    ) -> None:
        """Streams the engine's answer as the API's events (§3.2).

        Raises:
            ClaudeError: For an error before the first event; a later one is an event (CL-9).
        """
        call.stream = ClaudeStream(chat, call.model, call.thinking)
        try:
            if call.web.tools:
                await self.stream_searched(call, chat, again)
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
        again: Callable[[list[Any]], Awaitable[dict[str, Any]]],
    ) -> None:
        """Streams the message of a request with server tools (§5.4)."""
        stream, web = call.stream, call.web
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

        stopped = await self.converse(web, chat, again, (ask, show))
        await self.send(call, stream.last(stopped, self.turn_usage(web)))

    async def fail(self, call: ClaudeCall, error: Any) -> None:  # noqa: ANN401 - a ClaudeError
        """Ends a stream with an error; one that has not started is refused as any request is."""
        call.failed = True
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
            self.note_status(tap, status)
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
        """Wait silently before the stream starts, then keep the open stream alive."""
        if not call.streaming:
            return await work
        task = asyncio.ensure_future(work)
        try:
            while True:
                done, _ = await asyncio.wait((task,), timeout=PING_S)
                if done:
                    return task.result()
                await self.send(call, [ClaudeStream.ping()])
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
        try:
            call.writer.write(data)
            await call.writer.drain()
        except OSError:
            # One who leaves while the error of a failed request is written still owes nothing.
            call.gone = call.gone or not call.failed
            raise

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
