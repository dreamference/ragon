"""Streamed Messages answers (specs/DREAMFERENCE_RAGON_CLAUDE_API.md §3.2, row CA2).

A real gate with an engine that plays recorded streams in the shapes ragon-serve and SGLang send.
"""

import csv
import http.client
import json
import socket
import sys
import threading
import time
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).parent / "fixtures"))
from recorded_engine import MODEL, REPLY, chunks, completion
from test_model_gate_claude import ASK, OLD, SIGNED, Gate

from dreamference.vllm_server import model_gate_claude_route as route
from dreamference.vllm_server.model_gate_service import ModelGateService

TABLE = Path(__file__).parent / "fixtures" / "gate_ca0" / "cases.tsv"
WEATHER = {"name": "weather", "input_schema": {"type": "object", "properties": {}}}
TEXT_BLOCK = ["content_block_start", "content_block_delta", "content_block_stop"]
END = ["message_delta", "message_stop"]


@pytest.fixture
def gate(tmp_path, monkeypatch):
    running = Gate(tmp_path / "gate")
    monkeypatch.setattr(
        ModelGateService, "log", classmethod(lambda cls, line: running.lines.append(line))
    )
    yield running
    running.stop()


def call(name="weather", arguments='{"city": "Oslo"}', index=0):
    """A tool call as ragon-serve streams it: whole, in one piece."""
    function = {"name": name, "arguments": arguments}
    return {
        "tool_calls": [{"index": index, "id": "call_1", "type": "function", "function": function}]
    }


def piece(arguments, index=0, name=None):
    """A piece of a tool call as SGLang streams it."""
    return {"tool_calls": [{"index": index, "function": {"name": name, "arguments": arguments}}]}


def events_of(raw):
    """The events of a stream; each one's `event:` line must agree with its data."""
    events = []
    for frame in raw.decode().split("\n\n")[:-1]:
        first, second = frame.split("\n")
        event = json.loads(second.removeprefix("data: "))
        assert first == f"event: {event['type']}"
        events.append(event)
    return events


def stream(gate, headers=None, **fields):
    """A streamed request that must start; its headers and events."""
    client = http.client.HTTPConnection("127.0.0.1", gate.port, timeout=20)
    asked = json.dumps({**ASK, "stream": True, **fields})
    client.request("POST", "/v1/messages", asked, {**OLD, **(headers or {})})
    answer = client.getresponse()
    raw = answer.read()
    client.close()
    assert answer.status == 200, raw
    return answer.headers, events_of(raw)


def kinds(events):
    return [event["type"] for event in events]


def assembled(events):
    """The message a client puts together from the events."""
    message = {**events[0]["message"], "content": []}
    pieces = {}
    for event in events[1:]:
        if event["type"] == "content_block_start":
            assert event["index"] == len(message["content"])
            message["content"].append(dict(event["content_block"]))
        elif event["type"] == "content_block_delta":
            delta, block = event["delta"], message["content"][event["index"]]
            if delta["type"] == "text_delta":
                block["text"] += delta["text"]
            elif delta["type"] in ("thinking_delta", "signature_delta"):
                name = delta["type"].removesuffix("_delta")
                block[name] += delta[name]
            else:
                pieces[event["index"]] = pieces.get(event["index"], "") + delta["partial_json"]
        elif event["type"] == "message_delta":
            message |= event["delta"]
            message["usage"] = {**message["usage"], **event["usage"]}
    for index, text in pieces.items():
        message["content"][index]["input"] = json.loads(text or "{}")
    return message


def without_ids(message):
    blocks = [{k: v for k, v in block.items() if k != "id"} for block in message["content"]]
    return {**{k: v for k, v in message.items() if k != "id"}, "content": blocks}


# -- the events ------------------------------------------------------------------------------------


def test_the_events_come_in_the_apis_order(gate):
    gate.engine.queue(chunks({"role": "assistant", "content": "po"}, {"content": "ng"}))
    headers, events = stream(gate)
    assert headers["Content-Type"].startswith("text/event-stream")
    assert headers["request-id"].startswith("req_")
    assert headers["ragon-served-model"] == MODEL
    delta = "content_block_delta"
    order = ["message_start", "content_block_start", delta, delta, "content_block_stop", *END]
    assert kinds(events) == order
    start = events[0]["message"]
    assert start["id"].startswith("msg_") and start["type"] == "message"
    assert (start["role"], start["model"], start["content"]) == ("assistant", MODEL, [])
    assert start["stop_reason"] is None and start["stop_sequence"] is None
    assert start["usage"]["output_tokens"] == 0
    assert events[1] == {
        "type": "content_block_start",
        "index": 0,
        "content_block": {"type": "text", "text": "", "citations": None},
    }
    assert [event["delta"] for event in events[2:4]] == [
        {"type": "text_delta", "text": "po"},
        {"type": "text_delta", "text": "ng"},
    ]
    assert events[5]["delta"] == {
        "stop_reason": "end_turn",
        "stop_sequence": None,
        "stop_details": None,
        "container": None,
    }
    assert events[5]["usage"] == {
        "input_tokens": 4,
        "cache_creation_input_tokens": 0,
        "cache_read_input_tokens": 8,
        "output_tokens": 3,
        "output_tokens_details": {"thinking_tokens": 1},
        "server_tool_use": None,
    }
    asked = gate.engine.generated[-1]
    assert asked["stream"] is True and asked["stream_options"] == {"include_usage": True}


def test_a_tool_call_in_one_piece_and_one_in_many_read_the_same(gate):
    says = {"content": "Let me look."}
    gate.engine.queue(chunks(says, call(), finish="tool_calls"))
    _, whole = stream(gate, tools=[WEATHER])
    parts = [piece("", name="weather"), piece('{"ci'), piece('ty": "Os'), piece('lo"}')]
    gate.engine.queue(chunks(says, *parts, finish="tool_calls"))
    _, split = stream(gate, tools=[WEATHER])
    for events in (whole, split):
        opened = [event for event in events if event["type"] == "content_block_start"]
        assert opened[1]["content_block"]["input"] == {}
        assert opened[1]["content_block"]["id"].startswith("toolu_")
        message = assembled(events)
        assert [block["type"] for block in message["content"]] == ["text", "tool_use"]
        assert message["content"][1]["input"] == {"city": "Oslo"}
        assert message["stop_reason"] == "tool_use"
    pieces = [e["delta"]["partial_json"] for e in split if e.get("index") == 1 and "delta" in e]
    assert pieces == ["", '{"ci', 'ty": "Os', 'lo"}']  # as they are generated


def test_parallel_calls_are_blocks_of_their_own(gate):
    gate.engine.queue(
        chunks(call(), call(arguments="", index=1), {"content": "Done."}, finish="tool_calls")
    )
    _, events = stream(gate, tools=[WEATHER])
    order = [kind for kind in kinds(events) if kind != "content_block_delta"]
    assert order == ["message_start", *TEXT_BLOCK[::2] * 3, *END]
    content = assembled(events)["content"]
    assert [block.get("input") for block in content] == [{"city": "Oslo"}, {}, None]
    assert content[0]["id"] != content[1]["id"]


@pytest.mark.parametrize(
    ("message", "finish", "more"),
    [
        ({"content": REPLY}, "stop", {}),
        ({"content": REPLY}, "length", {"completion_tokens": 64}),
        ({"content": REPLY}, "length", {"completion_tokens": 9}),
        ({"content": ""}, "stop", {}),
        ({"content": "a", **call()}, "tool_calls", {}),
    ],
)
def test_a_streamed_message_is_the_one_not_streamed(gate, message, finish, more):
    gate.engine.queue(completion(message, finish, more))
    status, _, plain = gate.ask(tools=[WEATHER])
    assert status == 200
    gate.engine.queue(chunks(message, finish=finish, usage=more))
    _, events = stream(gate, tools=[WEATHER])
    assert without_ids(assembled(events)) == without_ids(plain)


def test_the_stop_sequence_that_matched_is_named(gate):
    gate.engine.queue(chunks({"content": "a"}, matched_stop="END"))
    _, events = stream(gate, stop_sequences=["END"])
    assert events[-2]["delta"]["stop_reason"] == "stop_sequence"
    assert events[-2]["delta"]["stop_sequence"] == "END"


def test_a_call_the_limit_cut_ends_the_stream_in_order(gate):
    parts = chunks(call(arguments='{"city": "Os'), finish="length", usage={"completion_tokens": 64})
    gate.engine.queue(parts)
    _, events = stream(gate, tools=[WEATHER])
    assert kinds(events)[-3:] == ["content_block_stop", *END]
    assert events[-2]["delta"]["stop_reason"] == "max_tokens"


def test_a_piece_of_any_size_and_any_letter_passes(gate):
    text = "å🙂\u2028" * 60_000
    given = json.dumps({"file": text}, ensure_ascii=False)
    gate.engine.queue(chunks({"content": text}, call(arguments=given), finish="tool_calls"))
    _, events = stream(gate, tools=[WEATHER])
    content = assembled(events)["content"]
    assert content[0]["text"] == text and content[1]["input"] == {"file": text}


def test_every_event_the_case_table_serves_is_sent(gate, monkeypatch):
    with TABLE.open(encoding="utf-8", newline="") as table:
        rows = list(csv.reader(table, delimiter="\t", quoting=csv.QUOTE_NONE))
    served = {row[2] for row in rows if row[:2] == ["claude", "event"] and row[3] == "works"}
    monkeypatch.setattr(route, "PING_S", 0.05)
    gate.engine.queue(chunks({"content": "a"}, 0.2, call(), finish="tool_calls"))
    gate.engine.queue([*chunks({"content": "a"})[:1], None])
    sent = set()
    for _ in range(2):
        for event in stream(gate, tools=[WEATHER])[1]:
            sent |= {event["type"], event.get("delta", {}).get("type") or event["type"]}
    assert sent == served


# -- a silent engine -------------------------------------------------------------------------------


def first_events(gate, count):
    """The first events of a stream, read as they arrive."""
    client = http.client.HTTPConnection("127.0.0.1", gate.port, timeout=10)
    client.request("POST", "/v1/messages", json.dumps({**ASK, "stream": True}), OLD)
    answer = client.getresponse()
    raw = b""
    while raw.count(b"\n\n") < count:
        raw += answer.read1()
    client.close()
    return kinds(events_of(raw[: raw.rindex(b"\n\n") + 2]))[:count]


def test_the_message_starts_before_the_engine_has_read_the_prompt(gate):
    gate.engine.queue(chunks(5, {"content": "late"}))
    began = time.monotonic()
    assert first_events(gate, 1) == ["message_start"]
    assert time.monotonic() - began < 3


def test_no_stream_head_before_engine_acceptance(gate, monkeypatch):
    # Short waits: a head sent on any timer before acceptance shows within the 0.25 s read.
    monkeypatch.setattr(route, "PING_S", 0.05)
    monkeypatch.setattr(route, "ACCEPT_WAIT_S", 0.05, raising=False)
    waiting = threading.Event()
    release = threading.Event()

    def delayed_reply(_body):
        waiting.set()
        release.wait(5)
        return chunks({"content": "accepted"})

    gate.engine.server.chat = delayed_reply
    client = http.client.HTTPConnection("127.0.0.1", gate.port, timeout=5)
    try:
        client.request("POST", "/v1/messages", json.dumps({**ASK, "stream": True}), OLD)
        assert waiting.wait(5)
        assert client.sock is not None
        client.sock.settimeout(0.25)
        with pytest.raises(TimeoutError):
            client.sock.recv(1, socket.MSG_PEEK)
        release.set()
        client.sock.settimeout(5)
        answer = client.getresponse()
        assert answer.status == 200
        assert kinds(events_of(answer.read()))[0] == "message_start"
    finally:
        release.set()
        client.close()


def test_a_silence_inside_the_answer_is_filled_with_pings(gate, monkeypatch):
    monkeypatch.setattr(route, "PING_S", 0.05)
    comments = [b": keep-alive\n\n", 0.12, b": keep-alive\n\n", 0.12]
    gate.engine.queue(chunks({"content": "a"}, {"content": "b"}))
    gate.engine.server.queued[-1][1][1:1] = comments
    _, events = stream(gate)
    assert kinds(events).count("ping") >= 2
    assert assembled(events)["content"][0]["text"] == "ab"


# -- errors ----------------------------------------------------------------------------------------


def test_a_refusal_before_the_first_event_keeps_its_status(gate):
    sentence = (
        "This model's maximum context length is 4096 tokens. However, your request has 5000 input"
        " tokens. Please reduce the length of the input messages."
    )
    gate.engine.queue({"error": {"message": sentence, "code": 400}}, 400)
    status, headers, body = gate.ask(stream=True)
    assert (status, headers["Content-Type"]) == (400, "application/json")
    assert body["error"] == {
        "type": "invalid_request_error",
        "message": "prompt is too long: 5000 tokens > 4096 maximum",
    }
    gate.engine.stop()
    status, headers, body = gate.ask(stream=True)
    assert (status, body["error"]["type"]) == (529, "overloaded_error")
    assert headers["retry-after"]


def test_a_limit_beyond_the_window_is_asked_again_with_the_room_left(gate):
    sentence = (
        "Requested token count exceeds the model's maximum context length of 4096 tokens. You "
        "requested a total of 5000 tokens: 4000 tokens from the input messages and 1000 tokens "
        "for the completion."
    )
    gate.engine.queue({"message": sentence, "code": 400}, 400)
    gate.engine.queue(chunks({"content": "a"}, finish="length", usage={"completion_tokens": 96}))
    _, events = stream(gate, max_tokens=1000)
    assert [asked["max_tokens"] for asked in gate.engine.generated] == [1000, 96]
    assert kinds(events).count("message_start") == 1
    assert events[-2]["delta"]["stop_reason"] == "model_context_window_exceeded"


IN_STREAM = {"message": "the engine failed", "type": "server_error", "code": "engine_error"}
TOO_LONG = {
    "message": "This model's maximum context length is 9 tokens. However, your request has 12 input tokens.",
    "type": "invalid_request_error",
    "code": "context_length_exceeded",
}


@pytest.mark.parametrize(
    ("last", "kind", "said"),
    [
        ({"error": IN_STREAM}, "api_error", "The model server failed to answer."),
        ({"error": TOO_LONG}, "invalid_request_error", "prompt is too long: 12 tokens > 9 maximum"),
        (None, "overloaded_error", "The model server is starting or not answering."),
        (b"data: {broken\n\n", "api_error", "the node cannot read"),
        (b"data: [1]\n\n", "api_error", "the node cannot read"),
        (b"\n", "api_error", "stopped before its answer was complete"),
        ({"choices": [{"delta": {"tool_calls": [3]}}]}, "api_error", "the node cannot read"),
        ({"choices": [{"delta": piece("{}", index=7)}]}, "api_error", "the node cannot read"),
    ],
)
def test_an_error_after_the_first_event_is_an_event_and_the_last(gate, last, kind, said):
    before = len(gate.engine.generated)
    gate.engine.queue([*chunks({"content": "a"})[:1], last])
    headers, events = stream(gate)
    assert kinds(events) == ["message_start", *TEXT_BLOCK[:2], "error"]
    assert events[-1]["error"]["type"] == kind
    assert said in events[-1]["error"]["message"]
    assert events[-1]["request_id"] == headers["request-id"]
    assert len(gate.engine.generated) == before + 1  # nothing is retried


def test_a_call_the_engine_dropped_as_malformed_is_an_error(gate):
    gate.engine.queue(chunks({"content": "Let me look."}, finish="malformed_tool_call"))
    _, events = stream(gate, tools=[WEATHER])
    assert events[-1]["type"] == "error"
    assert events[-1]["error"]["type"] == "api_error"
    assert "a tool call the node cannot read" in events[-1]["error"]["message"]


def test_a_call_that_is_no_json_is_an_error(gate):
    gate.engine.queue(chunks(call(arguments="{nope"), finish="tool_calls"))
    _, events = stream(gate, tools=[WEATHER])
    assert events[-1]["type"] == "error" and "message_stop" not in kinds(events)


def test_a_client_that_leaves_a_stream_ends_the_engines_request(gate):
    gate.engine.queue([part for _ in range(400) for part in (*chunks({"content": "a"})[:1], 0.02)])
    body = json.dumps({**ASK, "stream": True}).encode()
    client = socket.create_connection(("127.0.0.1", gate.port), timeout=10)
    head = b"POST /v1/messages HTTP/1.1\r\n%bContent-Length: %d\r\n\r\n" % (SIGNED, len(body))
    client.sendall(head + body)
    assert client.recv(64).startswith(b"HTTP/1.1 200")
    client.close()
    assert gate.engine.left.wait(1.0)  # within one second (CL-10)
    _, _, counters = gate.call("GET", "/ragon/benchmark-counters")
    assert counters["requests_started_total"] == counters["requests_failed_total"] == 1
    assert counters["requests_succeeded_total"] == 0


def test_a_streamed_requests_usage_is_logged(gate):
    gate.engine.queue(chunks({"content": "a"}))
    stream(gate, {"X-Ragon-Job": "job-7"})
    deadline = time.time() + 5
    while not (found := [line for line in gate.lines if "job-7" in line]):
        assert time.time() < deadline
        time.sleep(0.01)
    assert '"generated":3,"prompt":12,"cached":8' in found[0]
