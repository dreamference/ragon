"""The OpenAI routes' gaps (specs/DREAMFERENCE_RAGON_CLAUDE_API.md §10.5, CA16).

A real gate on loopback in front of a recorded engine: what the node lacks is left out of the
engine's request and named in `ragon-compat`, never refused.
"""

import csv
import http.client
import json
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).parent / "fixtures"))
from recorded_engine import MODEL, chunks, completion
from test_model_gate_claude import Gate

from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server import model_gate, model_gate_openai
from dreamference.vllm_server.model_gate_service import ModelGateService

CHAT = "/v1/chat/completions"
RESPONSES = "/v1/responses"
USER = [{"role": "user", "content": "ping"}]
ADD = {"name": "add", "parameters": {"type": "object", "properties": {"a": {"type": "integer"}}}}
CALL = {"id": "c1", "type": "function", "function": {"name": "add", "arguments": '{"a": 1}'}}
TABLES = Path(__file__).parent / "fixtures" / "gate_ca0"
# Request fields the table does not call served and the engine reads all the same.
READ_BY_THE_ENGINE = {
    CHAT: {
        "function_call",
        "functions",
        "logprobs",
        "n",
        "presence_penalty",
        "prompt_cache_key",
        "reasoning_effort",
        "seed",
        "top_logprobs",
    },
    RESPONSES: {"prompt_cache_key", "reasoning"},
}


class OpenaiGate(Gate):
    """The gate of the Messages tests with the OpenAI switch in its place."""

    def switch(self, value):
        self.state.mkdir(exist_ok=True)
        (self.state / "node.json").write_text(json.dumps({"openai_api_gaps": value}))

    def chat(self, **fields):
        """The engine's request, the note and the answer of one chat request that must be served."""
        asked = {"model": MODEL, "messages": USER, **fields}
        status, headers, body = self.call("POST", CHAT, asked)
        assert status == 200, body
        return self.engine.generated[-1], headers.get("ragon-compat"), body

    def respond(self, **fields):
        """The same for the Responses route."""
        text = {"type": "output_text", "text": "pong", "annotations": []}
        message = {"id": "m", "type": "message", "role": "assistant", "status": "completed"}
        self.engine.server.responses = lambda body: [{**message, "content": [text]}]
        asked = {"model": MODEL, "input": "ping", **fields}
        status, headers, body = self.call("POST", RESPONSES, asked)
        assert status == 200, body
        return self.engine.seen[-1][2], headers.get("ragon-compat"), body

    def lines_of(self, **fields):
        """The chunks of a streamed chat answer, and the raw text."""
        client = http.client.HTTPConnection("127.0.0.1", self.port, timeout=20)
        asked = {"model": MODEL, "messages": USER, "stream": True, **fields}
        client.request("POST", CHAT, json.dumps(asked))
        text = client.getresponse().read().decode()
        client.close()
        data = [line[6:] for line in text.split("\n") if line.startswith("data: ")]
        return [json.loads(each) for each in data if each != "[DONE]"], text


def start(tmp_path, monkeypatch, value):
    running = OpenaiGate(tmp_path / "gate", value)
    monkeypatch.setattr(
        ModelGateService, "log", classmethod(lambda cls, line: running.lines.append(line))
    )
    return running


@pytest.fixture
def gate(tmp_path, monkeypatch):
    running = start(tmp_path, monkeypatch, True)
    yield running
    running.stop()


@pytest.fixture
def off(tmp_path, monkeypatch):
    running = start(tmp_path, monkeypatch, False)
    yield running
    running.stop()


# -- the switch ------------------------------------------------------------------------------------


def test_the_switch_is_off_by_default_and_reaches_the_gate(tmp_path, monkeypatch):
    monkeypatch.setenv("HOME", str(tmp_path))
    settings = tmp_path / ".config" / "dreamference" / "config.toml"
    settings.parent.mkdir(parents=True)
    assert "openai_api_gaps" not in model_gate.ModelGate.node_info()
    for text, expected in (("false", False), ('"true"', False), ("true", True)):
        settings.write_text(f"[features]\nopenai_api_gaps = {text}\n")
        assert NodeSettings.openai_api_gaps() is expected
        assert model_gate.ModelGate.node_info().get("openai_api_gaps", False) is expected
    assert "model_gate_openai.py" in [path.name for path in model_gate.CLAUDE_SOURCES]


def test_with_the_switch_off_a_request_goes_on_as_before(off):
    tools = [{"type": "function", "function": ADD}, {"type": "custom", "custom": {"name": "x"}}]
    asked = {"logit_bias": {"5": 1}, "verbosity": "low", "functions": [ADD], "tools": tools}
    sent, note, _ = off.chat(**asked)
    assert sent == {"model": MODEL, "messages": USER, **asked}
    assert note is None
    status, headers, body = off.call("POST", "/v1/moderations", {"input": "x"})
    assert (status, body["error"]["code"]) == (404, "unknown_url")  # not on the gate's list
    assert "x-request-id" not in headers


# -- the case table ----------------------------------------------------------------------------------


@pytest.mark.parametrize(
    ("route", "scopes"),
    [
        (CHAT, ("CreateChatCompletionRequest", "CreateModelResponseProperties")),
        (
            RESPONSES,
            ("CreateResponseProperties", "CreateModelResponseProperties", "ResponseProperties"),
        ),
    ],
)
def test_every_request_field_of_the_table_is_served_or_named(route, scopes):
    def rows(name):
        with (TABLES / name).open(encoding="utf-8", newline="") as table:
            yield from list(csv.reader(table, delimiter="\t", quoting=csv.QUOTE_NONE))[1:]

    wanted = {f"schemas/{name}" for name in (*scopes, "ModelResponseProperties")}
    ids = {row[0] for row in rows("scopes.tsv") if row[1] == "openai" and row[2] in wanted}
    assert len(ids) == len(wanted)
    gaps = set()
    for vendor, kind, path, target, scope in (row[:5] for row in rows("cases.tsv")):
        field = path.rpartition("/")[2] if path.count("/") in (1, 3) else ""
        top = path.count("/") == 1 or path.startswith("/allOf/")
        if vendor == "openai" and kind == "field" and top and ids & set(scope.split(",")):
            gaps |= {field} if field and target != "works" else set()
    named = set(model_gate_openai.IGNORED[route])
    assert len(gaps) > 15
    assert gaps - named - READ_BY_THE_ENGINE[route] == set()
    assert named & READ_BY_THE_ENGINE[route] == set()


@pytest.mark.parametrize("route", [CHAT, RESPONSES])
def test_each_ignored_field_is_left_out_and_named(gate, route):
    ask = gate.chat if route == CHAT else gate.respond
    for name in model_gate_openai.IGNORED[route]:
        sent, note, _ = ask(**{name: {"some": "thing"}})
        assert (name in sent, note) == (False, f"ignored={name}")


def test_a_value_that_asks_for_nothing_is_not_named(gate):
    quiet = {"store": False, "service_tier": "auto", "metadata": {}, "user": None}
    _, note, _ = gate.chat(**quiet, modalities=["text"], frequency_penalty=0, logit_bias={})
    assert note is None
    _, note, _ = gate.respond(**quiet, truncation="disabled", background=False, include=[])
    assert note is None


def test_what_the_engine_reads_is_passed_unchanged(gate):
    asked = {"logprobs": True, "top_logprobs": 2, "seed": 7, "reasoning_effort": "low", "n": 2}
    asked |= {"stop": ["x"], "max_completion_tokens": 9, "prompt_cache_key": "k", "top_k": 3}
    asked |= {"response_format": {"type": "json_object"}, "parallel_tool_calls": False}
    sent, note, _ = gate.chat(**asked)
    assert sent == {"model": MODEL, "messages": USER, **asked}
    assert note is None


def test_an_engine_that_serves_the_penalty_and_the_bias_keeps_them(gate):
    gate.engine.server.owner = "sglang"
    sent, note, _ = gate.chat(frequency_penalty=0.5, logit_bias={"5": 1}, user="u")
    assert (sent["frequency_penalty"], sent["logit_bias"]) == (0.5, {"5": 1})
    assert note == "ignored=user"


def test_fields_inside_served_objects(gate):
    schema = {"type": "json_object"}
    sent, note, _ = gate.respond(
        reasoning={"effort": "high", "summary": "auto"}, text={"verbosity": "low", "format": schema}
    )
    assert (sent["reasoning"], sent["text"]) == ({"effort": "high"}, {"format": schema})
    assert note == "ignored=reasoning.summary,text.verbosity"
    sent, note, _ = gate.chat(stream_options={"include_obfuscation": True})
    assert "stream_options" not in sent and note == "ignored=stream_options.include_obfuscation"


# -- messages and input items ------------------------------------------------------------------------


def test_message_parts_the_model_cannot_read_are_named(gate):
    parts = [
        {"type": "text", "text": "a"},
        {"type": "input_audio", "input_audio": {"data": "", "format": "wav"}},
        {"type": "file", "file": {"file_id": "f"}},
        {"type": "image_url", "image_url": {"url": "data:image/png;base64,AA=="}},
    ]
    said = {"role": "assistant", "content": None, "refusal": "I will not.", "audio": {"id": "x"}}
    refused = {"role": "assistant", "content": [{"type": "refusal", "refusal": "No."}]}
    sent, note, _ = gate.chat(messages=[{"role": "user", "content": parts}, said, refused, *USER])
    assert sent["messages"] == [
        {"role": "user", "content": [parts[0], parts[3]]},
        {"role": "assistant", "content": "I will not."},
        {"role": "assistant", "content": [{"type": "text", "text": "No."}]},
        *USER,
    ]
    assert note == "ignored=messages.input_audio,messages.file,messages.audio"


def test_a_refusal_beside_content_is_kept_and_named(gate):
    """Both texts reach the model (CL-57); content the model cannot read leaves the refusal alone."""

    def replayed(content, refusal="I will not."):
        said = {"role": "assistant", "content": content, "refusal": refusal}
        sent, note, _ = gate.chat(messages=[*USER, said, *USER])
        assert sent["messages"][0] == sent["messages"][2] == USER[0]
        assert "refusal" not in sent["messages"][1]
        return sent["messages"][1]["content"], note

    part = {"type": "text", "text": "Half of it."}
    refused = {"type": "text", "text": "I will not."}
    named = "mapped=messages.refusal"
    assert replayed("Half of it.") == ("Half of it.\n\nI will not.", named)
    assert replayed([part]) == ([part, refused], named)
    assert replayed([{"type": "refusal", "refusal": "No."}]) == (
        [{"type": "text", "text": "No."}, refused],
        named,
    )
    assert replayed([{"type": "file", "file": {}}]) == ("I will not.", "ignored=messages.file")
    # Nothing was refused: no note. A refusal that is no text cannot be passed on.
    assert replayed("All.", None) == replayed("All.", "") == ("All.", None)
    assert replayed({"a": 1}) == ({"a": 1}, "ignored=messages.refusal")  # the engine's to refuse
    assert replayed("All.", {"a": 1}) == ("All.", "ignored=messages.refusal")


def test_input_items_the_node_cannot_read_are_named(gate):
    text = {"type": "input_text", "text": "a"}
    picture = {"type": "input_image", "image_url": "data:image/png;base64,AA=="}
    file = {"type": "input_file", "file_id": "f"}
    call = {"type": "function_call", "call_id": "1", "name": "add", "arguments": "{}"}
    result = {"type": "function_call_output", "call_id": "1", "output": [picture, file]}
    items = [
        {"role": "user", "content": [text, file, picture, {"type": "input_image", "file_id": "f"}]},
        {"type": "web_search_call", "id": "w", "status": "completed"},
        {"type": "item_reference", "id": "i"},
        call,
        result,
    ]
    sent, note, _ = gate.respond(input=items)
    assert sent["input"] == [
        {"role": "user", "content": [text, picture]},
        call,
        {**result, "output": [picture]},
    ]
    assert note == (
        "ignored=input.input_file,input.input_image.file_id,input.web_search_call,"
        "input.item_reference"
    )


# -- tools -------------------------------------------------------------------------------------------


def test_hosted_tools_are_left_out_and_named(gate):
    own = {"type": "function", "name": "add", "parameters": {}}
    free = {"type": "custom", "name": "patch"}
    hosted = [{"type": "web_search"}, {"type": "mcp", "server_label": "s"}]
    sent, note, _ = gate.respond(tools=[own, *hosted, free], tool_choice={"type": "web_search"})
    assert sent["tools"] == [own, free]
    assert "tool_choice" not in sent
    assert note == "ignored=tools.web_search,tools.mcp,tool_choice.web_search"
    sent, note, _ = gate.respond(tools=hosted, tool_choice="required")
    assert "tools" not in sent and "tool_choice" not in sent
    assert note == "ignored=tools.web_search,tools.mcp,tool_choice"


@pytest.mark.parametrize("choice", ["auto", "none", "required"])
def test_a_plain_choice_is_passed_unchanged(gate, choice):
    tools = [{"type": "function", "function": ADD}]
    sent, note, _ = gate.chat(tools=tools, tool_choice=choice)
    assert (sent["tools"], sent["tool_choice"], note) == (tools, choice, None)


def test_allowed_tools_becomes_the_shorter_list_and_its_mode(gate):
    chat = [{"type": "function", "function": {"name": name}} for name in ("a", "b")]
    rule = {"mode": "required", "tools": [chat[1]]}
    sent, note, _ = gate.chat(
        tools=chat, tool_choice={"type": "allowed_tools", "allowed_tools": rule}
    )
    assert (sent["tools"], sent["tool_choice"]) == ([chat[1]], "required")
    assert note == "mapped=tool_choice.allowed_tools"
    flat = [{"type": "function", "name": name} for name in ("a", "b")]
    choice = {"type": "allowed_tools", "mode": "auto", "tools": [flat[0]]}
    sent, _, _ = gate.respond(tools=flat, tool_choice=choice)
    assert (sent["tools"], sent["tool_choice"]) == ([flat[0]], "auto")


# -- the older `functions` ----------------------------------------------------------------------------


def test_functions_are_sent_as_tools_and_answered_as_function_call(gate):
    gate.engine.queue(completion({"content": None, "tool_calls": [CALL]}, "tool_calls"))
    past = [
        *USER,
        {"role": "assistant", "content": None, "function_call": CALL["function"]},
        {"role": "function", "name": "add", "content": "2"},
    ]
    sent, note, body = gate.chat(functions=[ADD], function_call={"name": "add"}, messages=past)
    assert sent["tools"] == [{"type": "function", "function": ADD}]
    assert sent["tool_choice"] == {"type": "function", "function": {"name": "add"}}
    assert "functions" not in sent and "function_call" not in sent
    asked, answered = sent["messages"][1:]
    assert asked["tool_calls"][0]["function"] == CALL["function"]
    assert answered == {
        "role": "tool",
        "content": "2",
        "tool_call_id": asked["tool_calls"][0]["id"],
    }
    assert note == "mapped=functions,function_call,messages.function_call,messages.function"
    choice = body["choices"][0]
    assert choice["finish_reason"] == "function_call"
    assert choice["message"]["function_call"] == CALL["function"]
    assert "tool_calls" not in choice["message"]


def test_functions_are_answered_as_function_call_in_a_stream(gate):
    first = {"index": 0, "id": "c", "type": "function"}
    gate.engine.queue(
        chunks(
            {"content": "so"},
            {"tool_calls": [{**first, "function": {"name": "add", "arguments": '{"a"'}}]},
            {"tool_calls": [{"index": 0, "function": {"arguments": ": 1}"}}]},
            finish="tool_calls",
        )
    )
    events, text = gate.lines_of(functions=[ADD])
    choices = [event["choices"][0] for event in events if event["choices"]]
    calls = [each["delta"].get("function_call") for each in choices]
    assert calls == [None, {"name": "add", "arguments": '{"a"'}, {"arguments": ": 1}"}, None]
    assert choices[-1]["finish_reason"] == "function_call"
    assert "tool_calls" not in text and text.rstrip().endswith("data: [DONE]")


def test_an_error_reaches_a_client_that_sent_functions(gate):
    gate.engine.queue({"error": {"message": "too long", "code": 400}}, status=400)
    asked = {"model": MODEL, "messages": USER, "functions": [ADD]}
    status, _, body = gate.call("POST", CHAT, asked)
    assert (status, body["error"]["message"]) == (400, "too long")


# -- routes, headers, odd requests -------------------------------------------------------------------


@pytest.mark.parametrize(
    ("method", "path"),
    [
        ("POST", "/v1/moderations"),
        ("GET", "/v1/files/f1"),
        ("POST", "/v1/images/generations"),
        ("GET", "/v1/responses/resp_1"),
        ("POST", "/v1/responses/resp_1/cancel?beta=true"),
        ("GET", "/v1/chat/completions/c1/messages"),
        ("GET", "/v1/organization/usage/completions"),
    ],
)
def test_a_route_the_node_lacks_answers_the_vendors_404(gate, method, path):
    seen = len(gate.engine.seen)
    status, _, body = gate.call(method, path, {"a": 1} if method == "POST" else None)
    assert (status, body["error"]["type"]) == (404, "invalid_request_error")
    assert (body["error"]["code"], "param" in body["error"]) == ("unknown_url", True)
    assert len(gate.engine.seen) == seen


@pytest.mark.parametrize(
    "path", [CHAT, RESPONSES, "/v1/completions", "/v1/embeddings", "/v1/models", "/v1/audio/speech"]
)
def test_the_routes_a_node_has_are_not_taken(path):
    assert not model_gate_openai.ModelGateOpenai.unserved(path)


def test_each_answer_has_one_request_id(gate):
    for path, asked in ((CHAT, {"messages": USER}), (RESPONSES, {"input": "x"})):
        gate.engine.server.responses = lambda body: []
        headers = gate.call("POST", path, {"model": MODEL, **asked})[1]
        assert len(headers.get_all("x-request-id")) == 1


@pytest.mark.parametrize("body", [b"[1]", b"{", b'"x"', b"null"])
def test_a_body_that_is_not_an_object_goes_to_the_engine(gate, body):
    if body == b"{":
        assert model_gate_openai.ModelGateOpenai.plan(CHAT, body, None) is None
        return
    assert gate.call("POST", CHAT, body)[1].get("ragon-compat") is None
    assert gate.engine.seen[-1][2] == json.loads(body)


@pytest.mark.parametrize(
    "fields",
    [
        {"messages": "x"},
        {"messages": [None, 1, {"role": "user", "content": [None, 1, {"type": 3}]}]},
        {"tools": "x", "tool_choice": 5},
        {"tools": [None, {"type": []}], "tool_choice": {"type": "allowed_tools", "tools": 1}},
        {"tools": None, "functions": "x", "function_call": 1},
        {"messages": [{"role": "function"}, {"role": "assistant", "function_call": "x"}]},
        {"reasoning": 1, "text": [], "stream_options": "x", "input": [None, 1, {"type": 1}]},
    ],
)
def test_an_odd_request_is_never_a_crash(fields):
    for path in (CHAT, RESPONSES):
        body = json.dumps({"model": MODEL, **fields}).encode()
        assert model_gate_openai.ModelGateOpenai.plan(path, body, None) is not None


def test_a_hostile_name_cannot_enter_the_header(gate):
    _, note, _ = gate.respond(tools=[{"type": "x\r\nset-cookie: a=b"}])
    assert note == "ignored=other"
