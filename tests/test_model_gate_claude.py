"""Claude's Messages API on the model gate, over a real socket (RAGON_CLAUDE_API §3, row CA1).

The gate is the real one; only the engine behind it is recorded (`fixtures/recorded_engine.py`).
"""

import asyncio
import base64
import csv
import hashlib
import http.client
import io
import json
import math
import re
import shutil
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).parent / "fixtures"))
from recorded_engine import MODEL, REPLY, WINDOW, RecordedEngine, completion, with_accounts
from test_model_gate import stop_gate

from dreamference.accounts import AccountsService, AccountsStore
from dreamference.node.group_endpoint.errors import GroupEndpointError
from dreamference.vllm_server import model_gate
from dreamference.vllm_server.model_gate_claude import ModelGateClaude as Claude
from dreamference.vllm_server.model_gate_service import ModelGateService
from tests.test_node_report import end_process

KEY = "sk-ragon-test"
OLD = {"anthropic-version": "2023-06-01", "x-api-key": KEY}
SIGNED = f"x-api-key: {KEY}\r\n".encode()
NEW = {"anthropic-version": "2026-10-21", "x-api-key": KEY}
ASK = {"model": MODEL, "max_tokens": 64, "messages": [{"role": "user", "content": "ping"}]}
CASES = Path(__file__).parent / "fixtures" / "gate_ca0"


class Gate:
    """A running gate, its state folder and the engine behind it."""

    def __init__(self, state, claude_api=True, tls_dir=None):
        self.engine = RecordedEngine().start()
        self.state = state
        self.switch(claude_api)
        self.lines = []
        self.loop = asyncio.new_event_loop()
        self.service = ModelGateService(
            ("127.0.0.1", 0), ("127.0.0.1", self.engine.port), str(state), tls_dir=tls_dir
        )
        # The key is known without an accounts service: its answer is kept, and never too old.
        user = {"name": "t-test", "sub": "u-test", "claims": None}
        self.service.auth.cache[hashlib.sha256(KEY.encode()).hexdigest()] = (math.inf, user)
        self.port = self.loop.run_until_complete(self.service.start())
        self.thread = threading.Thread(target=self.loop.run_forever, daemon=True)
        self.thread.start()

    def switch(self, value):
        self.state.mkdir(exist_ok=True)
        (self.state / "node.json").write_text(json.dumps({"claude_api": value}))

    def call(self, method, path, body=None, headers=None):
        """One request; its status, its headers and its JSON body."""
        client = http.client.HTTPConnection("127.0.0.1", self.port, timeout=20)
        data = body if isinstance(body, bytes) or body is None else json.dumps(body).encode()
        client.request(method, path, data, headers or {})
        answer = client.getresponse()
        text = answer.read()
        client.close()
        return answer.status, answer.headers, json.loads(text) if text else None

    def ask(self, headers=None, **fields):
        return self.call("POST", "/v1/messages", {**ASK, **fields}, headers or OLD)

    def sent(self, headers=None, **fields):
        """What the engine was asked for a request that must be answered."""
        status, answer_headers, body = self.ask(headers, **fields)
        assert status == 200, body
        return self.engine.generated[-1], answer_headers.get("ragon-compat", "")

    def refused(self, headers=None, **fields):
        """The sentence of a request that must be refused before the engine sees it."""
        before = len(self.engine.generated)
        status, answer_headers, body = self.ask(headers, **fields)
        assert (status, body["type"], body["error"]["type"]) == (
            400,
            "error",
            "invalid_request_error",
        )
        assert body["request_id"] == answer_headers["request-id"]
        assert len(self.engine.generated) == before
        return body["error"]["message"]

    def stop(self):
        stop_gate(self.loop, self.thread, self.service)
        self.engine.stop()


@pytest.fixture
def gate(tmp_path, monkeypatch):
    running = Gate(tmp_path / "gate")
    monkeypatch.setattr(
        ModelGateService, "log", classmethod(lambda cls, line: running.lines.append(line))
    )
    yield running
    running.stop()


# -- the switch ------------------------------------------------------------------------------------


@pytest.mark.parametrize("value", [False, None, "true", 1])
def test_with_the_switch_off_every_path_answers_as_before(tmp_path, value):
    gate = Gate(tmp_path / "gate", value)
    try:
        status, headers, body = gate.ask()
        assert (status, body["error"]["code"]) == (404, "unknown_url")  # nor by the engine
        assert "/v1/messages" not in [seen[0] for seen in gate.engine.seen]
        assert "request-id" not in headers
        status, _, body = gate.call("GET", "/v1/models", headers=OLD)
        assert (status, body["object"]) == (200, "list")
        assert gate.service.claude is None  # the adapter was never loaded
    finally:
        gate.stop()


def test_with_the_switch_on_the_openai_routes_are_unchanged(gate):
    asked = {"model": MODEL, "messages": [{"role": "user", "content": "ping"}]}
    status, headers, body = gate.call("POST", "/v1/chat/completions", asked)
    assert (status, body["object"]) == (200, "chat.completion")
    assert "request-id" not in headers and "ragon-served-model" not in headers
    assert gate.engine.generated[-1] == asked
    status, _, body = gate.call("GET", "/v1/models")
    assert body["object"] == "list" and body["data"][0]["object"] == "model"
    assert gate.service.claude.applies("GET", "/v1/models", []) is False


def test_the_switch_is_read_from_the_settings_file(tmp_path, monkeypatch):
    from dreamference.node.node_settings import NodeSettings

    monkeypatch.setenv("HOME", str(tmp_path))
    settings = tmp_path / ".config" / "dreamference" / "config.toml"
    assert NodeSettings.claude_api() is False
    settings.parent.mkdir(parents=True, exist_ok=True)
    for text, expected in (("true", True), ("false", False), ('"true"', False)):
        settings.write_text(f"[features]\nclaude_api = {text}\n")
        assert NodeSettings.claude_api() is expected
        assert model_gate.ModelGate.node_info().get("claude_api", False) is expected


# -- the answer (§3.3) -----------------------------------------------------------------------------


def test_a_plain_request_is_answered_as_a_message(gate):
    status, headers, body = gate.ask()
    assert status == 200
    assert body["id"].startswith("msg_") and body["type"] == "message"
    assert (body["role"], body["model"]) == ("assistant", MODEL)
    assert body["content"] == [{"type": "text", "text": REPLY, "citations": None}]
    assert (body["stop_reason"], body["stop_sequence"], body["stop_details"]) == (
        "end_turn",
        None,
        None,
    )
    usage = body["usage"]
    # 12 prompt tokens, 8 of them from the prefix cache: nothing is counted twice (CL-13).
    assert (usage["input_tokens"], usage["cache_read_input_tokens"]) == (4, 8)
    assert (usage["cache_creation_input_tokens"], usage["output_tokens"]) == (0, 3)
    assert usage["output_tokens_details"] == {"thinking_tokens": 1}
    assert usage["service_tier"] == "standard"
    assert headers["request-id"].startswith("req_")
    assert headers["ragon-served-model"] == MODEL
    assert "ragon-compat" not in headers
    assert gate.engine.generated == [
        {
            "model": MODEL,
            "max_tokens": 64,
            "messages": [{"role": "user", "content": "ping"}],
            "stream": False,
        }
    ]


def test_the_reasoning_is_never_shown_as_the_answer(gate):
    gate.engine.queue(completion({"reasoning_content": "secret plan"}))
    _, _, body = gate.ask()
    assert [block["type"] for block in body["content"]] == ["thinking", "text"]
    assert body["content"][1]["text"] == REPLY
    gate.engine.queue(completion({"reasoning_content": "secret plan"}))
    _, _, body = gate.ask(thinking={"type": "disabled"})
    assert "secret plan" not in json.dumps(body)


@pytest.mark.parametrize(
    ("answer", "fields", "expected"),
    [
        (completion(finish="stop"), {}, ("end_turn", None)),
        (completion(finish="length", usage={"completion_tokens": 64}), {}, ("max_tokens", None)),
        (
            completion(finish="length", usage={"completion_tokens": 9}),
            {},
            ("model_context_window_exceeded", None),
        ),
        (
            completion(finish="stop", matched_stop="END"),
            {"stop_sequences": ["END"]},
            ("stop_sequence", "END"),
        ),
        # The end-of-turn token's id, which SGLang reports in the same field.
        (
            completion(finish="stop", matched_stop=151645),
            {"stop_sequences": ["END"]},
            ("end_turn", None),
        ),
        # An engine that does not say which sequence matched (ragon-serve until row CA4).
        (completion(finish="stop"), {"stop_sequences": ["END"]}, ("end_turn", None)),
    ],
)
def test_each_stop_reason(gate, answer, fields, expected):
    gate.engine.queue(answer)
    status, _, body = gate.ask(**fields)
    assert status == 200
    assert (body["stop_reason"], body["stop_sequence"]) == expected
    assert gate.engine.generated[-1].get("stop") == fields.get("stop_sequences")


TOOL = {
    "name": "get_weather",
    "description": "Weather of a city",
    "input_schema": {"type": "object", "properties": {"city": {"type": "string"}}},
}


def tool_call(arguments='{"city": "Oslo"}'):
    return {
        "id": "call_1",
        "type": "function",
        "function": {"name": "get_weather", "arguments": arguments},
    }


def test_a_turn_that_ends_in_a_tool_call(gate):
    gate.engine.queue(completion({"content": None, "tool_calls": [tool_call()]}, "tool_calls"))
    _, _, body = gate.ask(tools=[TOOL], tool_choice={"type": "any"})
    (block,) = body["content"]
    assert block["id"].startswith("toolu_")
    assert (block["type"], block["name"], block["input"]) == (
        "tool_use",
        "get_weather",
        {"city": "Oslo"},
    )
    assert body["stop_reason"] == "tool_use"
    asked = gate.engine.generated[-1]
    assert asked["tools"] == [
        {
            "type": "function",
            "function": {
                "name": "get_weather",
                "description": "Weather of a city",
                "parameters": TOOL["input_schema"],
            },
        }
    ]
    assert (asked["tool_choice"], asked["parallel_tool_calls"]) == ("required", True)


def test_a_tool_call_the_limit_cut_is_left_out_and_an_unreadable_one_is_an_error(gate):
    cut = {"tool_calls": [tool_call('{"city": "Os')]}
    gate.engine.queue(completion(cut, "length", {"completion_tokens": 64}))
    _, _, body = gate.ask(tools=[TOOL])
    assert body["stop_reason"] == "max_tokens"
    assert [block["type"] for block in body["content"]] == ["text"]
    gate.engine.queue(completion(cut, "tool_calls"))
    status, _, body = gate.ask(tools=[TOOL])
    assert (status, body["error"]["type"]) == (500, "api_error")


@pytest.mark.parametrize("message", [{"content": "Let me look."}, {"content": None}])
def test_a_call_the_engine_dropped_as_malformed_is_an_error(gate, message):
    gate.engine.queue(completion(message, "malformed_tool_call"))
    status, _, body = gate.ask(tools=[TOOL])
    assert (status, body["error"]["type"]) == (500, "api_error")
    assert "a tool call the node cannot read" in body["error"]["message"]


# -- the request (§3.1) ----------------------------------------------------------------------------


def test_the_conversation_reaches_the_engine_in_its_own_shape(gate):
    messages = [
        {"role": "user", "content": "one"},
        {"role": "user", "content": [{"type": "text", "text": "two"}]},
        {
            "role": "assistant",
            "content": [
                {"type": "thinking", "thinking": "hm", "signature": "x"},
                {"type": "text", "text": "I look."},
                {
                    "type": "tool_use",
                    "id": "toolu_a",
                    "name": "get_weather",
                    "input": {"city": "Å"},
                },
                {"type": "tool_use", "id": "toolu_b", "name": "get_weather", "input": {}},
            ],
        },
        {
            "role": "user",
            "content": [
                {
                    "type": "tool_result",
                    "tool_use_id": "toolu_b",
                    "content": "gone",
                    "is_error": True,
                },
                {
                    "type": "tool_result",
                    "tool_use_id": "toolu_a",
                    "content": [{"type": "text", "text": "4 C"}],
                },
                {"type": "text", "text": "So?"},
            ],
        },
        {"role": "system", "content": "Be brief."},
    ]
    asked, compat = gate.sent(
        messages=messages, system=[{"type": "text", "text": "A"}, {"type": "text", "text": "B"}]
    )
    assert asked["messages"] == [
        {"role": "system", "content": "A\n\nB"},
        {"role": "user", "content": "one\n\ntwo"},
        {
            "role": "assistant",
            "content": "I look.",
            "tool_calls": [
                {
                    "id": "toolu_a",
                    "type": "function",
                    "function": {"name": "get_weather", "arguments": '{"city": "Å"}'},
                },
                {
                    "id": "toolu_b",
                    "type": "function",
                    "function": {"name": "get_weather", "arguments": "{}"},
                },
            ],
        },
        {"role": "tool", "tool_call_id": "toolu_a", "content": "4 C"},
        {"role": "tool", "tool_call_id": "toolu_b", "content": "Error: gone"},
        {"role": "user", "content": "So?"},
        {"role": "system", "content": "Be brief."},
    ]
    assert compat == "ignored=thinking"


def test_a_system_message_for_one_turn_is_gone_once_the_user_speaks_again(gate):
    note = {"role": "system", "content": "Be brief.", "clear_at": "next_user_message"}
    kept, one = {"role": "system", "content": "Be brief."}, {"role": "user", "content": "one"}
    said = {"role": "assistant", "content": "Yes."}
    beta = OLD | {"anthropic-beta": "mid-conversation-system-clear-at-2026-08-21"}
    for before, engine in (
        ([one, note], [one, kept]),
        ([one, note, said, one], [one, said, one]),
        ([one, note, one], [{"role": "user", "content": "one\n\none"}]),
        ([one, note | {"clear_at": "never"}, said, one], [one, kept, said, one]),
        ([one, note | {"clear_at": None}, said, one], [one, kept, said, one]),
        ([one, said, one, note], [one, said, one, kept]),
    ):
        asked, compat = gate.sent(beta, messages=before)
        assert (asked["messages"], compat) == (engine, "")
    # A turn that only answers a tool call is a user message too.
    answer = {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "a"}]}
    asked, _ = gate.sent(messages=[one, note, CALL, answer])
    assert [message["role"] for message in asked["messages"]] == ["user", "assistant", "tool"]


def test_a_tool_change_in_a_system_message_is_left_out_and_named(gate):
    tool = {"type": "tool_reference", "name": "get_weather"}
    change = [{"type": "tool_addition", "tool": tool}, {"type": "tool_removal", "tool": tool}]
    text = [{"type": "text", "text": "Be brief."}]
    for blocks, left in (
        (change, []),
        (change + text, [{"role": "system", "content": "Be brief."}]),
    ):
        asked, compat = gate.sent(messages=[USER, {"role": "system", "content": blocks}])
        assert asked["messages"][1:] == left
        assert compat == "ignored=tool_addition,tool_removal"


def test_a_trailing_assistant_turn_is_asked_to_be_continued(gate):
    gate.engine.server.owner = "sglang"
    turns = [*ASK["messages"], {"role": "assistant", "content": "The answer is"}]
    asked, compat = gate.sent(messages=turns)
    assert asked["continue_final_message"] is True
    assert compat == "mapped=prefill"
    turns[-1] = {"role": "assistant", "content": "The answer is "}
    assert "trailing whitespace" in gate.refused(messages=turns)


def test_non_text_assistant_prefill_returns_invalid_request(gate):
    turns = [*ASK["messages"], {"role": "assistant", "content": "The answer is"}]
    assert gate.ask(messages=turns)[0] == 200
    before = len(gate.engine.generated)
    image = {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}
    found = {
        "type": "search_result",
        "source": "s",
        "title": "t",
        "content": [{"type": "image", "source": image}],
    }
    turns[-1]["content"] = [found]
    status, _, answer = gate.ask(messages=turns)
    assert (status, answer["type"], answer["error"]["type"]) == (
        400,
        "error",
        "invalid_request_error",
    )
    assert len(gate.engine.generated) == before


@pytest.mark.parametrize("content", ["", []])
def test_empty_final_assistant_prefill_reaches_the_engine(gate, content):
    gate.engine.server.owner = "sglang"
    turns = [*ASK["messages"], {"role": "assistant", "content": content}]
    asked, compat = gate.sent(messages=turns)
    assert asked["messages"][-1] == {"role": "assistant", "content": ""}
    assert asked["continue_final_message"] is True
    assert compat == "mapped=prefill"


def test_verified_thinking_only_assistant_turn_reaches_the_engine(gate):
    gate.engine.queue(completion({"reasoning_content": "The earlier plan"}))
    status, _, answer = gate.ask()
    assert status == 200 and answer["content"][0]["type"] == "thinking"
    turns = [
        *ASK["messages"],
        {"role": "assistant", "content": [answer["content"][0]]},
        {"role": "user", "content": "Go on"},
    ]
    asked, compat = gate.sent(messages=turns)
    assert asked["messages"][1:-1] == [
        {"role": "assistant", "content": "", "reasoning_content": "The earlier plan"}
    ]
    assert compat == ""


def test_a_started_answer_is_not_called_continued_on_an_older_ragon_serve(gate):
    # It reads no `continue_final_message`: its model sees one more user message.
    assert gate.engine.server.owner == "ragon-engine"
    gate.engine.server.tokenize = 404
    turns = [{"role": "user", "content": "Give JSON"}, {"role": "assistant", "content": "{"}]
    asked, compat = gate.sent(messages=turns)
    assert asked["messages"] == turns
    assert compat == "ignored=prefill"
    gate.service.claude.found = None  # as a minute later, after an update of the engine
    gate.engine.server.tokenize = 200
    asked, compat = gate.sent(messages=turns)
    assert asked["continue_final_message"] is True
    assert compat == "mapped=prefill"


@pytest.mark.parametrize("order", [(0, 1, 2), (2, 0, 1), (2, 1, 0)])
def test_tool_results_in_any_order_reach_the_engine_in_the_order_of_the_calls(gate, order):
    cities = [("toolu_z", "Oslo", "4 C"), ("toolu_a", "Rome", "30 C"), ("toolu_m", "Bonn", "9 C")]
    calls = [
        {"type": "tool_use", "id": call, "name": "get_weather", "input": {"city": city}}
        for call, city, _ in cities
    ]
    results = [
        {"type": "tool_result", "tool_use_id": call, "content": degrees}
        for call, _, degrees in (cities[place] for place in order)
    ]
    # Text between the results stays behind them, as before.
    results.insert(1, {"type": "text", "text": "Which is warmest?"})
    asked, _ = gate.sent(
        messages=[
            *ASK["messages"],
            {"role": "assistant", "content": calls},
            {"role": "user", "content": results},
        ]
    )
    assert asked["messages"][2:] == [
        *(
            {"role": "tool", "tool_call_id": call, "content": degrees}
            for call, _, degrees in cities
        ),
        {"role": "user", "content": "Which is warmest?"},
    ]


@pytest.mark.parametrize("split", [False, True])
def test_a_duplicate_tool_result_is_rejected_before_forwarding(gate, split):
    first = {"type": "tool_result", "tool_use_id": "a", "content": "first result"}
    again = {**first, "content": "second result"}
    blocks = [[first], [again]] if split else [[first, again]]
    messages = [USER, CALL, *({"role": "user", "content": group} for group in blocks)]
    status, _, body = gate.ask(messages=messages)
    assert status == 400, body
    assert body["error"]["type"] == "invalid_request_error"
    assert "duplicate" in body["error"]["message"]
    assert gate.engine.generated == []


def test_sampling_and_the_output_format_reach_the_engine(gate):
    schema = {"type": "object", "properties": {"a": {"type": "integer"}}}
    asked, compat = gate.sent(
        temperature=0.5,
        top_p=0.9,
        top_k=5,
        output_config={"effort": "low", "format": {"type": "json_schema", "schema": schema}},
    )
    assert (asked["temperature"], asked["top_p"], asked["top_k"]) == (0.5, 0.9, 5)
    assert asked["response_format"]["json_schema"]["schema"] == schema
    assert asked["chat_template_kwargs"] == {"reasoning_effort": "low"}
    assert compat == "mapped=output_config.format,output_config.effort"


def test_what_the_node_lacks_is_answered_and_named(gate):
    cached = {"type": "text", "text": "ping", "cache_control": {"type": "ephemeral"}}
    asked, compat = gate.sent(
        messages=[
            {"role": "user", "content": [cached, {"type": "container_upload", "file_id": "f"}]}
        ],
        metadata={"user_id": "someone"},
        service_tier="auto",
        mcp_servers=[],
        tools=[{"type": "code_execution_20260521", "name": "code_execution"}],
        **{"a\r\nx-evil: 1": 1},
    )
    assert asked["messages"] == [{"role": "user", "content": "ping"}]
    assert "tools" not in asked and "someone" not in json.dumps(asked)
    assert set(compat.removeprefix("ignored=").split(",")) == {
        "cache_control",
        "container_upload",
        "metadata",
        "service_tier",
        "mcp_servers",
        "code_execution_20260521",
        "other",
    }


@pytest.mark.parametrize("field", ["temperature", "top_p", "top_k"])
def test_the_current_version_refuses_sampling_the_older_one_serves(gate, field):
    assert field in gate.refused(NEW, **{field: 1})
    assert gate.sent(OLD, **{field: 1})[0][field] == 1


def test_the_current_version_refuses_citations_and_assistant_documents(gate):
    document = {
        "type": "document",
        "source": {"type": "text", "data": "D", "media_type": "text/plain"},
    }
    cited = {"type": "text", "text": "x", "citations": [{"type": "char_location"}]}
    found = {
        "type": "search_result",
        "source": "s",
        "title": "t",
        "content": [{"type": "text", "text": "body"}],
        "citations": {"enabled": True},
    }
    for block in (cited, found):
        messages = [{"role": "user", "content": [block]}]
        assert "citations" in gate.refused(NEW, messages=messages)
        assert "citations" in gate.sent(OLD, messages=messages)[1]
    gate.sent(
        NEW, messages=[{"role": "user", "content": [found | {"citations": {"enabled": False}}]}]
    )
    messages = [
        ASK["messages"][0],
        {"role": "assistant", "content": [document]},
        ASK["messages"][0],
    ]
    assert "document" in gate.refused(NEW, messages=messages)
    assert "D" in gate.sent(OLD, messages=messages)[0]["messages"][1]["content"]


USER = ASK["messages"][0]
CALL = {"role": "assistant", "content": [{"type": "tool_use", "id": "a", "name": "n", "input": {}}]}
BAD = [
    ({"max_tokens": None}, "max_tokens: Field required"),
    ({"max_tokens": 0}, "max_tokens"),
    ({"max_tokens": True}, "max_tokens"),
    ({"model": None}, "model"),
    ({"stream": "yes"}, "stream"),
    ({"messages": None}, "messages: Field required"),
    ({"messages": []}, "at least one message"),
    ({"messages": ["x"]}, "messages.0"),
    ({"messages": [{"role": "tool", "content": "x"}]}, "messages.0.role"),
    ({"messages": [{"role": "user", "content": 5}]}, "messages.0.content"),
    ({"messages": [{"role": "user", "content": [{"text": "x"}]}]}, "messages.0.content.0.type"),
    ({"messages": [{"role": "user", "content": [{"type": "text", "text": ""}]}]}, "non-empty"),
    ({"messages": [{"role": "user", "content": ""}, USER]}, "non-empty"),
    ({"messages": [{"role": "user", "content": ""}]}, "no content"),
    ({"messages": [USER, CALL]}, "without `tool_result`"),
    ({"messages": [USER, CALL, USER]}, "without `tool_result`"),
    (
        {"messages": [{"role": "user", "content": [{"type": "tool_result", "tool_use_id": "z"}]}]},
        "unexpected `tool_use_id`",
    ),
    (
        {"messages": [{"role": "user", "content": [{"type": "image", "source": {}}]}]},
        "image.source",
    ),
    ({"messages": [{"role": "user", "content": [{"type": "document"}]}]}, "document.source"),
    ({"system": 4}, "system"),
    ({"system": [{"type": "image"}]}, "system"),
    ({"system": [{"type": "tool_addition"}]}, "system"),
    ({"messages": [USER, {"role": "system", "content": [{"type": "image"}]}]}, "system"),
    ({"messages": [USER, {"role": "system", "content": "a", "clear_at": "now"}]}, "1.clear_at"),
    ({"messages": [USER | {"clear_at": "never"}]}, "messages.0.clear_at"),
    ({"stop_sequences": "x"}, "stop_sequences"),
    ({"stop_sequences": [" "]}, "stop_sequences"),
    ({"temperature": 1.5}, "temperature"),
    ({"temperature": True}, "temperature"),
    ({"output_config": {"format": {"type": "xml"}}}, "output_config.format"),
    ({"tools": {}}, "tools"),
    ({"tools": [{"name": "a b", "input_schema": {"type": "object"}}]}, "tools.0.name"),
    ({"tools": [{"name": "a"}]}, "tools.0.input_schema"),
    ({"tools": [TOOL, TOOL]}, "unique"),
    ({"tool_choice": {"type": "auto"}}, "tool_choice"),
    ({"tools": [TOOL], "tool_choice": {"type": "tool", "name": "other"}}, "tool_choice.name"),
    ({"tools": [TOOL], "tool_choice": {"type": "maybe"}}, "tool_choice.type"),
]


@pytest.mark.parametrize(("fields", "words"), BAD)
def test_a_malformed_request_is_refused_as_the_api_refuses_it(gate, fields, words):
    assert words in gate.refused(**fields)


@pytest.mark.parametrize("body", [b"", b"{", b"[]", b"[" * 100_000])
def test_a_body_that_is_no_json_object_is_refused(gate, body):
    status, _, answer = gate.call("POST", "/v1/messages", body, OLD)
    assert (status, answer["error"]["type"]) == (400, "invalid_request_error")


# -- documents (CL-49) -----------------------------------------------------------------------------


def document(source, **fields):
    return [{"role": "user", "content": [{"type": "document", "source": source, **fields}]}]


def test_text_and_block_documents_are_given_as_text(gate):
    plain = {"type": "text", "media_type": "text/plain", "data": "The fact."}
    asked, compat = gate.sent(
        messages=document(plain, title="Facts", context="c", citations={"enabled": True})
    )
    assert asked["messages"][0]["content"] == (
        "<document>\n<title>Facts</title>\nThe fact.\n</document>"
    )
    assert compat == "ignored=citations,context; mapped=document"
    blocks = {"type": "content", "content": [{"type": "text", "text": "Block."}]}
    assert "Block." in gate.sent(messages=document(blocks))[0]["messages"][0]["content"]


def pdf_source(text="Ragon reads PDF pages"):
    canvas = pytest.importorskip("reportlab.pdfgen.canvas")
    out = io.BytesIO()
    page = canvas.Canvas(out)
    for line in (text, "Second page"):
        page.drawString(72, 700, line)
        page.showPage()
    page.save()
    data = base64.b64encode(out.getvalue()).decode()
    return {"type": "base64", "media_type": "application/pdf", "data": data}


def test_a_pdf_is_read_by_a_process_of_its_own(gate):
    raw = pytest.importorskip("pypdfium2_raw")
    library = next(Path(raw.__file__).parent.glob("*pdfium.*"))
    shutil.copyfile(library, gate.state / "libpdfium.so")
    asked, compat = gate.sent(messages=document(pdf_source()))
    assert "Ragon reads PDF pages\n\nSecond page" in asked["messages"][0]["content"]
    assert compat == "mapped=document"
    broken = {"type": "base64", "media_type": "application/pdf", "data": "aGVsbG8="}
    asked, compat = gate.sent(messages=document(broken))
    assert "could not be read" in asked["messages"][0]["content"]
    assert compat == "ignored=document"


def test_a_pdf_without_the_reader_is_named_and_said_to_the_model(gate):
    asked, compat = gate.sent(messages=document(pdf_source()))
    assert "could not be read" in asked["messages"][0]["content"]
    assert compat == "ignored=document"
    bad = {"type": "base64", "media_type": "application/pdf", "data": "*"}
    assert "base64" in gate.refused(messages=document(bad))


# -- model names and the list (§3.4, §3.5) ---------------------------------------------------------


@pytest.mark.parametrize("name", ["claude-opus-5-6", "claude-new-9", "sonnet", "opus[1m]", "ragon"])
def test_every_claude_name_and_node_alias_is_served_by_the_node_model(gate, name):
    status, headers, body = gate.ask(model=name)
    assert (status, body["model"], headers["ragon-served-model"]) == (200, MODEL, MODEL)
    assert headers["ragon-compat"] == "mapped=model"
    assert gate.engine.generated[-1]["model"] == MODEL


@pytest.mark.parametrize("name", ["模型+x", "base+é", "a:b\r\nset-cookie: x=1", "a+b\n", "a+\x7f"])
def test_a_name_no_header_can_carry_is_not_found(gate, name):
    before = len(gate.engine.generated)
    status, headers, body = gate.ask(model=name)
    assert (status, body["error"]) == (
        404,
        {"type": "not_found_error", "message": f"model: {name}"},
    )
    assert "ragon-served-model" not in headers and "set-cookie" not in headers
    assert len(gate.engine.generated) == before


def test_an_adapters_name_is_not_found_where_no_adapter_is_served(gate):
    """#1706: an engine started without adapters answers any name with the base; never here."""
    before = len(gate.engine.generated)
    status, _, body = gate.ask(model=f"{MODEL}+rust")
    assert (status, body["type"], body["error"]["type"]) == (404, "error", "not_found_error"), body
    assert "is not installed on this node" in body["error"]["message"]
    assert len(gate.engine.generated) == before


def test_an_unknown_name_is_not_found(gate):
    status, _, body = gate.ask(model="gpt-unknown")
    assert (status, body["error"]) == (
        404,
        {"type": "not_found_error", "message": "model: gpt-unknown"},
    )


def test_the_model_list_in_both_shapes(gate):
    for headers in (OLD, NEW, {"x-api-key": "k"}):
        status, _, body = gate.call("GET", "/v1/models", headers=headers)
        assert status == 200
        first = body["data"][0]
        assert (first["type"], first["id"], first["lifecycle"]) == ("model", MODEL, "active")
        assert (first["max_input_tokens"], first["created_at"]) == (WINDOW, "2026-01-01T00:00:00Z")
        assert (body["first_id"], body["has_more"]) == (MODEL, False)
        assert body["last_id"] == body["data"][-1]["id"]
    assert "object" in gate.call("GET", "/v1/models")[2]  # no Claude header: as before


def test_the_model_list_pages(gate):
    names = [row["id"] for row in gate.call("GET", "/v1/models", headers=OLD)[2]["data"]]
    page = gate.call("GET", "/v1/models?limit=1", headers=OLD)[2]
    assert ([row["id"] for row in page["data"]], page["has_more"]) == (names[:1], True)
    page = gate.call("GET", f"/v1/models?after_id={names[0]}", headers=OLD)[2]
    assert [row["id"] for row in page["data"]] == names[1:]
    page = gate.call("GET", f"/v1/models?limit=1&before_id={names[2]}", headers=OLD)[2]
    assert ([row["id"] for row in page["data"]], page["has_more"]) == (names[1:2], True)
    page = gate.call("GET", "/v1/models?lifecycle[]=retired", headers=OLD)[2]
    assert (page["data"], page["first_id"], page["has_more"]) == ([], None, False)
    for query in ("limit=0", "limit=x", "after_id=no", "lifecycle=old", "after_id=a&before_id=b"):
        status, _, body = gate.call("GET", f"/v1/models?{query}", headers=OLD)
        assert (status, body["error"]["type"]) == (400, "invalid_request_error"), query


def test_one_model_by_its_own_and_by_a_claude_name(gate):
    for name in (MODEL, "claude-opus-5-6"):
        status, _, body = gate.call("GET", f"/v1/models/{name}", headers=NEW)
        assert (status, body["id"], body["display_name"]) == (200, name, MODEL)
        assert body["max_input_tokens"] == WINDOW
    assert gate.call("GET", "/v1/models/nope", headers=NEW)[0] == 404


# -- errors (§7.3) ---------------------------------------------------------------------------------


def test_routes_the_node_does_not_serve(gate):
    status, _, body = gate.call("POST", "/v1/messages/batches", {}, OLD)
    assert (status, body["error"]["type"]) == (404, "not_found_error")
    assert "/v1/messages/batches" in body["error"]["message"]
    status, _, body = gate.call("GET", "/v1/messages", headers=OLD)
    assert (status, body["error"]["type"]) == (405, "invalid_request_error")
    status, _, body = gate.ask({**OLD, "anthropic-version": "2020-01-01"})
    assert (status, body["error"]["type"]) == (400, "invalid_request_error")
    # The two prefixes are whole path parts: another route is not taken for a Claude one.
    refused = gate.call("POST", "/v1/messagesx", {}, OLD)[2]
    assert (refused["error"]["code"], "type" in refused) == ("unknown_url", False)


RAGON_LONG = (
    "This model's maximum context length is 4096 tokens. However, your request has 5000 input "
    "tokens. Please reduce the length of the messages."
)
SGLANG_LONG = "The input (5000 tokens) is longer than the model's context length (4096 tokens)."
SGLANG_TOTAL = (
    "Requested token count exceeds the model's maximum context length of 4096 tokens. You "
    "requested a total of {} tokens: {} tokens from the input messages and {} tokens for the "
    "completion. Please reduce the number of tokens."
)


@pytest.mark.parametrize("words", [RAGON_LONG, SGLANG_LONG, SGLANG_TOTAL.format(5064, 5000, 64)])
def test_a_prompt_that_does_not_fit(gate, words):
    gate.engine.queue({"error": {"message": words}}, 400)
    status, _, body = gate.ask()
    assert (status, body["error"]) == (
        400,
        {
            "type": "invalid_request_error",
            "message": "prompt is too long: 5000 tokens > 4096 maximum",
        },
    )


def test_a_limit_past_the_window_is_cut_to_what_is_left(gate):
    gate.engine.queue({"message": SGLANG_TOTAL.format(12000, 4000, 8000)}, 400)
    gate.engine.queue(completion(finish="length", usage={"completion_tokens": 96}))
    status, _, body = gate.ask(max_tokens=8000)
    assert (status, body["stop_reason"]) == (200, "model_context_window_exceeded")
    assert [asked["max_tokens"] for asked in gate.engine.generated] == [8000, 96]


@pytest.mark.parametrize(
    ("status", "expected"),
    [
        (400, (400, "invalid_request_error")),
        (500, (500, "api_error")),
        (503, (529, "overloaded_error")),
    ],
)
def test_the_engines_errors_in_the_api_shape(gate, status, expected):
    gate.engine.queue({"error": {"message": "words"}}, status)
    got, headers, body = gate.ask()
    assert (got, body["error"]["type"]) == expected
    assert ("retry-after" in headers) is (expected[0] == 529)
    assert ("words" in body["error"]["message"]) is (status == 400), "a fault's words are not shown"


DOOR_ERRORS = [
    GroupEndpointError.overloaded(120),
    GroupEndpointError.user_sessions(4, 120),
    GroupEndpointError.all_held("New disk."),
]


@pytest.mark.parametrize("error", DOOR_ERRORS, ids=lambda error: error.body["error"]["code"])
def test_the_clusters_door_is_heard_in_its_own_words(gate, error):
    gate.engine.queue(error.body, error.status)
    status, headers, body = gate.ask()
    assert (status, headers["x-should-retry"]) == (529, "true")
    said = error.body["error"]["message"]
    assert body["error"] == {"type": "overloaded_error", "message": said}


def test_a_prompt_that_fits_no_node(gate):
    error = GroupEndpointError.context_length_exceeded(4096)
    gate.engine.queue(error.body, error.status)
    status, _, body = gate.ask()
    assert (status, body["error"]["type"]) == (400, "invalid_request_error")
    assert body["error"]["message"].startswith("prompt is too long: ")
    assert "4096 tokens" in body["error"]["message"]


def test_an_engine_that_is_down_is_overloaded(gate):
    gate.ask()  # the served ids are known now, so the generation call itself fails
    gate.engine.stop()
    for _ in range(2):
        status, headers, body = gate.ask()
        assert (status, body["error"]["type"], headers["retry-after"]) == (
            529,
            "overloaded_error",
            "30",
        )
        gate.service.ids_at = 0.0  # and with the ids forgotten, as after a gate's own restart


def test_a_benchmark_run_is_told_at_once(gate):
    run = {"run": "r", "heartbeat": time.time(), "networks": ["10.200.0.0/16"]}
    (gate.state / "run.json").write_text(json.dumps(run))
    assert gate.service.state(str(gate.state))["state"] == "closed"
    status, _, body = gate.ask()
    assert "benchmark" in body["error"]["message"]
    assert (status, body["error"]["type"]) == (403, "permission_error")
    assert gate.engine.generated == []


def test_sign_in_is_the_gates_own(gate):
    version = {"anthropic-version": "2023-06-01"}
    for _ in range(2):
        status, _, body = gate.ask(version)
        assert (status, body["type"]) == (401, "error")
        assert body["error"]["type"] == "authentication_error"
        assert gate.engine.generated == []
        assert gate.call("GET", "/v1/models", headers=version)[0] == 200  # the list stays open
        (gate.state / "auth.json").write_text('{"enforce": true}')  # which changes nothing here


def test_a_body_over_the_api_limit(gate):
    with socket.create_connection(("127.0.0.1", gate.port), timeout=10) as client:
        client.sendall(
            b"POST /v1/messages HTTP/1.1\r\nHost: x\r\n" + SIGNED + b"Expect: 100-continue\r\n"
            b"Content-Length: 33554433\r\n\r\n"
        )
        answer = client.makefile("rb").read()
    assert answer.startswith(b"HTTP/1.1 413 ")
    assert b'"request_too_large"' in answer


def test_a_client_that_waits_for_100_continue_is_told_to_send(gate):
    body = json.dumps(ASK).encode()
    with socket.create_connection(("127.0.0.1", gate.port), timeout=10) as client:
        client.sendall(
            b"POST /v1/messages HTTP/1.1\r\nHost: x\r\n" + SIGNED + b"Expect: 100-continue\r\n"
            b"Content-Length: %d\r\n\r\n" % len(body)
        )
        assert client.recv(64) == b"HTTP/1.1 100 Continue\r\n\r\n"
        client.sendall(body)
        assert client.makefile("rb").read().startswith(b"HTTP/1.1 200 OK")


def test_a_client_that_leaves_ends_the_engines_request(gate):
    gate.engine.queue(None, 0)
    body = json.dumps(ASK).encode()
    client = socket.create_connection(("127.0.0.1", gate.port), timeout=10)
    client.sendall(
        b"POST /v1/messages HTTP/1.1\r\n%bContent-Length: %d\r\n\r\n" % (SIGNED, len(body))
    )
    client.sendall(body)
    deadline = time.time() + 10
    while not gate.engine.generated and time.time() < deadline:
        time.sleep(0.01)
    client.close()
    assert gate.engine.left.wait(1.0)  # within one second (CL-10)


def test_the_job_and_the_callers_cache_scope_reach_the_engine(gate):
    gate.ask({**OLD, "x-ragon-job": "job-7", "x-ragon-share-scope": "repo", "x-other": "1"})
    headers = {name.lower(): value for name, value in gate.engine.seen[-1][1].items()}
    assert headers["x-ragon-job"] == "job-7"
    assert re.fullmatch("[0-9a-f]{32}", headers["x-ragon-share-scope"])  # of this user and "repo"
    assert "x-api-key" not in headers and KEY not in str(headers)
    assert "x-other" not in headers and "anthropic-version" not in headers
    deadline = time.time() + 5
    while not any(line.startswith("usage ") for line in gate.lines) and time.time() < deadline:
        time.sleep(0.01)
    (line,) = [line for line in gate.lines if line.startswith("usage ")]
    assert line.endswith('"generated":3,"prompt":12,"cached":8}') and '"user":"t-test"' in line


# -- the case table (CA0) and the container --------------------------------------------------------


def test_every_top_level_field_of_the_reference_is_served_or_named(gate):
    """Each optional body field of the CA0 table has an effect or an entry in `ragon-compat`."""
    with (CASES / "scopes.tsv").open(encoding="utf-8", newline="") as file:
        scopes = {
            row["scope_id"]
            for row in csv.DictReader(file, delimiter="\t")
            if row["vendor"] == "claude"
            and row["scope"].startswith("POST /v1/messages")
            and row["scope"].partition("?")[0] == "POST /v1/messages"
        }
    with (CASES / "cases.tsv").open(encoding="utf-8", newline="") as file:
        fields = {
            row["case"]: row["target"]
            for row in csv.DictReader(file, delimiter="\t")
            if (row["vendor"], row["kind"]) == ("claude", "body")
            and "." not in row["case"]
            and scopes & set(row["scope_ids"].split(","))
        }
    assert {"messages", "service_tier", "fallbacks"} <= set(fields)
    served = {
        "max_tokens",
        "messages",
        "model",
        "stop_sequences",
        "stream",
        "system",
        "temperature",
    }
    served |= {"tool_choice", "tools", "top_k", "top_p", "output_config", "thinking"}
    named = set(fields) - served
    assert not [name for name in named if fields[name] == "works"]
    for name in sorted(named):
        assert gate.sent(**{name: {}})[1] == f"ignored={name}"


def test_the_copied_files_serve_the_routes_as_the_container_runs_them(claim, tmp_path, monkeypatch):
    """`ModelGate.start` copies every file the switched-on gate needs, and they run on their own."""
    folder = tmp_path / "gate"
    monkeypatch.setattr(model_gate, "GATE_DIR", folder)
    monkeypatch.setattr(model_gate.ModelGate, "stage_tls", classmethod(lambda cls: None))
    monkeypatch.setattr(model_gate.ModelGate, "remove", classmethod(lambda cls, port: None))
    monkeypatch.setattr(model_gate.ModelGate, "app_server_launcher", classmethod(lambda cls: None))
    monkeypatch.setattr(model_gate.subprocess, "run", lambda *_, **__: None)
    assert model_gate.ModelGate.start(8000, "image") is False  # no container here: files only
    (folder / "node.json").write_text('{"claude_api": true}')
    engine = RecordedEngine().start()
    port = claim()
    store = AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=id)
    user = store.create_user("t-alice", "correct horse battery")
    key = store.mint_key("t-alice", "work")
    accounts = AccountsService.server(AccountsService.build(store), port=0)
    threading.Thread(target=accounts.serve_forever, daemon=True).start()
    # As its file run on its own does, but with these accounts and never this machine's.
    code = with_accounts(folder, accounts.server_address[1])
    command = [sys.executable, "-I", "-S", "-c", code]
    command += ["--listen", f"127.0.0.1:{port}", "--upstream", f"127.0.0.1:{engine.port}"]
    process = subprocess.Popen([*command, "--state", str(folder)], cwd=tmp_path)
    try:
        deadline = time.time() + 20
        while True:
            try:
                client = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
                client.request("POST", "/v1/messages", json.dumps(ASK), {"x-api-key": key})
                answer = client.getresponse()
                break
            except ConnectionError:
                assert process.poll() is None and time.time() < deadline
                time.sleep(0.05)
        assert answer.status == 200
        assert json.loads(answer.read())["content"][0]["text"] == REPLY
        used = folder / "runtime" / "key-usage.json"
        while not used.is_file():
            assert time.time() < deadline
            time.sleep(0.05)
        assert store.key_references(user["user_id"])["work"] in used.read_text()
    finally:
        end_process(process)
        accounts.shutdown()
        accounts.server_close()
        engine.stop()


def test_pdfium_is_copied_only_with_the_switch_and_the_index(tmp_path, monkeypatch):
    from dreamference.node.node_settings import NodeSettings
    from dreamference.runner import docs_index_setup

    monkeypatch.setattr(model_gate, "GATE_DIR", tmp_path)
    library = tmp_path / "index"
    monkeypatch.setattr(docs_index_setup, "DOCS_LIB_DIR", str(library))
    target = tmp_path / "libpdfium.so"
    for switch, indexed in ((True, False), (True, True), (False, True)):
        monkeypatch.setattr(NodeSettings, "claude_api", classmethod(lambda cls, on=switch: on))
        library.mkdir(exist_ok=True)
        if indexed:
            (library / "libpdfium.so").write_bytes(b"pdfium")
        model_gate.ModelGate.copy_pdf_library()
        assert target.exists() is (switch and indexed)


def test_a_name_from_the_request_cannot_break_the_header():
    from dreamference.vllm_server.model_gate_claude import ClaudeNotes

    notes = ClaudeNotes()
    for name in ("a,b", "a; mapped=x", "é", "x" * 65, *(f"n{index}" for index in range(99))):
        notes.ignore(name)
    ((_, value),) = notes.header()
    assert value.startswith("ignored=other,n0,") and value.isascii() and len(value) < 400
    assert Claude.served_model("claude-x", {}) is None


@pytest.mark.parametrize("failed", [False, True])
def test_messages_counters_record_the_local_outcome(gate, failed):
    if failed:
        gate.engine.queue({"error": {"message": "fixture"}}, 503)
    assert gate.ask()[0] == (529 if failed else 200)
    status, _, counters = gate.call("GET", "/ragon/benchmark-counters")
    assert status == 200
    assert counters["requests_started_total"] == 1
    assert counters["requests_succeeded_total"] == int(not failed)
    assert counters["requests_failed_total"] == int(failed)
