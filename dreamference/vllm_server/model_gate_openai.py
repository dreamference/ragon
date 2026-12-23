"""What the OpenAI routes ignore or map (specs/DREAMFERENCE_RAGON_CLAUDE_API.md §10.5, CL-57).

Copied beside `model_gate_service.py` into the gate's container (standard library only) and loaded
on the first request that needs it while `[features] openai_api_gaps` is on. A field, message part,
input item or tool the node lacks never refuses the request (C0.7): it is left out of what the
engine reads and named in the answer's `ragon-compat` header.
"""

import asyncio
import importlib
import json
from collections.abc import AsyncGenerator, AsyncIterator, Callable
from typing import Any, Final

try:
    claude = importlib.import_module("dreamference.vllm_server.model_gate_claude")
except ImportError:
    claude = importlib.import_module("model_gate_claude")
Notes = claude.ClaudeNotes

CHAT_PATH: Final[str] = "/v1/chat/completions"
RESPONSES_PATH: Final[str] = "/v1/responses"

# The request fields of the reference that the node does not serve, by route.
SHARED_IGNORED: Final[tuple[str, ...]] = (
    "metadata",
    "moderation",
    "prompt_cache_options",
    "prompt_cache_retention",
    "safety_identifier",
    "service_tier",
    "store",
    "user",
)
IGNORED: Final[dict[str, tuple[str, ...]]] = {
    CHAT_PATH: (
        *SHARED_IGNORED,
        "audio",
        "frequency_penalty",
        "logit_bias",
        "modalities",
        "prediction",
        "verbosity",
        "web_search_options",
    ),
    RESPONSES_PATH: (
        *SHARED_IGNORED,
        "access_programs",
        "background",
        "background_options",
        "context_management",
        "conversation",
        "image",
        "include",
        "max_tool_calls",
        "multi_agent",
        "previous_response_id",
        "prompt",
        "storage_routing",
        "top_logprobs",
        "truncation",
    ),
}
# Fields of an object that is served otherwise.
IGNORED_INSIDE: Final[dict[str, dict[str, tuple[str, ...]]]] = {
    CHAT_PATH: {"stream_options": ("include_obfuscation",)},
    RESPONSES_PATH: {
        "reasoning": ("context", "experimental", "generate_summary", "mode", "summary"),
        "stream_options": ("include_obfuscation",),
        "text": ("verbosity",),
    },
}
# Values that ask for what the node does anyway: the field goes, with nothing to name.
NEUTRAL: Final[dict[str, tuple[Any, ...]]] = {
    "background": (False,),
    "frequency_penalty": (0,),
    "include": ([],),
    "include_obfuscation": (False,),
    "logit_bias": ({},),
    "metadata": ({},),
    "modalities": (["text"],),
    "service_tier": ("auto", "default"),
    "store": (False,),
    "top_logprobs": (0,),
    "truncation": ("disabled",),
    "verbosity": ("medium",),
}
# SGLang serves these two; ragon-serve reads neither.
ENGINE_FIELDS: Final[tuple[str, ...]] = ("frequency_penalty", "logit_bias")
OWN_ENGINE: Final[str] = "ragon-engine"

TOOL_TYPES: Final[dict[str, tuple[str, ...]]] = {
    CHAT_PATH: ("function",),
    RESPONSES_PATH: ("function", "custom"),
}
PART_TYPES: Final[dict[str, tuple[str, ...]]] = {
    CHAT_PATH: ("text", "image_url"),
    RESPONSES_PATH: ("input_text", "output_text", "text", "input_image", "image_url"),
}
ITEM_TYPES: Final[tuple[str, ...]] = (
    "message",
    "function_call",
    "function_call_output",
    "custom_tool_call",
    "custom_tool_call_output",
    "reasoning",
)
CHOICE_WORDS: Final[tuple[str, ...]] = ("auto", "none", "required")
ALLOWED: Final[str] = "allowed_tools"
REQUIRED: Final[str] = "required"
FUNCTION: Final[str] = "function"
MESSAGE: Final[str] = "message"
REFUSAL: Final[str] = "refusal"
INPUT_IMAGE: Final[str] = "input_image"
TOOL_CALLS: Final[str] = "tool_calls"
EVENT_STREAM: Final[bytes] = b"event-stream"
LINE_END: Final[bytes] = b"\n"
HTTP_OK: Final[int] = 200

# The reference's routes that a node does not have: the first part of the path after `/v1/`.
UNSERVED: Final[frozenset[str]] = frozenset(
    (
        "agents",
        "assistants",
        "batches",
        "chatkit",
        "containers",
        "content_provenance_checks",
        "conversations",
        "decisions",
        "evals",
        "files",
        "fine_tuning",
        "images",
        "live",
        "moderations",
        "organization",
        "projects",
        "realtime",
        "safety",
        "skills",
        "threads",
        "uploads",
        "vaults",
        "vector_stores",
        "videos",
        "webhook_endpoints",
        "webhook_event_types",
    )
)

DATA: Final[bytes] = b"data:"
ANSWER_LIMIT: Final[int] = 64 * 1024 * 1024


class OpenaiPlan:
    """What the gate made of one request: the body to send, the notes, how to read the answer."""

    def __init__(self, record: dict[str, Any], path: str, engine: str) -> None:
        """Start a request.

        Args:
            record: The request; changed in place.
            path: Its route.
            engine: Who the engine's model list says owns the model.
        """
        self.record = record
        self.path = path
        self.engine = engine
        self.notes = Notes()
        self.functions = False  # the client speaks `functions`, so its answer must too

    # -- the fields ----------------------------------------------------------------------------

    def rewrite(self) -> None:
        """Leaves out or maps every part of the request the engine does not read as documented."""
        self.drop(self.record, IGNORED[self.path])
        for name, inside in IGNORED_INSIDE[self.path].items():
            if isinstance(self.record.get(name), dict):
                self.drop(self.record[name], inside, f"{name}.")
                if not self.record[name]:
                    del self.record[name]
        if self.path == CHAT_PATH:
            self.map_functions()
            self.messages(self.record.get("messages"), "messages")
        elif isinstance(self.record.get("input"), list):
            self.record["input"] = self.items(self.record["input"])
        self.tools()

    def drop(self, record: dict[str, Any], names: tuple[str, ...], prefix: str = "") -> None:
        """Takes fields out of an object and names those that asked for something."""
        for name in names:
            if name not in record or (name in ENGINE_FIELDS and self.engine != OWN_ENGINE):
                continue
            value = record.pop(name)
            if value is not None and value not in NEUTRAL.get(name, ()):
                self.notes.ignore(prefix + name)

    # -- messages and input items --------------------------------------------------------------

    def messages(self, messages: object, where: str) -> None:
        """Keeps the parts of each message the model can read."""
        for message in messages if isinstance(messages, list) else []:
            if not isinstance(message, dict):
                continue
            if isinstance(message.get("content"), list):
                message["content"] = self.parts(message["content"], where)
            if message.pop("audio", None) is not None:
                self.notes.ignore(f"{where}.audio")
            refusal = message.pop(REFUSAL, None)
            if refusal:
                self.refused(message, refusal, where)

    def refused(self, message: dict[str, Any], refusal: object, where: str) -> None:
        """Puts a message's refusal into its content, after what is there."""
        content = message.get("content")
        if not isinstance(refusal, str) or not isinstance(content or "", (str, list)):
            self.notes.ignore(f"{where}.{REFUSAL}")
            return
        if not content:
            message["content"] = refusal
            return
        self.notes.map(f"{where}.{REFUSAL}")
        if isinstance(content, str):
            message["content"] = f"{content}\n\n{refusal}"
        else:
            content += self.parts([{"type": REFUSAL, REFUSAL: refusal}], where)

    def parts(self, parts: list[Any], where: str) -> list[Any]:
        """The parts of one content list; a refusal is its text."""
        kept = []
        for part in parts:
            kind = part.get("type") if isinstance(part, dict) else None
            if kind == REFUSAL:
                text = "text" if self.path == CHAT_PATH else "output_text"
                kept.append({"type": text, "text": str(part.get("refusal") or "")})
            elif isinstance(kind, str) and kind not in PART_TYPES[self.path]:
                self.notes.ignore(f"{where}.{kind}")
            elif kind == INPUT_IMAGE and not part.get("image_url"):
                self.notes.ignore(f"{where}.input_image.file_id")
            else:
                kept.append(part)
        return kept

    def items(self, items: list[Any]) -> list[Any]:
        """The input items of a Responses request that the node can read."""
        kept = []
        for item in items:
            kind = item.get("type", "message") if isinstance(item, dict) else None
            if isinstance(kind, str) and kind not in ITEM_TYPES:
                self.notes.ignore(f"input.{kind}")
                continue
            if kind == MESSAGE:
                self.messages([item], "input")
            elif isinstance(kind, str) and isinstance(item.get("output"), list):
                item["output"] = self.parts(item["output"], "input")
            kept.append(item)
        return kept

    # -- tools ---------------------------------------------------------------------------------

    def tools(self) -> None:
        """Offers the tools the client runs itself, and maps the choice among them."""
        choice = self.record.get("tool_choice")
        offered = self.record.get("tools")
        if isinstance(offered, list):
            kept = []
            for tool in offered:
                kind = tool.get("type") if isinstance(tool, dict) else None
                if isinstance(kind, str) and kind not in TOOL_TYPES[self.path]:
                    self.notes.ignore(f"tools.{kind}")
                else:
                    kept.append(tool)
            if isinstance(choice, dict) and choice.get("type") == ALLOWED:
                kept, choice = self.allowed(kept, choice)
            self.record["tools"] = kept
        names = [self.name_of(tool) for tool in self.record.get("tools") or []]
        if isinstance(choice, dict):
            kind = choice.get("type")
            if kind not in TOOL_TYPES[self.path] or self.name_of(choice) not in names:
                self.notes.ignore(f"tool_choice.{kind}")
                choice = None
        elif choice == REQUIRED and not names:
            self.notes.ignore("tool_choice")
            choice = None
        if choice is None:
            self.record.pop("tool_choice", None)
        else:
            self.record["tool_choice"] = choice
        if not names and isinstance(offered, list):
            del self.record["tools"]

    def allowed(self, tools: list[Any], choice: dict[str, Any]) -> tuple[list[Any], str]:
        """`allowed_tools`: only those tools are offered, and its mode is the choice."""
        inner = choice.get(ALLOWED)
        rule = inner if isinstance(inner, dict) else choice
        listed = rule.get("tools")
        names = [self.name_of(tool) for tool in listed] if isinstance(listed, list) else []
        self.notes.map(f"tool_choice.{ALLOWED}")
        mode = rule.get("mode")
        return [tool for tool in tools if self.name_of(tool) in names], (
            mode if mode in CHOICE_WORDS else "auto"
        )

    @classmethod
    def name_of(cls, tool: object) -> object:
        """A tool's name, in the chat form or in the Responses form."""
        if not isinstance(tool, dict):
            return None
        inner = tool.get("function")
        return inner.get("name") if isinstance(inner, dict) else tool.get("name")

    def map_functions(self) -> None:
        """The older `functions` and `function_call` fields and messages, as tools."""
        functions = self.record.pop("functions", None)
        choice = self.record.pop("function_call", None)
        if isinstance(functions, list) and functions and not self.record.get("tools"):
            self.functions = True
            self.record["tools"] = [{"type": "function", "function": each} for each in functions]
            self.record["parallel_tool_calls"] = False  # an answer has room for one call
            self.notes.map("functions")
            if isinstance(choice, dict):
                self.record["tool_choice"] = {"type": "function", "function": choice}
                self.notes.map("function_call")
            elif isinstance(choice, str):
                self.record["tool_choice"] = choice
                self.notes.map("function_call")
        elif functions or choice is not None:
            self.notes.ignore("functions" if functions else "function_call")
        messages = self.record.get("messages")
        count = 0
        for message in messages if isinstance(messages, list) else []:
            if not isinstance(message, dict):
                continue
            call = message.pop("function_call", None)
            if isinstance(call, dict):
                count += 1
                message["tool_calls"] = [
                    {"id": f"call_{count}", "type": "function", "function": call}
                ]
                self.notes.map("messages.function_call")
            elif message.get("role") == FUNCTION:
                message.pop("name", None)
                message.update(role="tool", tool_call_id=f"call_{count}")
                self.notes.map("messages.function")


class OpenaiFunctionAnswer:
    """The engine's answer to a client that sent `functions`: its one tool call as `function_call`.

    Stands in for the engine's stream reader. The body it gives ends with the connection, since its
    length is no longer the engine's.
    """

    def __init__(
        self,
        source: asyncio.StreamReader,
        pieces: Callable[[asyncio.StreamReader, list[tuple[bytes, bytes]]], AsyncIterator[bytes]],
    ) -> None:
        """Wrap the engine's answer.

        Args:
            source: The engine's stream.
            pieces: Reads a body however it is delimited, from the stream and its headers.
        """
        self.source = source
        self.pieces = pieces
        self.body: AsyncGenerator[bytes, None] | None = None

    async def readuntil(self, separator: bytes) -> bytes:
        """The answer's head, without the lines that delimit the engine's own body."""
        head = await self.source.readuntil(separator)
        lines = head.split(b"\r\n")
        pairs = [
            (name.strip().lower(), value.strip())
            for name, _, value in (line.partition(b":") for line in lines[1:] if line)
        ]
        if int(lines[0].split(b" ", 2)[1]) < HTTP_OK:
            return head
        stream = EVENT_STREAM in dict(pairs).get(b"content-type", b"")
        self.body = self.rewritten(self.pieces(self.source, pairs), stream)
        framing = (b"content-length", b"transfer-encoding")
        kept = [line for line in lines if line.partition(b":")[0].strip().lower() not in framing]
        return b"\r\n".join([*(line for line in kept if line), b"", b""])

    async def read(self, _size: int = -1) -> bytes:
        """The next part of the body; empty at its end."""
        return b"" if self.body is None else await anext(self.body, b"")

    @classmethod
    async def rewritten(
        cls, pieces: AsyncIterator[bytes], stream: bool
    ) -> AsyncGenerator[bytes, None]:
        """The body with its calls renamed: each line of a stream as it is whole, else all at once."""
        held = bytearray()
        async for piece in pieces:
            held += piece
            if len(held) > ANSWER_LIMIT:
                raise ValueError("the engine's answer is too large")
            if stream and LINE_END in piece:
                whole, _, rest = bytes(held).rpartition(b"\n")
                yield b"".join(cls.line(line) + b"\n" for line in whole.split(b"\n"))
                held = bytearray(rest)
        if held:
            yield cls.line(bytes(held)) if stream else cls.renamed(bytes(held))

    @classmethod
    def line(cls, line: bytes) -> bytes:
        """One line of a stream."""
        if not line.startswith(DATA) or TOOL_CALLS.encode() not in line:
            return line
        return b"data: " + cls.renamed(line[len(DATA) :].strip())

    @classmethod
    def renamed(cls, data: bytes) -> bytes:
        """An answer or a chunk of one; unchanged when it cannot be read or holds no call."""
        try:
            answer = json.loads(data)
        except ValueError:
            return data
        choices = answer.get("choices") if isinstance(answer, dict) else None
        for choice in choices if isinstance(choices, list) else []:
            holder: dict[str, Any] = choice.get("message") or choice.get("delta") or {}
            for call in (holder.pop("tool_calls", None) or [])[:1]:
                given = call.get("function") or {}
                holder["function_call"] = {k: v for k, v in given.items() if v is not None}
            if choice.get("finish_reason") == TOOL_CALLS:
                choice["finish_reason"] = "function_call"
        return json.dumps(answer).encode("utf-8")


class ModelGateOpenai:
    """The OpenAI routes' gaps; classmethods only."""

    @classmethod
    def owner(cls, listed: object) -> str:
        """Who the engine's model list says owns its first model (`ragon-engine`, `sglang`)."""
        entries = listed.get("data") if isinstance(listed, dict) else None
        first = entries[0] if isinstance(entries, list) and entries else None
        return str(first.get("owned_by") or "") if isinstance(first, dict) else ""

    @classmethod
    def plan(cls, path: str, body: bytes, listed: object) -> OpenaiPlan | None:
        """Reads a request and rewrites it; None for one that is not a JSON object.

        Args:
            path: The request's path.
            body: Its body.
            listed: The engine's model list, None when it did not answer.

        Returns:
            OpenaiPlan | None: The request with what was left out or mapped noted.
        """
        route = path.split("?", 1)[0]
        if route not in IGNORED:
            return None
        try:
            record = json.loads(body)
        except (ValueError, RecursionError):
            return None
        if not isinstance(record, dict):
            return None
        plan = OpenaiPlan(record, route, cls.owner(listed))
        plan.rewrite()
        return plan

    @classmethod
    def unserved(cls, path: str) -> bool:
        """Whether a path is one of the reference's routes that a node does not have."""
        route = path.split("?", 1)[0].rstrip("/")
        first = route.removeprefix("/v1/").split("/", 1)[0]
        return first in UNSERVED or route.startswith((f"{RESPONSES_PATH}/", f"{CHAT_PATH}/"))
