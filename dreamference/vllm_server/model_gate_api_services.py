"""Embeddings, speech to text and text to speech, passed to this node's own services.

Copied beside `model_gate_service.py` into the gate's container (standard library only) and loaded
by it only while `[features] claude_api` is on (RAGON_CLAUDE_API §10.5, CL-60). A request meets the
rules of the Messages API first: the air gap, HTTPS, a key of its own and that key's count. Then it
goes to a program on this machine's loopback, without the caller's credential. The gate knows a
service only from `node.json`, so nothing is sent to a port that nobody named.

Every refusal has the shape of the API these three routes belong to.
"""

import asyncio
import contextlib
import importlib
import json
import re
from pathlib import Path
from typing import Any, Final

try:
    claude = importlib.import_module("dreamference.vllm_server.model_gate_claude")
    claude_route = importlib.import_module("dreamference.vllm_server.model_gate_claude_route")
    api_error = importlib.import_module("dreamference.vllm_server.model_gate_api_error")
except ImportError:
    claude = importlib.import_module("model_gate_claude")
    claude_route = importlib.import_module("model_gate_claude_route")
    api_error = importlib.import_module("model_gate_api_error")
ClaudeError = claude.ClaudeError
ServiceError = api_error.ServiceError

HOST: Final[str] = "127.0.0.1"
NODE_FILE: Final[str] = "node.json"
# Where `ModelGate` stages the services: a port and, where the node has one model, its name.
SETTING: Final[str] = "api_services"
CONNECT_TIMEOUT_S: Final[float] = 5.0
# A first request may wait for the service to load its model.
ANSWER_TIMEOUT_S: Final[float] = 300.0
# At most two long requests fit within the speech sidecar's memory budget.
SPEECH_CONCURRENCY: Final[int] = 2
SPEECH_PATH: Final[str] = "/v1/audio/speech"
HEAD_LIMIT: Final[int] = 64 << 10
# The most read of a service's refusal.
REFUSAL_LIMIT: Final[int] = 64 << 10
MOST_PORT: Final[int] = 65535
HTTP_ERROR: Final[int] = 400
HTTP_OK: Final[int] = 200
HTTP_REDIRECT: Final[int] = 300
HTTP_NOT_FOUND: Final[int] = 404
HTTP_METHOD_NOT_ALLOWED: Final[int] = 405
JSON_TYPE: Final[bytes] = b"application/json"
CONTENT_TYPE: Final[bytes] = b"content-type"
ACCEPT: Final[bytes] = b"accept"
MODEL: Final[str] = "model"
BOUNDARY: Final[re.Pattern[bytes]] = re.compile(rb'(?i);\s*boundary="?([^";\s]{1,70})"?')
MODEL_FIELD: Final[re.Pattern[bytes]] = re.compile(
    rb'(?im)^content-disposition:\s*form-data\s*;\s*name="?model"?\s*$'
)
REQUEST_ID_HEADER: Final[str] = "x-request-id"

# One service: its name in `node.json`, what it is, and how its user starts it.
ApiService = tuple[str, str, str]
SERVICES: Final[dict[str, ApiService]] = {
    "/v1/embeddings": (
        "embeddings",
        "embedding",
        " `ragon-admin server start` starts it on the node, with the model that"
        " `ragon-admin docs setup` fetches.",
    ),
    "/v1/audio/transcriptions": (
        "transcriptions",
        "speech-to-text",
        " Start it on the node with `ragon-admin voice start`.",
    ),
    SPEECH_PATH: (
        "speech",
        "text-to-speech",
        " `ragon-admin server start` starts it on the node.",
    ),
}
# The API's voices that the node's own text-to-speech model has under a longer name.
VOICES: Final[dict[str, str]] = {
    "alloy": "af_alloy",
    "echo": "am_echo",
    "fable": "bm_fable",
    "nova": "af_nova",
    "onyx": "am_onyx",
}
VOICE: Final[str] = "voice"


class ModelGateApiServices:
    """Answers the three routes for one gate."""

    def __init__(self, gate: Any, route: Any) -> None:  # noqa: ANN401 - the gate and its Claude routes
        """Set up the routes.

        Args:
            gate: The `ModelGateService` that listens.
            route: Its `ModelGateClaudeRoute`, whose rules these routes share.
        """
        self.gate = gate
        self.route = route
        self.speech_slots = asyncio.Semaphore(SPEECH_CONCURRENCY)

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
        call = claude_route.ClaudeCall(reader, writer, *request, *context, keyed=True)
        try:
            await self.serve(call)
            return
        except ClaudeError as error:
            refusal = ServiceError.of_rule(error)
        except ServiceError as error:
            refusal = error
        if call.streaming:
            writer.transport.abort()  # The answer broke off: its client must not take it as whole.
            return
        if not call.body_read:
            await self.route.drain(call)
        extra = self.headers(call)
        if refusal.again is not None:
            extra.append((claude.RETRY_HEADER, "true" if refusal.again else "false"))
        head_only = call.method == claude_route.HEAD
        await self.gate.respond(writer, *refusal.status, refusal.body(), extra, head_only=head_only)

    def headers(self, call: Any) -> list[tuple[str, str]]:  # noqa: ANN401 - a `ClaudeCall`
        """The headers of every answer: its id under both names, what was mapped, the model, CORS."""
        return [(REQUEST_ID_HEADER, call.request_id), *self.route.answer_headers(call)]

    async def serve(self, call: Any) -> None:  # noqa: ANN401 - a `ClaudeCall`
        """Passes a request on and its answer back, or raises why not."""
        await self.route.enter(call)
        if call.method != claude_route.POST:
            status = (HTTP_METHOD_NOT_ALLOWED, "Method Not Allowed")
            raise ServiceError(
                status, (api_error.CALLER, "method_not_supported"), "Method Not Allowed"
            )
        self.route.check_maintenance(call, call.state)
        service = SERVICES[call.path]
        port, model = self.staged(service)
        body = await self.route.body(call)
        kind = dict(call.headers).get(CONTENT_TYPE, JSON_TYPE)
        if model:
            body, mapped = self.with_model(kind, body, model)
            for field in mapped:
                call.notes.map(field)
            call.model = model
        tap = {"key": self.gate.caller_key(), "requests": 1, "carry": b"", "usage": None}
        tap |= self.gate.account_tap()
        try:
            await self.route.while_present(call, self.forward(call, (service, port), body, tap))
        finally:
            self.gate.end_tap(tap)

    def staged(self, service: ApiService) -> tuple[int, str]:
        """The service's port and the name of its one model, or why there is none."""
        node = self.gate.read_json(Path(self.gate.state_dir) / NODE_FILE) or {}
        services = node.get(SETTING)
        found = services.get(service[0]) if isinstance(services, dict) else None
        entry = found if isinstance(found, dict) else {}
        port = entry.get("port")
        if type(port) is not int or not 0 < port <= MOST_PORT:
            status = (api_error.HTTP_UNAVAILABLE, "Service Unavailable")
            sentence = f"This node has no {service[1]} service."
            if isinstance(platform := entry.get("platform"), str):
                sentence = f"Ragon has no {service[1]} service for {platform} nodes yet."
            raise ServiceError(
                status, (api_error.SERVER, api_error.UNAVAILABLE), sentence, again=False
            )
        model = entry.get(MODEL)
        return port, model if isinstance(model, str) else ""

    @classmethod
    def with_model(cls, content_type: bytes, body: bytes, model: str) -> tuple[bytes, list[str]]:
        """A body with the service's own model in place of the one asked for, a vendor's name.

        A form or a JSON object. In an object a voice of the API becomes the model's own of that
        name. A body that is neither goes on as it is, for the service to refuse.

        Returns:
            tuple[bytes, list[str]]: The body, and the fields that were mapped.
        """
        found = BOUNDARY.search(content_type)
        if found is None:
            try:
                asked = json.loads(body)
            except (ValueError, RecursionError):
                return body, []
            if not isinstance(asked, dict):
                return body, []
            asked[MODEL] = model
            voice = asked.get(VOICE)
            if not isinstance(voice, str) or voice not in VOICES:
                return json.dumps(asked).encode(), [MODEL]
            asked[VOICE] = VOICES[voice]
            return json.dumps(asked).encode(), [MODEL, VOICE]
        mark = b"--" + found[1]
        parts = body.split(mark)
        for at, part in enumerate(parts):
            head, blank, _ = part.partition(b"\r\n\r\n")
            if blank and MODEL_FIELD.search(head.replace(b"\r", b"")):
                parts[at] = head + blank + model.encode() + b"\r\n"
        return mark.join(parts), [MODEL]

    # -- the service ---------------------------------------------------------------------------

    async def forward(
        self,
        call: Any,  # noqa: ANN401 - a `ClaudeCall`
        at: tuple[ApiService, int],
        body: bytes,
        tap: dict[str, Any],
    ) -> None:
        """Waits for room for a speech request before connecting to its service."""
        slots = self.speech_slots if call.path == SPEECH_PATH else contextlib.nullcontext()
        async with slots:
            await self._forward(call, at, body, tap)

    async def _forward(
        self,
        call: Any,  # noqa: ANN401 - a `ClaudeCall`
        at: tuple[ApiService, int],
        body: bytes,
        tap: dict[str, Any],
    ) -> None:
        """Sends the request to its service and copies the answer to the client as it arrives."""
        (_, name, start), port = at
        start = start if call.model else ""  # A service of the owner's own has no such command.
        try:
            opened = asyncio.open_connection(HOST, port, limit=HEAD_LIMIT)
            source, sink = await asyncio.wait_for(opened, CONNECT_TIMEOUT_S)
        except (OSError, TimeoutError):
            raise ServiceError(
                (api_error.HTTP_UNAVAILABLE, "Service Unavailable"),
                (api_error.SERVER, api_error.UNAVAILABLE),
                f"This node's {name} service is not running.{start}",
                again=True,
            ) from None
        try:
            head = await asyncio.wait_for(
                self.converse(source, sink, self.head(call, port, len(body)) + body),
                ANSWER_TIMEOUT_S,
            )
            status = self.status(head)
            if status == HTTP_NOT_FOUND and call.model:
                raise ServiceError(
                    (api_error.HTTP_UNAVAILABLE, "Service Unavailable"),
                    (api_error.SERVER, api_error.UNAVAILABLE),
                    f"This node's {name} service does not have its model yet. It is fetched from"
                    " the internet when the service starts.",
                    again=True,
                )
            if status >= HTTP_ERROR:
                raise ServiceError.refused(name, status, await self.refusal(source, head))
            if not HTTP_OK <= status < HTTP_REDIRECT:
                raise ServiceError.broken(name, f"answered with status {status}")
            call.streaming = True
            tap["status"] = status
            rewritten = self.gate.rewrite_head(head)
            call.writer.write(
                claude_route.gate_compat.ModelGateCompat.head_with(rewritten, self.headers(call))
            )
            await self.gate.pipe(source, call.writer, None, tap)
        except TimeoutError:
            raise ServiceError.broken(name, "did not answer in time") from None
        except claude_route.BROKEN:
            raise ServiceError.broken(name, "broke off") from None
        finally:
            sink.close()

    @classmethod
    def head(cls, call: Any, port: int, length: int) -> bytes:  # noqa: ANN401 - a `ClaudeCall`
        """The request's head for the service: nothing of the caller but what the body is."""
        given = dict(call.headers)
        lines = [f"POST {call.path} HTTP/1.1".encode(), f"Host: {HOST}:{port}".encode()]
        lines += [b"Connection: close", b"Content-Length: %d" % length]
        lines.append(b"Content-Type: " + given.get(CONTENT_TYPE, JSON_TYPE))
        lines.append(b"Accept: " + given.get(ACCEPT, b"*/*"))
        return b"\r\n".join(lines) + b"\r\n\r\n"

    @classmethod
    async def converse(
        cls, source: asyncio.StreamReader, sink: asyncio.StreamWriter, request: bytes
    ) -> bytes:
        """Sends the whole request; the head of the answer."""
        sink.write(request)
        # A service may refuse a body before it has read it all, and its answer still counts.
        with contextlib.suppress(ConnectionError):
            await sink.drain()
        return await source.readuntil(b"\r\n\r\n")

    @classmethod
    def status(cls, head: bytes) -> int:
        """The status of an answer's head; 0 when it has none."""
        parts = head.split(b"\r\n", 1)[0].split(b" ", 2)
        return int(parts[1]) if len(parts) > 1 and parts[1].isdigit() else 0

    async def refusal(self, source: asyncio.StreamReader, head: bytes) -> bytes:
        """A refusal's body, as much as is looked at; what came of it when the rest does not."""
        length = re.search(rb"(?im)^content-length:\s*(\d+)\s*$", head.replace(b"\r", b""))
        most = min(int(length[1]), REFUSAL_LIMIT) if length else REFUSAL_LIMIT
        read = b""
        with contextlib.suppress(TimeoutError, OSError):
            while len(read) < most and (
                piece := await asyncio.wait_for(source.read(most - len(read)), CONNECT_TIMEOUT_S)
            ):
                read += piece
        return read
