"""What the primary sends to a node for a client's request: the model's input and nobody's name.

R17: a forwarded request carries no user name, user id, token or API key. Headers and body fields
pass by a fixed list, so one that nobody thought of stays here. The client's address is not in a
request unless a header names it, and no such header is on the list.

Two values that tell users apart are needed on the node and are replaced by what the primary
derived from them: the session (`prompt_cache_key`) and the share scope, which keeps one user's
cached prefixes from another.
"""

import json
import re
from collections.abc import Iterable
from dataclasses import dataclass
from typing import Any, Final, Self

PATHS: Final[tuple[str, ...]] = ("/v1/responses", "/v1/chat/completions", "/v1/completions")
PASSED_HEADERS: Final[tuple[str, ...]] = ("accept",)
MEDIA_TYPES: Final[re.Pattern[str]] = re.compile(r"[a-z*]+/[a-z*+-]+(?:, ?[a-z*]+/[a-z*+-]+)*")
SCOPE_HEADER: Final[str] = "x-ragon-share-scope"
SESSION: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{64}")
SCOPE: Final[re.Pattern[str]] = re.compile(r"[0-9a-f]{32}")
INPUT_FIELDS: Final[str] = (
    "model messages input instructions prompt suffix echo tools tool_choice parallel_tool_calls "
    "functions function_call max_tool_calls"
)
ANSWER_FIELDS: Final[str] = (
    "stream stream_options tool_stream n best_of max_tokens max_completion_tokens max_output_tokens min_tokens "
    "stop return_matched_stop stop_token_ids ignore_eos no_stop_trim include_stop_str_in_output logprobs top_logprobs "
    "skip_special_tokens spaces_between_special_tokens include store truncation text "
    "response_format json_schema regex ebnf structured_outputs guided_json guided_regex "
    "guided_choice guided_grammar"
)
SAMPLING_FIELDS: Final[str] = (
    "temperature top_p top_k min_p presence_penalty frequency_penalty repetition_penalty "
    "repetition_detection logit_bias seed"
)
THINKING_FIELDS: Final[str] = (
    "reasoning reasoning_effort separate_reasoning stream_reasoning chat_template_kwargs "
    "enable_thinking preserve_thinking thinking_token_budget add_generation_prompt "
    "continue_final_message"
)
PASSED_FIELDS: Final[frozenset[str]] = frozenset(
    " ".join((INPUT_FIELDS, ANSWER_FIELDS, SAMPLING_FIELDS, THINKING_FIELDS)).split()
)
# Tools of other types run on a hosted service and may hold its token; the engine drops them anyway.
PASSED_TOOLS: Final[tuple[str, ...]] = ("function", "custom")
REQUIRED_TOOL_CHOICE: Final[str] = "required"
# Which drafter serves a request fastest: the one hint the engine reads from a client's metadata.
WORKLOADS: Final[tuple[str, ...]] = ("work", "ask", "phone", "swe-bench", "night", "general")
WORKLOAD_KEY: Final[str] = "ragon_workload"
TURN_METADATA: Final[str] = "x-codex-turn-metadata"
SPEAKERS: Final[tuple[str, ...]] = ("user", "assistant", "system", "developer")
ITEM_NOTES: Final[tuple[str, ...]] = (
    "user",
    "metadata",
    "internal_chat_message_metadata_passthrough",
)


class FilteredToolChoiceError(Exception):
    """The request explicitly selects a tool that cannot be sent to a node."""


@dataclass(frozen=True)
class ForwardRequest:
    """One model request, ready to be sent to any node.

    Attributes:
        path: The API path, without a query.
        headers: The headers to send, besides those of the connection.
        body: The JSON body.
        stream: Whether the client asked for a stream.
        left_out: The names of the body's fields that stayed here, for the log.
        method: The HTTP method; `POST` for every request a client sends to a model.
    """

    path: str
    headers: tuple[tuple[str, str], ...]
    body: bytes
    stream: bool
    left_out: tuple[str, ...]
    method: str = "POST"

    @classmethod
    def build(
        cls,
        path: str,
        headers: Iterable[tuple[bytes, bytes]],
        body: bytes,
        session: str | None,
        scope: str | None,
    ) -> Self:
        """Make the request a node gets from the request a client sent.

        Args:
            path: The client's path; a query is dropped.
            headers: The client's headers, names in lower case.
            body: The client's whole body.
            session: The session's opaque key, `session_key()`'s answer, or None.
            scope: The share scope the gate derived from the caller, or None.

        Raises:
            ValueError: The path is no model API, the body is no JSON object, or the session or
                the scope is not a derived one.
        """
        route = path.split("?", 1)[0]
        if route not in PATHS:
            raise ValueError(f"not a model API path: {route}")
        if session is not None and not SESSION.fullmatch(session):
            raise ValueError("the session must be the key derived from the user and the session id")
        if scope is not None and not SCOPE.fullmatch(scope):
            raise ValueError("the share scope must be the one derived from the caller")
        try:
            record = json.loads(body)
        except RecursionError as error:
            raise ValueError("the body is nested too deeply") from error
        if not isinstance(record, dict):
            raise ValueError("the body is not a JSON object")
        sent = cls._fields(record)
        if session is not None:
            sent["prompt_cache_key"] = session
        passed = [("content-type", "application/json"), *cls._headers(headers)]
        if scope is not None:
            passed.append((SCOPE_HEADER, scope))
        return cls(
            route,
            tuple(passed),
            json.dumps(sent).encode("utf-8"),
            sent.get("stream") is True,
            tuple(name for name in record if name not in sent),
        )

    @staticmethod
    def _headers(headers: Iterable[tuple[bytes, bytes]]) -> list[tuple[str, str]]:
        named = [
            (name.decode("latin-1").lower(), value.decode("latin-1")) for name, value in headers
        ]
        return [
            (name, value)
            for name, value in named
            if name in PASSED_HEADERS and MEDIA_TYPES.fullmatch(value)
        ]

    @classmethod
    def _fields(cls, record: dict[str, Any]) -> dict[str, Any]:
        sent = {name: value for name, value in record.items() if name in PASSED_FIELDS}
        for name in ("messages", "input"):
            if isinstance(sent.get(name), list):
                sent[name] = [cls._item(item) for item in sent[name]]
        if isinstance(sent.get("tools"), list):
            offered = sent["tools"]
            kept = [
                tool
                for tool in offered
                if isinstance(tool, dict) and tool.get("type", "function") in PASSED_TOOLS
            ]
            if len(kept) != len(offered):
                cls._check_tool_choice(sent.get("tool_choice"), kept)
            sent["tools"] = kept
        workload = cls._workload(record)
        if workload:
            sent["ragon"] = {"workload": workload}
        return sent

    @classmethod
    def _check_tool_choice(cls, choice: object, kept: list[dict[str, Any]]) -> None:
        """Refuse a required selection that the filtered tool list cannot satisfy."""
        message = "tool_choice selects a tool that FrontDoor cannot forward"
        if choice == REQUIRED_TOOL_CHOICE and not kept:
            raise FilteredToolChoiceError(message)
        if isinstance(choice, dict):
            kind, name = cls._tool_key(choice)
            if (
                kind not in PASSED_TOOLS
                or not isinstance(name, str)
                or not any(cls._tool_key(tool) == (kind, name) for tool in kept)
            ):
                raise FilteredToolChoiceError(message)

    @staticmethod
    def _tool_key(tool: dict[str, Any]) -> tuple[object, object]:
        """Get the type and name from a Chat Completions or Responses tool."""
        kind = tool.get("type", "function")
        details = tool.get(kind) if isinstance(kind, str) else None
        return kind, details.get("name") if isinstance(details, dict) else tool.get("name")

    @staticmethod
    def _item(item: object) -> object:
        """Return a message without the speaker's name and without notes about it."""
        if not isinstance(item, dict):
            return item
        notes = (*ITEM_NOTES, "name") if item.get("role") in SPEAKERS else ITEM_NOTES
        return {name: value for name, value in item.items() if name not in notes}

    @staticmethod
    def _workload(record: dict[str, Any]) -> str:
        """Return the workload hint from any of the places a client may put it, if it is a known one."""
        metadata = record.get("client_metadata")
        turn: object = metadata.get(TURN_METADATA) if isinstance(metadata, dict) else None
        if isinstance(turn, str):
            try:
                turn = json.loads(turn)
            except (ValueError, RecursionError):
                turn = None
        own = record.get("ragon")
        found = (
            own.get("workload") if isinstance(own, dict) else None,
            metadata.get(WORKLOAD_KEY) if isinstance(metadata, dict) else None,
            turn.get(WORKLOAD_KEY) if isinstance(turn, dict) else None,
        )
        return next((hint for hint in found if isinstance(hint, str) and hint in WORKLOADS), "")
