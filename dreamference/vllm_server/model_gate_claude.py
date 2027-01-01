"""Claude's Messages API on the model gate (specs/DREAMFERENCE_RAGON_CLAUDE_API.md §2, §3).

Copied beside `model_gate_service.py` into the gate's container and loaded by it only while
`[features] claude_api` is on, so it uses the standard library only. Everything here is a pure
function of its arguments; the gate does the reading, the sign-in and the call to the engine:

- a Messages request becomes a `/v1/chat/completions` request (`to_chat`), what the node cannot do
  being left out and named in the `ragon-compat` header (`ClaudeNotes`);
- the engine's answer becomes a message (`message`), its error an error of the API (`engine_error`);
- the model list and one model in the API's shape (`model_page`, `model_info`).
"""

import importlib
import json
import re
import secrets
import time
from collections.abc import Iterable, Iterator
from typing import Any, Final

try:
    client_tools = importlib.import_module("dreamference.vllm_server.model_gate_claude_tools")
    server_tools = importlib.import_module("dreamference.vllm_server.model_gate_claude_web")
except ImportError:
    client_tools = importlib.import_module("model_gate_claude_tools")
    server_tools = importlib.import_module("model_gate_claude_web")
ClaudeTools = client_tools.ModelGateClaudeTools
ClaudeWeb = server_tools.ModelGateClaudeWeb

MESSAGES_PATH: Final[str] = "/v1/messages"
COUNT_PATH: Final[str] = "/v1/messages/count_tokens"
MODELS_PATH: Final[str] = "/v1/models"
API_ROOT: Final[str] = "/v1/"
CLOUD_ROOT: Final[str] = "/anthropic/v1/"  # where some clouds have the API
# The first part of the paths the API has and this node does not serve (§12).
OTHER_ROUTES: Final[frozenset[str]] = frozenset(
    {
        "agents",
        "complete",
        "compliance",
        "deployment_runs",
        "deployments",
        "dreams",
        "environments",
        "files",
        "memory_stores",
        "organizations",
        "sessions",
        "skills",
        "tunnels",
        "user_profiles",
        "vaults",
    }
)
READ_METHODS: Final[tuple[str, ...]] = ("GET", "HEAD")
VERSION_HEADER: Final[bytes] = b"anthropic-version"
KEY_HEADER: Final[bytes] = b"x-api-key"
VERSION_2023: Final[str] = "2023-06-01"
VERSION_2026: Final[str] = "2026-10-21"
VERSIONS: Final[tuple[str, ...]] = (VERSION_2023, VERSION_2026)
# The API's own limit on a request's body.
BODY_LIMIT: Final[int] = 32 << 20
# How long a client waits before it asks again while the engine starts.
RETRY_AFTER_S: Final[str] = "30"

INVALID: Final[str] = "invalid_request_error"
AUTHENTICATION: Final[str] = "authentication_error"
PERMISSION: Final[str] = "permission_error"
NOT_FOUND: Final[str] = "not_found_error"
TOO_LARGE: Final[str] = "request_too_large"
RATE_LIMIT: Final[str] = "rate_limit_error"
TIMEOUT: Final[str] = "timeout_error"
API: Final[str] = "api_error"
OVERLOADED: Final[str] = "overloaded_error"
# Each error type's HTTP status (CL-29).
STATUS: Final[dict[str, int]] = {
    INVALID: 400,
    AUTHENTICATION: 401,
    PERMISSION: 403,
    NOT_FOUND: 404,
    TOO_LARGE: 413,
    RATE_LIMIT: 429,
    API: 500,
    TIMEOUT: 504,
    OVERLOADED: 529,
}

# The errors that pass by themselves, so the client may ask again.
PASSING: Final[tuple[str, ...]] = (RATE_LIMIT, API, TIMEOUT, OVERLOADED)

# The model names a Claude client sends that are no name of this node (CL-15).
CLAUDE_PREFIX: Final[str] = "claude-"
CLAUDE_SHORT_NAMES: Final[tuple[str, ...]] = ("fable", "haiku", "mythos", "opus", "sonnet")

# The suffix a Claude client puts on a name to ask for the longer context.
LONG_CONTEXT: Final[str] = "[1m]"
ADAPTER_MARKS: Final[str] = "+:"
# Who ragon-serve's model list says owns its model. A build without the token count route reads no
# `continue_final_message` either: a trailing assistant turn reaches its model as a user message.
RAGON_SERVE_OWNER: Final[str] = "ragon-engine"
PREFILL: Final[str] = "prefill"

ROLE_USER: Final[str] = "user"
ROLE_ASSISTANT: Final[str] = "assistant"
ROLE_SYSTEM: Final[str] = "system"
ROLES: Final[tuple[str, ...]] = (ROLE_USER, ROLE_ASSISTANT, ROLE_SYSTEM)
TEXT: Final[str] = "text"
IMAGE: Final[str] = "image"
DOCUMENT: Final[str] = "document"
SEARCH_RESULT: Final[str] = "search_result"
TOOL_USE: Final[str] = "tool_use"
TOOL_RESULT: Final[str] = "tool_result"
THINKING: Final[str] = "thinking"
CACHE_CONTROL: Final[str] = "cache_control"
CITATIONS: Final[str] = "citations"
CONTENT: Final[str] = "content"
TOP_K: Final[str] = "top_k"
SCHEMA_OBJECT: Final[str] = "object"
# Fields of a tool with no effect here: the node has no cache breakpoints, runs no code that could
# call a tool, offers every tool from the start and streams an input as the engine writes it.
IDLE_TOOL_FIELDS: Final[tuple[str, ...]] = (
    CACHE_CONTROL,
    "allowed_callers",
    "defer_loading",
    "eager_input_streaming",
    "max_characters",
)
# Fields without effect of a tool call, of its result and of a system message in the conversation.
IDLE_CALL_FIELDS: Final[tuple[str, ...]] = (CACHE_CONTROL, "caller", "toolset_name")
IDLE_RESULT_FIELDS: Final[tuple[str, ...]] = (CACHE_CONTROL, "status", "toolset_name")
IDLE_SYSTEM_FIELDS: Final[tuple[str, ...]] = ("output_config",)
# How long a system message in the conversation counts: always, or until the user speaks again.
CLEAR_AT: Final[str] = "clear_at"
NEXT_USER_MESSAGE: Final[str] = "next_user_message"
# Blocks of such a message that change the tools; the node offers the request's own throughout.
TOOL_CHANGES: Final[tuple[str, ...]] = ("tool_addition", "tool_removal")
CLEAR_TIMES: Final[tuple[str, ...]] = ("never", NEXT_USER_MESSAGE)
INPUT_EXAMPLES: Final[str] = "input_examples"
CUSTOM_TOOL: Final[str] = "custom"
BASE64: Final[str] = "base64"
JSON_SCHEMA: Final[str] = "json_schema"
PDF_TYPE: Final[str] = "application/pdf"
# What the engine reads. A GIF is refused once the engine is known to take images.
IMAGE_TYPES: Final[tuple[str, ...]] = ("image/jpeg", "image/png", "image/webp")
GIF_TYPE: Final[str] = "image/gif"
IMAGE_URL: Final[str] = "image_url"
BY_FILE: Final[str] = "file"
BY_URL: Final[str] = "url"
WEB: Final[tuple[str, ...]] = ("http://", "https://")
# A piece of a turn on its way to the engine: text, or an image as the engine's own content part.
Part = str | dict[str, Any]
UNREAD_DOCUMENT: Final[str] = "[This document could not be read on this node.]"

# The request's fields the adapter reads. Any other is ignored and named (C0.7).
READ_FIELDS: Final[frozenset[str]] = frozenset(
    {
        "max_tokens",
        "messages",
        "model",
        "output_config",
        "stop_sequences",
        "stream",
        "system",
        "temperature",
        "thinking",
        "tool_choice",
        "tools",
        "top_k",
        "top_p",
    }
)
SAMPLING: Final[dict[str, tuple[float, float]]] = {
    "temperature": (0.0, 1.0),
    "top_p": (0.0, 1.0),
    "top_k": (0.0, float("inf")),
}
FORMAT: Final[str] = "format"
EFFORT: Final[str] = "effort"
TOOL_NAME: Final[re.Pattern[str]] = re.compile(r"[a-zA-Z0-9_-]{1,128}")
GO_ON: Final[str] = "continue_final_message"
CHOICE_TOOL: Final[str] = "tool"
NO_TOOL: Final[str] = "none"
CHOICES: Final[dict[str, str]] = {"auto": "auto", "any": "required", "none": NO_TOOL}

# Why a message ends (CL-12).
END_TURN: Final[str] = "end_turn"
MAX_TOKENS: Final[str] = "max_tokens"
WINDOW_FULL: Final[str] = "model_context_window_exceeded"
PAUSE_TURN: Final[str] = "pause_turn"
TOO_LONG: Final[str] = "prompt is too long"
UNREADABLE_CALL: Final[str] = "The model made a tool call the node cannot read."
FINISH_LENGTH: Final[str] = "length"
FINISH_STOP: Final[str] = "stop"
# The engine dropped a tool call that the model did not finish.
FINISH_BROKEN_CALL: Final[str] = "malformed_tool_call"
# The engines' sentences for a prompt that does not fit: the window, then the prompt's tokens.
OVERFLOW_WINDOW_FIRST: Final[re.Pattern[str]] = re.compile(
    r"maximum context length is (\d+) tokens\..*?(\d+) input tokens", re.DOTALL
)
OVERFLOW_PROMPT_FIRST: Final[re.Pattern[str]] = re.compile(
    r"input \((\d+) tokens\) is longer than the model's context length \((\d+) tokens\)"
)
OVERFLOW_TOTAL: Final[re.Pattern[str]] = re.compile(
    r"maximum context length of (\d+) tokens.*?: (\d+) tokens from the input messages "
    r"and \d+ tokens for the completion",
    re.DOTALL,
)

# An engine that gave no answer, or whose server says it is not up.
NOT_UP: Final[tuple[int, ...]] = (0, 502, 503)
# What the cluster's door says itself (`group_endpoint/errors.py`), in words meant for the client.
DOOR_CODES: Final[tuple[str, ...]] = ("server_overloaded", "user_sessions_busy", "server_held")
DOOR_TOO_LONG: Final[str] = "context_length_exceeded"
# The API's error for an engine's status, and its words when the engine has none or is not quoted.
OTHER_REFUSALS: Final[dict[int, tuple[str, str]]] = {
    404: (NOT_FOUND, "The model is not served."),
    408: (TIMEOUT, "The model server did not answer in time."),
    429: (RATE_LIMIT, "The model server has too many requests."),
    504: (TIMEOUT, "The model server did not answer in time."),
}

COMPAT_HEADER: Final[str] = "ragon-compat"
SERVED_MODEL_HEADER: Final[str] = "ragon-served-model"
REQUEST_ID_HEADER: Final[str] = "request-id"
RETRY_HEADER: Final[str] = "x-should-retry"
# A name taken from the request is put in an answer header only when it is one of these.
COMPAT_NAME: Final[re.Pattern[str]] = re.compile(r"[A-Za-z0-9_.-]{1,64}")
COMPAT_OTHER: Final[str] = "other"
COMPAT_MOST: Final[int] = 40

DEFAULT_PAGE: Final[int] = 20
LARGEST_PAGE: Final[int] = 1000
LIFECYCLES: Final[tuple[str, ...]] = ("active", "deprecated", "retired")
EPOCH: Final[str] = "1970-01-01T00:00:00Z"


class ClaudeError(Exception):
    """A request the API refuses, with the error's type and sentence."""

    def __init__(self, kind: str, message: str) -> None:
        """Set up the error.

        Args:
            kind: The API's error type, a key of `STATUS`.
            message: What the person reads.
        """
        super().__init__(message)
        self.kind = kind
        self.message = message


class ClaudeNotes:
    """What of a request was ignored or mapped, for the `ragon-compat` header (C0.7)."""

    def __init__(self) -> None:
        """Start with nothing noted."""
        self.names: dict[str, list[str]] = {"ignored": [], "mapped": []}

    def ignore(self, name: str) -> None:
        """Notes a field, block, tool or beta name that has no effect on the answer."""
        self.add("ignored", name)

    def map(self, name: str) -> None:
        """Notes a name that has its effect through a mapping."""
        self.add("mapped", name)

    def add(self, verb: str, name: str) -> None:
        """Keeps a name once; one unfit for a header, or past the limit, counts as `other`."""
        kept = self.names[verb]
        if COMPAT_NAME.fullmatch(name) is None or len(kept) >= COMPAT_MOST:
            name = COMPAT_OTHER
        if name not in kept:
            kept.append(name)

    def header(self) -> list[tuple[str, str]]:
        """The `ragon-compat` header; none when nothing was ignored or mapped."""
        parts = [f"{verb}={','.join(names)}" for verb, names in self.names.items() if names]
        return [(COMPAT_HEADER, "; ".join(parts))] if parts else []


class ModelGateClaude:
    """The Messages adapter; classmethods only."""

    # -- which requests ------------------------------------------------------------------------

    @classmethod
    def applies(cls, method: str, path: str, headers: list[tuple[bytes, bytes]]) -> bool:
        """Whether a request is a Claude client's: a Messages route, or its model list (CL-17).

        So is any other route of the API, asked for with its version header (§12): it is refused in
        the API's shape. Without that header it is another client's.
        """
        if path == MESSAGES_PATH or path.startswith(MESSAGES_PATH + "/"):
            return True
        first = path.removeprefix(API_ROOT).partition("/")[0]
        if first in OTHER_ROUTES or path.startswith(CLOUD_ROOT):
            return any(name == VERSION_HEADER for name, _ in headers)
        return (
            method in READ_METHODS
            and (path == MODELS_PATH or path.startswith(MODELS_PATH + "/"))
            and any(name in (VERSION_HEADER, KEY_HEADER) for name, _ in headers)
        )

    @classmethod
    def version(cls, headers: list[tuple[bytes, bytes]]) -> str:
        """The API version asked for; a missing header is read as `2023-06-01` (§7.1)."""
        version = dict(headers).get(VERSION_HEADER, b"").decode("latin-1").strip()
        if version and version not in VERSIONS:
            raise ClaudeError(INVALID, "anthropic-version: this version is not a known one")
        return version or VERSION_2023

    @classmethod
    def request_id(cls) -> str:
        """A new request id."""
        return f"req_{secrets.token_hex(12)}"

    @classmethod
    def error_body(cls, error: ClaudeError, request_id: str) -> dict[str, Any]:
        """An error's body in the API's shape (CL-29)."""
        return {
            "type": "error",
            "error": {"type": error.kind, "message": error.message},
            "request_id": request_id,
        }

    # -- the request ---------------------------------------------------------------------------

    @classmethod
    def read(cls, body: bytes) -> dict[str, Any]:
        """The request's JSON object."""
        try:
            record = json.loads(body)
        except (ValueError, RecursionError):
            raise ClaudeError(INVALID, "The request body is not valid JSON.") from None
        if not isinstance(record, dict):
            raise ClaudeError(INVALID, "The request body must be a JSON object.")
        return record

    @classmethod
    def pdf_sources(cls, record: dict[str, Any]) -> list[dict[str, Any]]:
        """The base64 PDF sources anywhere in a request, for the gate to turn into text (CL-49)."""
        found = []
        pending: list[Any] = [record.get("messages")]
        while pending:
            item = pending.pop()
            if isinstance(item, list):
                pending.extend(reversed(item))
                continue
            if not isinstance(item, dict):
                continue
            pending.append(item.get("content"))
            source = item.get("source")
            if item.get("type") != DOCUMENT or not isinstance(source, dict):
                continue
            pending.append(source.get("content"))
            if source.get("type") == BASE64 and source.get("media_type") == PDF_TYPE:
                found.append(source)
        return found

    @classmethod
    def is_ragon_serve(cls, listed: object) -> bool:
        """Whether the engine with this model list is ragon-serve."""
        rows = listed.get("data") if isinstance(listed, dict) else None
        return any(
            isinstance(row, dict) and row.get("owned_by") == RAGON_SERVE_OWNER for row in rows or ()
        )

    @classmethod
    def to_chat(
        cls,
        record: dict[str, Any],
        version: str,
        served: dict[str, str],
        notes: ClaudeNotes,
        *,
        continues: bool = True,
    ) -> dict[str, Any]:
        """The engine's chat request for a Messages request.

        Args:
            record: The request, its PDF sources already turned into text sources.
            version: The API version it is validated under.
            served: The served id each name of the node stands for, the default model first.
            notes: Takes what is ignored or mapped.
            continues: Whether the engine continues a trailing assistant turn.

        Returns:
            dict[str, Any]: The body for `/v1/chat/completions`.

        Raises:
            ClaudeError: For a request the API refuses.
        """
        for name in record:
            if name not in READ_FIELDS:
                notes.ignore(name)
        stream = record.get("stream")
        if stream is not None and not isinstance(stream, bool):
            raise ClaudeError(INVALID, "stream: Input should be a valid boolean")
        chat: dict[str, Any] = {
            "model": cls.model(record, served, notes),
            "max_tokens": cls.max_tokens(record),
            "messages": cls.system(record.get("system"), notes)
            + cls.turns(record.get("messages"), version, notes),
            "stream": bool(stream),
        }
        if stream:
            chat["stream_options"] = {"include_usage": True}
            chat["tool_stream"] = True  # A call's input as it is written (CL-8).
        if chat["messages"][-1]["role"] == ROLE_ASSISTANT:
            # The API continues a trailing assistant turn; an engine without the switch starts a new one.
            chat[GO_ON] = True
            notes.add("mapped" if continues else "ignored", PREFILL)
        chat |= cls.sampling(record, version)
        chat |= cls.output_format(record.get("output_config"), notes)
        return chat | cls.tools(record, notes)

    @classmethod
    def model(cls, record: dict[str, Any], served: dict[str, str], notes: ClaudeNotes) -> str:
        """The served id for the model asked for (§3.4)."""
        name = record.get("model")
        if not isinstance(name, str) or not name:
            raise ClaudeError(INVALID, "model: Field required")
        target = cls.served_model(name, served)
        if target is None:
            raise ClaudeError(NOT_FOUND, f"model: {name}")
        if target != name:
            notes.map("model")
        return target

    @classmethod
    def served_model(cls, name: str, served: dict[str, str]) -> str | None:
        """The served id a name stands for (§3.4); None for an unknown name.

        A name with an adapter's separator goes on as it is: the adapter rules decide on it. It is
        also said in an answer header, so one a header cannot carry is no name of this node.
        """
        if name in served:
            return served[name]
        plain = name.removesuffix(LONG_CONTEXT)
        if served and (plain.startswith(CLAUDE_PREFIX) or plain in CLAUDE_SHORT_NAMES):
            return next(iter(served.values()))
        fits = name.isascii() and name.isprintable()
        return name if fits and any(mark in name for mark in ADAPTER_MARKS) else None

    @classmethod
    def max_tokens(cls, record: dict[str, Any]) -> int:
        """The required output limit."""
        value = record.get("max_tokens")
        if value is None:
            raise ClaudeError(INVALID, "max_tokens: Field required")
        if type(value) is not int:
            raise ClaudeError(INVALID, "max_tokens: Input should be a valid integer")
        if value < 1:
            raise ClaudeError(INVALID, "max_tokens: Input should be greater than or equal to 1")
        return value

    @classmethod
    def sampling(cls, record: dict[str, Any], version: str) -> dict[str, Any]:
        """The sampling fields and stop sequences, checked under the version (§7.1)."""
        out: dict[str, Any] = {}
        for name, (low, high) in SAMPLING.items():
            value = record.get(name)
            if value is None:
                continue
            if version == VERSION_2026:
                raise ClaudeError(INVALID, f"{name}: not supported in version {VERSION_2026}")
            kinds = (int,) if name == TOP_K else (int, float)
            if type(value) not in kinds or not low <= value <= high:
                raise ClaudeError(INVALID, f"{name}: Input should be a number in the valid range")
            out[name] = value
        stops = record.get("stop_sequences")
        if stops is None:
            return out
        if not isinstance(stops, list) or not all(isinstance(stop, str) for stop in stops):
            raise ClaudeError(INVALID, "stop_sequences: Input should be a list of strings")
        if not all(stop.strip() for stop in stops):
            raise ClaudeError(
                INVALID, "stop_sequences: each stop sequence must contain non-whitespace"
            )
        return out | ({"stop": stops, "return_matched_stop": True} if stops else {})

    @classmethod
    def output_format(cls, config: object, notes: ClaudeNotes) -> dict[str, Any]:
        """The engine's structured output for `output_config.format`; its other fields are named."""
        if config is None:
            return {}
        if not isinstance(config, dict):
            raise ClaudeError(INVALID, "output_config: Input should be an object")
        for name in config:
            if name not in (FORMAT, EFFORT):
                notes.ignore(f"output_config.{name}")
        wanted = config.get(FORMAT)
        if wanted is None:
            return {}
        if (
            not isinstance(wanted, dict)
            or wanted.get("type") != JSON_SCHEMA
            or not isinstance(wanted.get("schema"), dict)
        ):
            raise ClaudeError(INVALID, "output_config.format: expected a json_schema with a schema")
        notes.map("output_config.format")
        schema = {"name": "output", "schema": wanted["schema"], "strict": True}
        return {"response_format": {"type": JSON_SCHEMA, JSON_SCHEMA: schema}}

    # -- tools ---------------------------------------------------------------------------------

    @classmethod
    def tools(cls, record: dict[str, Any], notes: ClaudeNotes) -> dict[str, Any]:
        """The client's own tools as functions, and the choice among them (CL-22 to CL-24)."""
        tools = record.get("tools")
        choice = record.get("tool_choice")
        if tools is not None and not isinstance(tools, list):
            raise ClaudeError(INVALID, "tools: Input should be a valid list")
        if not tools:
            if choice is not None:
                raise ClaudeError(
                    INVALID, "tool_choice: may only be specified while providing tools"
                )
            return {}
        offered = [cls.offered(index, tool, notes) for index, tool in enumerate(tools)]
        functions = [entry for entry in offered if entry is not None]
        names = [entry["function"]["name"] for entry in functions]
        if len(set(names)) != len(names):
            raise ClaudeError(INVALID, "tools: Tool names must be unique.")
        chosen = cls.tool_choice(choice, names)
        return {"tools": functions, **chosen} if functions else {}

    @classmethod
    def offered(cls, index: int, tool: object, notes: ClaudeNotes) -> dict[str, Any] | None:
        """One tool as the engine's function; None for a type the node does not have."""
        if not isinstance(tool, dict):
            raise ClaudeError(INVALID, f"tools.{index}: Input should be an object")
        for name in IDLE_TOOL_FIELDS:
            if tool.get(name) is not None:
                notes.ignore(name)
        kind = tool.get("type")
        if kind in (None, CUSTOM_TOOL):
            return cls.function(index, tool, notes)
        if ClaudeWeb.name(kind) is not None:
            notes.map(str(kind))
            for name in ClaudeWeb.without_effect(tool):
                notes.ignore(name)
            description, schema = ClaudeWeb.definition(tool)
            tool = {**tool, "description": description, "input_schema": schema}
            return cls.function(index, tool, notes)
        if ClaudeTools.name(kind) is None:
            notes.ignore(str(kind))
            return None
        notes.map(str(kind))
        return cls.function(index, cls.client_tool(index, tool), notes)

    @classmethod
    def client_tool(cls, index: int, tool: dict[str, Any]) -> dict[str, Any]:
        """A tool type the API defines, with the description and schema it stands for (§5.2)."""
        name = ClaudeTools.name(tool["type"])
        if tool.get("name") != name:
            raise ClaudeError(
                INVALID, f"tools.{index}.{tool['type']}.name: Input should be '{name}'"
            )
        description, schema = ClaudeTools.definition(tool)
        return {**tool, "description": description, "input_schema": schema}

    @classmethod
    def function(cls, index: int, tool: dict[str, Any], notes: ClaudeNotes) -> dict[str, Any]:
        """One tool definition as the engine's function, its schema unchanged."""
        name = tool.get("name")
        if not isinstance(name, str) or TOOL_NAME.fullmatch(name) is None:
            raise ClaudeError(
                INVALID, f"tools.{index}.name: String should match pattern '{TOOL_NAME.pattern}'"
            )
        schema = tool.get("input_schema")
        if not isinstance(schema, dict) or schema.get("type") != SCHEMA_OBJECT:
            raise ClaudeError(
                INVALID, f"tools.{index}.input_schema: expected a JSON schema of type object"
            )
        function: dict[str, Any] = {"name": name, "parameters": schema}
        description = tool.get("description")
        described = [description] if isinstance(description, str) else []
        examples = tool.get(INPUT_EXAMPLES)
        if isinstance(examples, list) and examples:
            notes.map(INPUT_EXAMPLES)
            shown = "\n".join(json.dumps(example, ensure_ascii=False) for example in examples)
            described.append(f"Examples of its input:\n{shown}")
        if described:
            function["description"] = "\n\n".join(described)
        if isinstance(tool.get("strict"), bool):
            function["strict"] = tool["strict"]
        return {"type": "function", "function": function}

    @classmethod
    def tool_choice(cls, choice: object, names: list[str]) -> dict[str, Any]:
        """The engine's `tool_choice` and `parallel_tool_calls` (CL-23, CL-24)."""
        if choice is None:
            return {"tool_choice": "auto", "parallel_tool_calls": True}
        if not isinstance(choice, dict):
            raise ClaudeError(INVALID, "tool_choice: Input should be an object")
        kind = choice.get("type")
        parallel = {"parallel_tool_calls": choice.get("disable_parallel_tool_use") is not True}
        if kind == CHOICE_TOOL:
            name = choice.get("name")
            if name not in names:
                raise ClaudeError(INVALID, "tool_choice.name: no tool of this name is provided")
            return {"tool_choice": {"type": "function", "function": {"name": name}}, **parallel}
        if not isinstance(kind, str) or kind not in CHOICES:
            raise ClaudeError(INVALID, "tool_choice.type: expected auto, any, tool or none")
        return {"tool_choice": CHOICES[kind], **parallel}

    # -- messages ------------------------------------------------------------------------------

    @classmethod
    def system(cls, system: object, notes: ClaudeNotes) -> list[dict[str, Any]]:
        """The system prompt as the first message: a string, or text blocks joined by blank lines."""
        if system is None:
            return []
        if isinstance(system, list) and any(
            not isinstance(block, dict) or block.get("type") != TEXT for block in system
        ):
            raise ClaudeError(INVALID, "system: expected a string or text blocks")
        content = cls.content(cls.parts(cls.blocks(system, "system"), "system", notes))
        return [{"role": ROLE_SYSTEM, "content": content}] if content else []

    @classmethod
    def blocks(cls, content: object, where: str) -> list[dict[str, Any]]:
        """A content value as blocks: a string is one text block."""
        if isinstance(content, str):
            return [{"type": TEXT, "text": content}] if content else []
        if not isinstance(content, list):
            raise ClaudeError(INVALID, f"{where}: expected a string or a list of blocks")
        for index, block in enumerate(content):
            if not isinstance(block, dict) or not isinstance(block.get("type"), str):
                raise ClaudeError(INVALID, f"{where}.{index}.type: Field required")
        return content

    @classmethod
    def turns(cls, messages: object, version: str, notes: ClaudeNotes) -> list[dict[str, Any]]:
        """The conversation as the engine's messages (CL-6)."""
        if messages is None:
            raise ClaudeError(INVALID, "messages: Field required")
        if not isinstance(messages, list) or not messages:
            raise ClaudeError(INVALID, "messages: at least one message is required")
        merged = cls.merged(messages, notes)
        out: list[dict[str, Any]] = []
        calls: list[str] = []
        for role, blocks, where in merged:
            if role == ROLE_USER:
                cls.check_user(blocks, where, version)
                out += cls.user_turn(blocks, where, calls, notes)
                calls = []
                continue
            if role == ROLE_SYSTEM:
                out += cls.system(cls.without_tool_changes(blocks, notes), notes)
                continue
            cls.check_answered(calls, [], where)
            out += cls.assistant_turn(blocks, where, version, notes)
            calls = [block["id"] for block in blocks if block["type"] == TOOL_USE]
        cls.check_answered(calls, [], "messages")
        if not any(message["role"] != ROLE_SYSTEM for message in out):
            raise ClaudeError(INVALID, "messages: the conversation has no content")
        final_role, final_blocks, _ = merged[-1]
        if final_role == ROLE_ASSISTANT and not final_blocks:
            out.append({"role": ROLE_ASSISTANT, "content": ""})
        cls.check_prefill(out[-1])
        return out

    @staticmethod
    def check_prefill(last: dict[str, Any]) -> None:
        """A final assistant message is text the engine continues, without trailing whitespace."""
        if last["role"] != ROLE_ASSISTANT:
            return
        content = last["content"]
        if not isinstance(content, str):
            raise ClaudeError(INVALID, "messages: final assistant content must be text")
        if content != content.rstrip():
            raise ClaudeError(
                INVALID, "messages: final assistant content cannot end with trailing whitespace"
            )

    @classmethod
    def merged(
        cls, messages: list[Any], notes: ClaudeNotes
    ) -> list[tuple[str, list[dict[str, Any]], str]]:
        """Each turn's role, blocks and place, neighbouring turns of one role joined as the API does.

        A system message that counts until the user speaks again is left out once the user has.
        """
        out: list[tuple[str, list[dict[str, Any]], str]] = []
        spoken = cls.last_user(messages)
        for index, message in enumerate(messages):
            where = f"messages.{index}"
            if not isinstance(message, dict):
                raise ClaudeError(INVALID, f"{where}: Input should be an object")
            role = message.get("role")
            for name in IDLE_SYSTEM_FIELDS if role == ROLE_SYSTEM else ():
                if message.get(name) is not None:
                    notes.ignore(name)
            if role not in ROLES:
                raise ClaudeError(INVALID, f"{where}.role: expected user, assistant or system")
            blocks = cls.blocks(message.get("content"), f"{where}.content")
            if not blocks and index < len(messages) - 1:
                raise ClaudeError(INVALID, f"{where}: all messages must have non-empty content")
            if cls.clear_at(message, where) == NEXT_USER_MESSAGE and index < spoken:
                continue
            if out and out[-1][0] == role:
                out[-1][1].extend(blocks)
            else:
                out.append((str(role), list(blocks), where))
        return out

    @classmethod
    def without_tool_changes(
        cls, blocks: list[dict[str, Any]], notes: ClaudeNotes
    ) -> list[dict[str, Any]]:
        """A system message's other blocks; each change of the tools is named."""
        for block in blocks:
            if block["type"] in TOOL_CHANGES:
                notes.ignore(block["type"])
        return [block for block in blocks if block["type"] not in TOOL_CHANGES]

    @classmethod
    def last_user(cls, messages: list[Any]) -> int:
        """The place of the last user message; -1 without one."""
        roles = [message.get("role") if isinstance(message, dict) else None for message in messages]
        return max((index for index, role in enumerate(roles) if role == ROLE_USER), default=-1)

    @classmethod
    def clear_at(cls, message: dict[str, Any], where: str) -> str:
        """When a message stops to count; only a system message may say so."""
        value = message.get(CLEAR_AT)
        if value is None:
            return CLEAR_TIMES[0]
        if message["role"] != ROLE_SYSTEM:
            raise ClaudeError(INVALID, f"{where}.{CLEAR_AT}: only allowed on a system message")
        if value not in CLEAR_TIMES:
            raise ClaudeError(INVALID, f"{where}.{CLEAR_AT}: expected {' or '.join(CLEAR_TIMES)}")
        return str(value)

    @classmethod
    def check_user(cls, blocks: list[dict[str, Any]], where: str, version: str) -> None:
        """Refuses the citations the current version refuses in a user turn."""
        if version != VERSION_2026:
            return
        for block in blocks:
            cited = block.get(CITATIONS)
            if isinstance(cited, dict):
                cited = cited.get("enabled")
            if cited and block["type"] in (TEXT, SEARCH_RESULT):
                raise ClaudeError(
                    INVALID,
                    f"{where}.content: citations on a {block['type']} block are not supported "
                    f"in version {VERSION_2026}",
                )

    @classmethod
    def check_answered(cls, calls: list[str], answered: list[str], where: str) -> None:
        """Requires one result per tool call in the preceding turn."""
        missing = [call for call in calls if call not in answered]
        if missing:
            raise ClaudeError(
                INVALID,
                f"{where}: `tool_use` ids were found without `tool_result` blocks immediately "
                f"after: {', '.join(missing)}",
            )
        unknown = [call for call in answered if call not in calls]
        if unknown:
            raise ClaudeError(
                INVALID,
                f"{where}: unexpected `tool_use_id` found in `tool_result` blocks: "
                f"{', '.join(unknown)}",
            )
        if len(answered) != len(set(answered)):
            raise ClaudeError(INVALID, f"{where}: duplicate tool_use_id in tool_result blocks")

    @classmethod
    def user_turn(
        cls, blocks: list[dict[str, Any]], where: str, calls: list[str], notes: ClaudeNotes
    ) -> list[dict[str, Any]]:
        """A user turn: its tool results as tool messages, then the rest as one user message.

        The client may send the results in any order. They go on in the order of the calls, since an
        engine's chat template may write no ids and leave the model only the order to go by.
        """
        out: list[dict[str, Any]] = []
        for block in blocks:
            if block["type"] == TOOL_RESULT:
                out.append(cls.tool_message(block, where, notes))
        cls.check_answered(calls, [message["tool_call_id"] for message in out], where)
        out.sort(key=lambda message: calls.index(message["tool_call_id"]))
        rest = [block for block in blocks if block["type"] != TOOL_RESULT]
        content = cls.content(cls.parts(rest, where, notes))
        return [*out, {"role": ROLE_USER, "content": content}] if content else out

    @classmethod
    def tool_message(cls, block: dict[str, Any], where: str, notes: ClaudeNotes) -> dict[str, Any]:
        """A tool result as the engine's tool message; a failed one says so in its text (CL-25)."""
        call = block.get("tool_use_id")
        if not isinstance(call, str):
            raise ClaudeError(INVALID, f"{where}.content.tool_result.tool_use_id: Field required")
        for name in IDLE_RESULT_FIELDS:
            if block.get(name) is not None:
                notes.ignore(name)
        content = block.get("content")
        inner = [] if content is None else cls.blocks(content, f"{where}.content.tool_result")
        parts = cls.joined(cls.parts(inner, where, notes))
        if block.get("is_error") is True:
            parts = cls.wrapped("Error: ", parts, "") if parts else ["Error"]
        return {"role": "tool", "tool_call_id": call, "content": cls.content(parts)}

    @classmethod
    def assistant_turn(
        cls, blocks: list[dict[str, Any]], where: str, version: str, notes: ClaudeNotes
    ) -> list[dict[str, Any]]:
        """An assistant turn: its text, its reasoning, and its tool calls with their ids kept.

        Its thinking blocks are this node's own: `ModelGateClaudeThinking.settle` left no other.
        The node's own searches and fetches in it (§5.4) are calls too, each step of the turn that
        made some followed by their results.
        """
        out: list[dict[str, Any]] = []
        calls: list[dict[str, Any]] = []
        thoughts: list[str] = []
        rest: list[dict[str, Any]] = []
        results: list[dict[str, Any]] = []
        for block in blocks:
            if block["type"] in server_tools.RESULT_TYPES:
                if block.get(CACHE_CONTROL):
                    notes.ignore(CACHE_CONTROL)
                if ClaudeWeb.unread(block):  # Never a 400: the client sends it at every turn.
                    notes.ignore(DOCUMENT)
                text = ClaudeWeb.text(block)
                results.append(
                    {"role": "tool", "tool_call_id": block.get("tool_use_id"), "content": text}
                )
                continue
            if results:
                out += [*cls.step(cls.parts(rest, where, notes), thoughts, calls), *results]
                calls, thoughts, rest, results = [], [], [], []
            if block["type"] == TOOL_USE or ClaudeWeb.is_call(block):
                calls.append(cls.tool_call(block, where, notes))
            elif block["type"] == THINKING:
                thoughts.append(block[THINKING])
            elif block["type"] == DOCUMENT and version == VERSION_2026:
                raise ClaudeError(
                    INVALID, f"{where}.content: a document block is not supported in this turn"
                )
            elif block["type"] == IMAGE:
                raise ClaudeError(
                    INVALID, f"{where}.content: an image block is not supported in this turn"
                )
            else:
                rest.append(block)
        return [*out, *cls.step(cls.parts(rest, where, notes), thoughts, calls), *results]

    @classmethod
    def step(
        cls, parts: Iterable[Part], thoughts: list[str], calls: list[dict[str, Any]]
    ) -> list[dict[str, Any]]:
        """One message of the assistant: text, reasoning and tool calls; none for an empty one."""
        content = cls.content(parts, "")
        turn: dict[str, Any] = {"role": ROLE_ASSISTANT, "content": content}
        reasoning = "\n\n".join(filter(None, thoughts))
        if reasoning:
            turn["reasoning_content"] = reasoning
        if calls:
            turn["tool_calls"] = calls
        return [turn] if content or calls or reasoning else []

    @classmethod
    def tool_call(cls, block: dict[str, Any], where: str, notes: ClaudeNotes) -> dict[str, Any]:
        """A `tool_use` block as the engine's tool call."""
        call, name, given = block.get("id"), block.get("name"), block.get("input")
        if not isinstance(call, str) or not isinstance(name, str) or not isinstance(given, dict):
            raise ClaudeError(
                INVALID, f"{where}.content.tool_use: id, name and an input object are required"
            )
        for idle in IDLE_CALL_FIELDS:
            if block.get(idle) is not None:
                notes.ignore(idle)
        arguments = json.dumps(given, ensure_ascii=False)
        return {
            "id": call,
            "type": "function",
            "function": {"name": name, "arguments": arguments},
        }

    @classmethod
    def parts(
        cls, blocks: Iterable[dict[str, Any]], where: str, notes: ClaudeNotes
    ) -> Iterator[Part]:
        """The text or image of each block; a block the node cannot use is named instead."""
        for block in blocks:
            for name in (CACHE_CONTROL, CITATIONS):
                if block.get(name):
                    notes.ignore(name)
            kind = block["type"]
            if kind == TEXT:
                yield cls.text(block, where)
            elif kind == DOCUMENT:
                yield from cls.document(block, where, notes)
            elif kind == SEARCH_RESULT:
                notes.map(SEARCH_RESULT)
                yield from cls.search_result(block, where, notes)
            elif kind == IMAGE:
                yield cls.image(block, where, notes)
            else:
                notes.ignore(kind)

    @classmethod
    def joined(cls, parts: Iterable[Part], gap: str = "\n\n") -> list[Part]:
        """The parts, the texts that follow one another made one, `gap` between them."""
        out: list[Part] = []
        for part in parts:
            if isinstance(part, str) and out and isinstance(out[-1], str):
                out[-1] += gap + part
            else:
                out.append(part)
        return out

    @classmethod
    def wrapped(cls, head: str, parts: list[Part], tail: str) -> list[Part]:
        """The parts between a head and a tail."""
        return cls.joined([head, *parts, tail], "")

    @classmethod
    def content(cls, parts: Iterable[Part], gap: str = "\n\n") -> str | list[dict[str, Any]]:
        """The parts as a chat message's content: a string, or a list once there is an image."""
        whole = cls.joined(parts, gap)
        if all(isinstance(part, str) for part in whole):
            return "".join(part for part in whole if isinstance(part, str))
        return [
            {"type": TEXT, "text": part} if isinstance(part, str) else part
            for part in whole
            if part
        ]

    @classmethod
    def shows_images(cls, chat: dict[str, Any]) -> bool:
        """Whether a chat request has an image for the model."""
        return any(isinstance(message["content"], list) for message in chat["messages"])

    @classmethod
    def image(cls, block: dict[str, Any], where: str, notes: ClaudeNotes) -> dict[str, Any]:
        """An image as the engine takes it (CL-20); one the node cannot pass on is refused.

        It is never dropped: an answer that did not see the picture would mislead.
        """
        at = f"{where}.content.image.source"
        source = block.get("source")
        if not isinstance(source, dict):
            raise ClaudeError(INVALID, f"{at}: Field required")
        kind = source.get("type")
        if kind == BY_FILE:
            raise ClaudeError(
                INVALID, f"{at}: this node takes images as base64 data or by url, not by file"
            )
        if kind == BY_URL:
            return cls.image_by_url(source.get("url"), at)
        if kind != BASE64:
            raise ClaudeError(INVALID, f"{at}.type: Input should be 'base64', 'url' or 'file'")
        media, data = source.get("media_type"), source.get("data")
        if media not in (*IMAGE_TYPES, GIF_TYPE):
            named = ", ".join(f"'{name}'" for name in IMAGE_TYPES[:-1])
            raise ClaudeError(
                INVALID, f"{at}.base64.media_type: Input should be {named} or '{IMAGE_TYPES[-1]}'"
            )
        if not isinstance(data, str) or not data:
            raise ClaudeError(INVALID, f"{at}.base64.data: Field required")
        if block.get("transformations"):
            notes.ignore("transformations")  # The engine scales an image itself.
        return {"type": IMAGE_URL, IMAGE_URL: {"url": f"data:{media};base64,{data}"}}

    @classmethod
    def image_by_url(cls, url: object, at: str) -> dict[str, Any]:
        """An image given by URL, for the gate to fetch before the engine is asked (CL-21)."""
        if not isinstance(url, str) or not url:
            raise ClaudeError(INVALID, f"{at}.url.url: Field required")
        if not url.lower().startswith(WEB):
            raise ClaudeError(INVALID, f"{at}.url.url: Only http and https URLs are supported")
        return {"type": IMAGE_URL, IMAGE_URL: {"url": url}}

    @classmethod
    def text(cls, block: dict[str, Any], where: str) -> str:
        """A text block's text."""
        text = block.get("text")
        if not isinstance(text, str):
            raise ClaudeError(INVALID, f"{where}.content.text.text: Field required")
        if not text:
            raise ClaudeError(INVALID, f"{where}: text content blocks must be non-empty")
        return text

    @classmethod
    def document(cls, block: dict[str, Any], where: str, notes: ClaudeNotes) -> list[Part]:
        """A document's text for the model (CL-49); an unread one is named and said to the model."""
        source = block.get("source")
        if not isinstance(source, dict):
            raise ClaudeError(INVALID, f"{where}.content.document.source: Field required")
        if block.get("context"):
            notes.ignore("context")
        kind = source.get("type")
        if kind == TEXT and isinstance(source.get("data"), str):
            parts: list[Part] = [source["data"]]
        elif kind == CONTENT:
            inner = cls.blocks(source.get("content"), f"{where}.content.document.source")
            parts = cls.joined(cls.parts(inner, where, notes))
        elif kind in (BASE64, "url", "file"):
            notes.ignore(DOCUMENT)
            parts = [UNREAD_DOCUMENT]
        else:
            raise ClaudeError(INVALID, f"{where}.content.document.source: not a known source")
        if parts != [UNREAD_DOCUMENT]:
            notes.map(DOCUMENT)
        title = block.get("title")
        heading = f"<title>{title}</title>\n" if isinstance(title, str) and title else ""
        return cls.wrapped(f"<document>\n{heading}", parts, "\n</document>")

    @classmethod
    def search_result(cls, block: dict[str, Any], where: str, notes: ClaudeNotes) -> list[Part]:
        """A client's own search result as text: its source, title and content."""
        source, title = block.get("source"), block.get("title")
        if not isinstance(source, str) or not isinstance(title, str):
            raise ClaudeError(INVALID, f"{where}.content.search_result: source and title required")
        inner = cls.blocks(block.get("content"), f"{where}.content.search_result.content")
        head = f"<search_result>\n<source>{source}</source>\n<title>{title}</title>\n"
        return cls.wrapped(head, cls.joined(cls.parts(inner, where, notes)), "\n</search_result>")

    # -- the answer ----------------------------------------------------------------------------

    @classmethod
    def message(
        cls,
        answer: dict[str, Any],
        chat: dict[str, Any],
        model: str,
        thinking: Any,  # noqa: ANN401 - a ModelGateClaudeThinking, whose module loads this one
    ) -> dict[str, Any]:
        """The engine's chat completion as a message (CL-11).

        Args:
            answer: The engine's answer.
            chat: The request `to_chat` made, for its limit and stop sequences.
            model: The id of the model that answered (CL-15).
            thinking: The request's thinking, which makes and signs the block of it.

        Returns:
            dict[str, Any]: The message.

        Raises:
            ClaudeError: When the engine's answer cannot be read.
        """
        choices = answer.get("choices")
        choice = choices[0] if isinstance(choices, list) and choices else None
        spoken = choice.get("message") if isinstance(choice, dict) else None
        if not isinstance(choice, dict) or not isinstance(spoken, dict):
            raise ClaudeError(API, "The model server sent an answer the node cannot read.")
        usage = answer.get("usage")
        counts = cls.usage(usage if isinstance(usage, dict) else {})
        cut = choice.get("finish_reason") == FINISH_LENGTH
        content: list[dict[str, Any]] = thinking.blocks(spoken)
        if isinstance(spoken.get("content"), str) and spoken["content"]:
            content.append({"type": TEXT, "text": spoken["content"], "citations": None})
        content += cls.tool_uses(spoken.get("tool_calls"), cut)
        stopped = cls.stop(choice, chat, counts["output_tokens"], content)
        return cls.envelope(model, content, stopped, counts)

    @classmethod
    def envelope(
        cls,
        model: str,
        content: list[dict[str, Any]],
        stopped: tuple[str | None, str | None],
        counts: dict[str, Any],
    ) -> dict[str, Any]:
        """A message of the API: its content, why it stopped (reason and sequence), its usage."""
        return {
            "id": f"msg_{secrets.token_hex(12)}",
            "type": "message",
            "role": ROLE_ASSISTANT,
            "model": model,
            "content": content,
            "stop_reason": stopped[0],
            "stop_sequence": stopped[1],
            "stop_details": None,
            "container": None,
            "usage": counts,
        }

    @classmethod
    def tool_uses(cls, calls: object, cut: bool) -> list[dict[str, Any]]:
        """The engine's tool calls as `tool_use` blocks; one cut off by the limit is left out."""
        out = []
        for call in calls if isinstance(calls, list) else []:
            function = call.get("function") if isinstance(call, dict) else None
            try:
                given = json.loads(function["arguments"] or "{}")  # type: ignore[index]
                name = function["name"]  # type: ignore[index]
            except (KeyError, TypeError, ValueError, RecursionError):
                given = name = None
            if isinstance(given, dict) and isinstance(name, str):
                out.append({"type": TOOL_USE, "id": cls.tool_id(), "name": name, "input": given})
            elif not cut:
                raise ClaudeError(API, UNREADABLE_CALL)
        return out

    @classmethod
    def tool_id(cls) -> str:
        """The id of a new `tool_use` block."""
        return f"toolu_{secrets.token_hex(12)}"

    @classmethod
    def stop(
        cls,
        choice: dict[str, Any],
        chat: dict[str, Any],
        output_tokens: int,
        content: list[dict[str, Any]],
    ) -> tuple[str, str | None]:
        """The stop reason and the stop sequence that matched (CL-12).

        An engine that does not say which sequence matched gives `end_turn` for it.

        Raises:
            ClaudeError: When the engine dropped a tool call the model did not finish.
        """
        if choice.get("finish_reason") == FINISH_BROKEN_CALL:
            raise ClaudeError(API, UNREADABLE_CALL)
        if choice.get("finish_reason") == FINISH_LENGTH:
            reached = output_tokens >= chat["max_tokens"]
            return (MAX_TOKENS if reached else WINDOW_FULL), None
        if any(block["type"] == TOOL_USE for block in content):
            return TOOL_USE, None
        if choice.get("finish_reason") == FINISH_STOP:
            for name in ("matched_stop", "stop_reason"):
                if choice.get(name) in chat.get("stop", ()):
                    return "stop_sequence", choice[name]
        return END_TURN, None

    @classmethod
    def usage(cls, usage: dict[str, Any]) -> dict[str, Any]:
        """The token counts as the API counts them (CL-13): the cached prefix is not input."""

        def count(record: object, name: str) -> int:
            value = record.get(name) if isinstance(record, dict) else None
            return value if type(value) is int and value > 0 else 0

        prompt = count(usage, "prompt_tokens")
        cached = min(prompt, count(usage.get("prompt_tokens_details"), "cached_tokens"))
        output = count(usage, "completion_tokens")
        thought = count(usage.get("completion_tokens_details"), "reasoning_tokens")
        return {
            "input_tokens": prompt - cached,
            "cache_creation_input_tokens": 0,
            "cache_read_input_tokens": cached,
            "cache_creation": {"ephemeral_5m_input_tokens": 0, "ephemeral_1h_input_tokens": 0},
            "output_tokens": output,
            "output_tokens_details": {"thinking_tokens": min(output, thought)},
            "server_tool_use": None,
            "service_tier": "standard",
        }

    @classmethod
    def error_text(cls, body: bytes, name: str = "message") -> str:
        """The sentence, or another named text, in an engine's error body; empty when it has none."""
        try:
            record = json.loads(body)
        except (ValueError, RecursionError):
            return ""
        if not isinstance(record, dict):
            return ""
        nested = record.get("error")
        text = (nested if isinstance(nested, dict) else record).get(name)
        return text if isinstance(text, str) else ""

    @classmethod
    def room_left(cls, status: int, body: bytes) -> int | None:
        """The output that still fits, from an engine that refuses a larger `max_tokens` (§3.1)."""
        found = OVERFLOW_TOTAL.search(cls.error_text(body))
        if status != STATUS[INVALID] or found is None:
            return None
        room = int(found[1]) - int(found[2])
        return room if room > 0 else None

    @classmethod
    def engine_error(cls, status: int, body: bytes) -> ClaudeError:
        """The API's error for an engine's refusal; a prompt that does not fit in its own words."""
        text = cls.error_text(body)
        code = cls.error_text(body, "code")
        if status in NOT_UP:
            words = text if code in DOOR_CODES else ""
            return ClaudeError(
                OVERLOADED, words or "The model server is starting or not answering."
            )
        if status in OTHER_REFUSALS:
            kind, words = OTHER_REFUSALS[status]
            return ClaudeError(kind, text or words)
        if not STATUS[INVALID] <= status < STATUS[API]:
            return ClaudeError(API, "The model server failed to answer.")
        if found := OVERFLOW_PROMPT_FIRST.search(text):
            return cls.too_long(found[1], found[2])
        if found := OVERFLOW_WINDOW_FIRST.search(text) or OVERFLOW_TOTAL.search(text):
            return cls.too_long(found[2], found[1])
        if code == DOOR_TOO_LONG:  # The door only estimates the prompt, so it names no length.
            text = f"prompt is too long: {text}"
        return ClaudeError(INVALID, text or "The model server refused the request.")

    @classmethod
    def too_long(cls, prompt: str, window: str) -> ClaudeError:
        """The API's error for a prompt that does not fit; clients compact on these words (CL-12)."""
        return ClaudeError(INVALID, f"{TOO_LONG}: {prompt} tokens > {window} maximum")

    # -- the model list ------------------------------------------------------------------------

    @classmethod
    def model_info(
        cls, name: str, entry: dict[str, Any], pdf: bool, images: bool, budgets: bool
    ) -> dict[str, Any]:
        """One model in the API's shape, with the node's own limits and features (CL-17).

        Args:
            name: The id to answer under.
            entry: The engine's entry of the model that serves it.
            pdf: Whether the node can read a PDF.
            images: Whether the engine sees images.
            budgets: Whether the engine keeps to a thinking budget.

        Returns:
            dict[str, Any]: The model.
        """
        window = entry.get("max_model_len")
        window = window if type(window) is int and window > 0 else None
        created = entry.get("created")
        stamp = EPOCH
        if type(created) is int and 0 < created < 1 << 32:
            stamp = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(created))
        no, yes = {"supported": False}, {"supported": True}
        efforts = ("low", "medium", "high", "xhigh", "max")
        thinking = dict.fromkeys(("adaptive", "between_tools", "disabled"), yes)
        return {
            "type": "model",
            "id": name,
            "display_name": str(entry.get("id") or name),
            "created_at": stamp,
            "lifecycle": LIFECYCLES[0],
            "line": None,
            "deprecated_at": None,
            "retires_at": None,
            "max_input_tokens": window,
            "max_tokens": window,
            "capabilities": {
                "async_tools": no,
                "batch": no,
                "citations": no,
                "code_execution": no,
                "context_management": no,
                "effort": yes | dict.fromkeys(efforts, yes),
                "image_input": {"supported": images},
                "pdf_input": {"supported": pdf},
                "server_tools": yes | {"code_execution": no, "web_search": yes},
                "structured_outputs": yes,
                "thinking": yes | {"types": thinking | {"enabled": {"supported": budgets}}},
            },
        }

    @classmethod
    def model_page(
        cls, models: list[dict[str, Any]], query: dict[str, list[str]]
    ) -> dict[str, Any]:
        """A page of the model list (CL-18).

        Args:
            models: Every model, in the API's shape.
            query: The request's query, as `urllib.parse.parse_qs` reads it.

        Returns:
            dict[str, Any]: `data`, `has_more`, `first_id` and `last_id`.

        Raises:
            ClaudeError: For a query the API refuses.
        """
        limit = cls.page_limit(query)
        asked = [stage for name in ("lifecycle", "lifecycle[]") for stage in query.get(name, [])]
        stages = {part for stage in asked for part in stage.split(",")} or set(LIFECYCLES[:2])
        if not stages <= set(LIFECYCLES):
            raise ClaudeError(INVALID, "lifecycle: expected active, deprecated or retired")
        rows = [model for model in models if model["lifecycle"] in stages]
        after, before = query.get("after_id"), query.get("before_id")
        if after and before:
            raise ClaudeError(INVALID, "Only one of after_id and before_id may be given.")
        place = [model["id"] for model in rows]
        cursor = (after or before or [""])[-1]
        if cursor and cursor not in place:
            raise ClaudeError(INVALID, "The page's cursor names no model of the list.")
        if before:
            rows = rows[: place.index(cursor)]
            page = rows[-limit:]
        else:
            rows = rows[place.index(cursor) + 1 :] if after else rows
            page = rows[:limit]
        return {
            "data": page,
            "has_more": len(rows) > len(page),
            "first_id": page[0]["id"] if page else None,
            "last_id": page[-1]["id"] if page else None,
        }

    @classmethod
    def page_limit(cls, query: dict[str, list[str]]) -> int:
        """The page size asked for."""
        text = query.get("limit", [str(DEFAULT_PAGE)])[-1]
        limit = int(text) if text.isascii() and text.isdigit() else 0
        if not 1 <= limit <= LARGEST_PAGE:
            raise ClaudeError(INVALID, f"limit: expected a number from 1 to {LARGEST_PAGE}")
        return limit
