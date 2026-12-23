"""The events of a streamed Messages answer (specs/DREAMFERENCE_RAGON_CLAUDE_API.md §3.2).

Copied beside `model_gate_service.py` into the gate's container (standard library only) and loaded
with `model_gate_claude_route.py`. Pure: the route reads the engine's chat completion chunks and
writes what `ModelGateClaudeStream` makes of them.
"""

import importlib
import json
from typing import Any, Final

try:
    claude = importlib.import_module("dreamference.vllm_server.model_gate_claude")
except ImportError:
    claude = importlib.import_module("model_gate_claude")
Claude = claude.ModelGateClaude
ClaudeError = claude.ClaudeError

DATA: Final[bytes] = b"data:"
# The field that tells a call of a tool from other blocks.
INPUT: Final[str] = "input"
DONE: Final[bytes] = b"[DONE]"
# What an engine's error object says when the request, not the engine, is at fault.
REQUEST_FAULTS: Final[tuple[str, ...]] = ("invalid_request_error", "BadRequestError")
UNREADABLE: Final[str] = "The model server sent an answer the node cannot read."
CUT_OFF: Final[str] = "The model server stopped before its answer was complete."


class ModelGateClaudeStream:
    """One streamed message: the engine's chunks in, the API's events out (CL-7, CL-8)."""

    def __init__(self, chat: dict[str, Any], model: str, thinking: Any) -> None:  # noqa: ANN401 - a ModelGateClaudeThinking
        """Start a message.

        Args:
            chat: The request `to_chat` made, for its limit and stop sequences.
            model: The id of the model that answers.
            thinking: The request's thinking, which signs the blocks of it.
        """
        self.chat = chat
        self.thinking = thinking
        self.thought: list[str] = []  # the open thinking block's text so far
        self.model = model
        self.blocks: list[dict[str, Any]] = []
        self.open = False
        self.call: object = None  # the engine's index of the tool call being written
        self.given = ""  # that call's input so far
        self.choice: dict[str, Any] | None = None  # the chunk that ended the answer
        self.counts: dict[str, Any] = {}
        self.web: Any = None  # the turn's `ModelGateClaudeWeb`, when it has server tools
        self.first = 0  # the first block of the engine's present answer
        # Of such a turn only: the open text block's pieces, and each ended block as a whole.
        self.words: list[str] = []
        self.made: dict[int, dict[str, Any]] = {}

    # -- the wire ------------------------------------------------------------------------------

    @classmethod
    def encode(cls, event: dict[str, Any]) -> bytes:
        """One event as it is sent."""
        data = json.dumps(event, ensure_ascii=False)
        return f"event: {event['type']}\ndata: {data}\n\n".encode("utf-8", "replace")

    @classmethod
    def read_line(cls, line: bytes) -> dict[str, Any] | None:
        """The chunk on one line of the engine's stream; None for a comment, a blank or the end."""
        data = line[len(DATA) :].strip() if line.startswith(DATA) else b""
        if not data or data == DONE:
            return None
        try:
            chunk = json.loads(data)
        except (ValueError, RecursionError):
            chunk = None
        if not isinstance(chunk, dict):
            raise ClaudeError(claude.API, UNREADABLE)
        return chunk

    @classmethod
    def ping(cls) -> dict[str, Any]:
        """The event that keeps a silent stream open."""
        return {"type": "ping"}

    @classmethod
    def error(cls, error: Any, request_id: str) -> dict[str, Any]:  # noqa: ANN401 - a ClaudeError
        """An error after the first event, which ends the stream (CL-9)."""
        return Claude.error_body(error, request_id)

    # -- the message ---------------------------------------------------------------------------

    def start(self) -> dict[str, Any]:
        """The first event: the message, empty, its tokens not counted yet."""
        message = Claude.envelope(self.model, [], (None, None), Claude.usage({}))
        return {"type": "message_start", "message": message}

    def feed(self, chunk: dict[str, Any]) -> list[dict[str, Any]]:
        """The events one chunk of the engine makes.

        Args:
            chunk: A chat completion chunk, or the engine's error object.

        Returns:
            list[dict[str, Any]]: The events, none for a chunk that says nothing to the client.

        Raises:
            ClaudeError: For the engine's error, or a chunk that cannot be read.
        """
        if chunk.get("error"):
            raise self.engine_error(chunk)
        if isinstance(chunk.get("usage"), dict):
            self.counts = chunk["usage"]
        choices = chunk.get("choices")
        if not isinstance(choices, list) or not choices:
            return []
        choice = choices[0]
        delta = choice.get("delta") if isinstance(choice, dict) else None
        events: list[dict[str, Any]] = []
        if isinstance(delta, dict):
            thought = self.thinking.reasoning(delta)
            if thought and not self.thinking.hidden:
                events += self.reason(thought)
            text = delta.get("content")
            if isinstance(text, str) and text:
                events += self.text(text)
            calls = delta.get("tool_calls")
            for call in calls if isinstance(calls, list) else []:
                events += self.tool_call(call)
        if isinstance(choice, dict) and choice.get("finish_reason"):
            self.choice = choice
        return events

    def finish(self) -> list[dict[str, Any]]:
        """The events that end the message, once the engine's stream has ended.

        Raises:
            ClaudeError: When the engine stopped without ending its answer.
        """
        events, stopped = self.end()
        return [*events, *self.last(stopped, Claude.usage(self.counts))]

    def end(self) -> tuple[list[dict[str, Any]], tuple[str, str | None]]:
        """The events that end the engine's answer, and why it stopped (reason and sequence).

        Raises:
            ClaudeError: When the engine stopped without ending its answer.
        """
        if self.choice is None:
            raise ClaudeError(claude.API, CUT_OFF)
        cut = self.choice.get("finish_reason") == claude.FINISH_LENGTH
        events = self.close(cut)
        output = Claude.usage(self.counts)["output_tokens"]
        return events, Claude.stop(self.choice, self.chat, output, self.blocks[self.first :])

    def answered(self) -> list[dict[str, Any]]:
        """The blocks of the engine's present answer, each with its whole text or input."""
        return [self.made[index] for index in range(self.first, len(self.blocks))]

    def more(self, chat: dict[str, Any]) -> None:
        """Goes on with another answer of the engine, in the same message."""
        self.chat, self.choice, self.counts, self.first = chat, None, {}, len(self.blocks)

    def whole(self, block: dict[str, Any]) -> list[dict[str, Any]]:
        """The events of a block that is complete from the start, as a server tool's result is."""
        return [*self.begin(block), *self.close(cut=False)]

    @classmethod
    def last(cls, stopped: tuple[str, str | None], counts: dict[str, Any]) -> list[dict[str, Any]]:
        """The events that end the message: why it stopped, and its usage."""
        reason, sequence = stopped
        delta = {
            "stop_reason": reason,
            "stop_sequence": sequence,
            "stop_details": None,
            "container": None,
        }
        kept = (
            "input_tokens",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
            "output_tokens",
            "output_tokens_details",
            "server_tool_use",
        )
        usage = {name: counts[name] for name in kept}
        return [
            {"type": "message_delta", "delta": delta, "usage": usage},
            {"type": "message_stop"},
        ]

    # -- the blocks ----------------------------------------------------------------------------

    def text(self, text: str) -> list[dict[str, Any]]:
        """A piece of text, in the open text block or a new one."""
        events = []
        if not self.open or self.blocks[-1]["type"] != claude.TEXT:
            events = self.begin({"type": claude.TEXT, "text": "", "citations": None})
            self.words = []
        if self.web is not None:
            self.words.append(text)
        return [*events, self.delta({"type": "text_delta", "text": text})]

    def reason(self, thought: str) -> list[dict[str, Any]]:
        """A piece of the model's reasoning, in the open thinking block or a new one (CL-8)."""
        events = []
        if not self.open or self.blocks[-1]["type"] != claude.THINKING:
            events = self.begin({"type": claude.THINKING, "thinking": "", "signature": ""})
            self.thought = []
        shown = self.thinking.shown(thought)
        if not shown and self.thought:
            return events
        self.thought.append(shown)
        return [*events, self.delta({"type": "thinking_delta", "thinking": shown})]

    def tool_call(self, call: object) -> list[dict[str, Any]]:
        """A piece of a tool call: the whole call, its name, or more of its input."""
        function = call.get("function") if isinstance(call, dict) else None
        if not isinstance(call, dict) or not isinstance(function, dict):
            raise ClaudeError(claude.API, UNREADABLE)
        events = []
        index = call.get("index", 0)
        writing = self.open and INPUT in self.blocks[-1]
        if not writing or index != self.call:
            name = function.get("name")
            if not isinstance(name, str) or not name:
                raise ClaudeError(claude.API, UNREADABLE)
            block = {"type": claude.TOOL_USE, "id": Claude.tool_id(), "name": name, "input": {}}
            if self.web is not None:
                (block,) = self.web.mark([block])
            events = self.begin(block)
            self.call, self.given = index, ""
            # As the API does, so a call without an input has a piece too.
            events.append(self.delta({"type": "input_json_delta", "partial_json": ""}))
        piece = function.get("arguments")
        if isinstance(piece, str) and piece:
            self.given += piece
            events.append(self.delta({"type": "input_json_delta", "partial_json": piece}))
        return events

    def begin(self, block: dict[str, Any]) -> list[dict[str, Any]]:
        """Ends the open block and starts the next."""
        events = self.close(cut=False)
        self.blocks.append(block)
        self.open = True
        index = len(self.blocks) - 1
        return [*events, {"type": "content_block_start", "index": index, "content_block": block}]

    def delta(self, delta: dict[str, Any]) -> dict[str, Any]:
        """A piece of the open block."""
        return {"type": "content_block_delta", "index": len(self.blocks) - 1, "delta": delta}

    def close(self, cut: bool) -> list[dict[str, Any]]:
        """Ends the open block; a tool call's input must be whole unless the limit cut it."""
        if not self.open:
            return []
        self.open = False
        index = len(self.blocks) - 1
        block = self.blocks[index]
        last = {"type": "content_block_stop", "index": index}
        if block["type"] == claude.THINKING:
            thought = "".join(self.thought)
            signature = self.thinking.signature(thought)
            self.keep(index, thinking=thought, signature=signature)
            return [self.delta({"type": "signature_delta", "signature": signature}), last]
        if block["type"] == claude.TEXT:
            self.keep(index, text="".join(self.words))
        elif INPUT in block:
            try:
                given = json.loads(self.given or "{}")
            except (ValueError, RecursionError):
                given = None
            if not isinstance(given, dict) and not cut:
                raise ClaudeError(claude.API, claude.UNREADABLE_CALL)
            self.keep(index, input=given if isinstance(given, dict) else {})
        return [last]

    def keep(self, index: int, **whole: object) -> None:
        """Holds a block with what its pieces made, for a turn whose next request repeats it."""
        if self.web is not None:
            self.made[index] = {**self.blocks[index], **whole}

    # -- errors --------------------------------------------------------------------------------

    @classmethod
    def engine_error(cls, chunk: dict[str, Any]) -> Any:  # noqa: ANN401 - a ClaudeError
        """The API's error for one the engine sent inside its stream, which has no status."""
        error = chunk["error"]
        given = error if isinstance(error, dict) else {"message": str(error)}
        at_fault = given.get("type") in REQUEST_FAULTS or given.get("code") == 400  # noqa: PLR2004
        status = claude.STATUS[claude.INVALID if at_fault else claude.API]
        return Claude.engine_error(status, json.dumps({"error": given}).encode("utf-8"))
