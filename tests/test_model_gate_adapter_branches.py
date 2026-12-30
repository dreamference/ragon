"""The gate's adapter layer where a body, a request or the engine's answer is not what it expects."""

import asyncio
import json

import pytest

from dreamference.vllm_server import model_gate_adapters
from dreamference.vllm_server.model_gate_adapters import ModelGateAdapters

LISTING = {"base": "org/base", "adapters": {"fix": {"rank": 8}}}


def _read_body(data, framing):
    """The body `read_body` returns, and what it leaves on the stream for the next request."""

    async def read():
        reader = asyncio.StreamReader()
        reader.feed_data(data)
        reader.feed_eof()
        body = await ModelGateAdapters.read_body(reader, framing, 1024)
        return body, await reader.read()

    return asyncio.run(read())


@pytest.fixture
def adapters(tmp_path):
    return ModelGateAdapters(str(tmp_path), ("127.0.0.1", 1))


# -- read_body -----------------------------------------------------------------------------------------


def test_a_request_without_a_body_is_read_as_empty_without_touching_the_stream():
    assert _read_body(b"GET /next HTTP/1.1\r\n", ("none", 0)) == (b"", b"GET /next HTTP/1.1\r\n")


def test_a_chunked_bodys_trailers_are_read_past_and_left_out():
    data = b"3\r\nabc\r\n0\r\nX-Trailer: 1\r\n\r\nGET /next"

    assert _read_body(data, ("chunked", 0)) == (b"abc", b"GET /next")


# -- rewrite -------------------------------------------------------------------------------------------


def test_a_body_that_is_not_a_json_object_goes_to_the_engine_as_it_came(adapters):
    for body in (b"not json", b'["org/base+fix"]'):
        assert asyncio.run(adapters.rewrite(body, LISTING)) == (None, body, None)


def test_a_request_for_the_base_goes_through_unchanged(adapters):
    body = json.dumps({"model": "org/base", "messages": []}).encode()

    assert asyncio.run(adapters.rewrite(body, LISTING)) == (None, body, None)


# -- models --------------------------------------------------------------------------------------------


def test_an_engine_list_that_cannot_be_read_lists_no_models():
    data = (b'"data": 42', b'"data": "fix"', b'"data": {"id": "org/base"}', b'"more": 1')
    for body in (b"<html>", b"[]", *(b'{"object": "x", %s}' % field for field in data)):
        assert ModelGateAdapters.models(body, LISTING) == {"object": "list", "data": []}


def test_adapters_are_not_listed_when_the_engine_does_not_list_their_base():
    body = json.dumps({"object": "list", "data": [{"id": "org/other"}]}).encode()

    assert ModelGateAdapters.models(body, LISTING)["data"] == [{"id": "org/other"}]


# -- sync ----------------------------------------------------------------------------------------------


def test_an_engine_that_does_not_answer_leaves_the_adapters_as_they_were(adapters, monkeypatch):
    calls = []

    async def engine_call(method, path, payload):
        calls.append((method, path))
        return 0, b""

    monkeypatch.setattr(adapters, "engine_call", engine_call)

    adapters.loaded["fix"] = True

    assert asyncio.run(adapters.sync(LISTING)) is False

    assert calls == [("GET", "/v1/models")]
    assert list(adapters.loaded) == ["fix"]


def test_an_adapter_is_not_sent_to_an_engine_that_does_not_say_what_it_holds(adapters):
    """An engine that started again without it may answer its name with the base."""
    adapters.loaded["fix"] = True
    body = json.dumps({"model": "org/base+fix"}).encode()

    refusal, _, _ = asyncio.run(adapters.rewrite(body, LISTING))

    assert refusal is not None and refusal[0] == 503
    assert refusal[1]["error"]["code"] == "adapter_unavailable"


UNUSABLE = {
    "no-json": b"broken",
    "nested-too-deep": b"[" * 200_000,
    "a-list": b"[]",
    "no-data": b'{"object": "list"}',
    "data-null": b'{"data": null}',
    "data-a-number": b'{"data": 42}',
    "data-an-object": b'{"data": {"id": "fix"}}',
    "card-a-string": b'{"data": ["fix"]}',
    "card-without-an-id": b'{"data": [{"parent": "org/base"}]}',
    "card-with-a-number-for-an-id": b'{"data": [{"id": 7, "parent": "org/base"}]}',
    "card-with-an-empty-id": b'{"data": [{"id": "", "parent": "org/base"}]}',
    "card-with-a-number-for-a-parent": b'{"data": [{"id": "fix", "parent": 7}]}',
    "one-good-card-and-one-bad": b'{"data": [{"id": "fix", "parent": "org/base"}, {}]}',
}


@pytest.mark.parametrize("separator", [":", "+"])
@pytest.mark.parametrize("body", UNUSABLE.values(), ids=UNUSABLE)
def test_an_answer_that_is_no_list_of_models_does_not_say_what_the_engine_holds(body, separator):
    assert ModelGateAdapters.engine_adapters(body, separator) is None


def test_a_ragon_serve_card_that_names_no_adapter_after_the_plus_is_unusable():
    body = b'{"data": [{"id": "org/base"}, {"id": "org/base+"}]}'

    assert ModelGateAdapters.engine_adapters(body, "+") is None


@pytest.mark.parametrize("separator", [":", "+"])
@pytest.mark.parametrize(
    "body", [b'{"data": []}', b'{"data": [{"id": "org/base", "parent": null}]}']
)
def test_a_list_without_adapters_is_an_engine_that_holds_none(body, separator):
    assert ModelGateAdapters.engine_adapters(body, separator) == []


# -- the one deadline of the question ---------------------------------------------------------------

LOADABLE = {"base": "org/base", "adapters": {"fix": {"path": "/fix", "files": {}}}}
HOLDS_NONE = (200, b'{"data": [{"id": "org/base"}]}')


@pytest.fixture
def limit(monkeypatch):
    """Sets how long the question may take."""

    def set_to(seconds):
        monkeypatch.setattr(model_gate_adapters, "INVENTORY_TIMEOUT_S", seconds, raising=False)

    return set_to


@pytest.mark.parametrize("answer", [(0, b""), (200, b"broken")], ids=["none", "unusable"])
def test_an_unusable_first_answer_is_final_and_does_not_wait_for_a_load(adapters, answer):
    calls = []

    async def engine_call(method, path, payload):
        calls.append((method, path))
        return answer

    async def ask():
        async with adapters.load_lock:  # another adapter is being loaded
            return await asyncio.wait_for(adapters.ensure_loaded("fix", LOADABLE), 5)

    adapters.engine_call = engine_call
    adapters.loaded["fix"] = True

    assert asyncio.run(ask())
    assert calls == [("GET", "/v1/models")]


@pytest.mark.parametrize("remembered", [True, False], ids=["remembered", "first-use"])
def test_an_engine_that_accepts_and_says_nothing_is_given_up_on(adapters, limit, remembered):
    asked = []

    async def silent(reader, writer):
        asked.append(await reader.readline())
        await reader.read()
        writer.close()

    async def ask():
        async with await asyncio.start_server(silent, "127.0.0.1", 0) as server:
            adapters.upstream = server.sockets[0].getsockname()
            return await asyncio.wait_for(adapters.ensure_loaded("fix", LOADABLE), 10)

    limit(0.3)
    if remembered:
        adapters.loaded["fix"] = True

    assert asyncio.run(ask())
    assert asked == [b"GET /v1/models HTTP/1.1\r\n"]
    assert not adapters.load_lock.locked()


def test_the_wait_for_another_adapters_load_is_inside_the_deadline(adapters, limit):
    calls = []

    async def engine_call(method, path, payload):
        calls.append((method, path))
        return HOLDS_NONE

    async def ask():
        async with adapters.load_lock:
            refused = await asyncio.wait_for(adapters.ensure_loaded("fix", LOADABLE), 10)
        during = list(calls)
        return refused, during, await adapters.ensure_loaded("fix", LOADABLE)

    adapters.engine_call = engine_call
    limit(0.3)

    refused, during, after = asyncio.run(ask())

    assert refused and during == []
    # The load that ended leaves the way free.
    assert after is None and list(adapters.loaded) == ["fix"]


@pytest.mark.parametrize("first_wait", ["question", "lock"])
def test_the_deadline_is_not_renewed_for_the_question_under_the_lock(adapters, limit, first_wait):
    """1.2 of 2 seconds are gone when the second wait begins; the engine then says nothing."""
    questions = 0

    async def engine_call(method, path, payload):
        nonlocal questions
        assert method == "GET"
        questions += 1
        if first_wait == "question" and questions == 1:
            await asyncio.sleep(1.2)
            return HOLDS_NONE
        await asyncio.sleep(60)
        return HOLDS_NONE

    async def other_load():
        async with adapters.load_lock:
            await asyncio.sleep(1.2)

    async def ask():
        loop = asyncio.get_running_loop()
        other = asyncio.create_task(other_load() if first_wait == "lock" else asyncio.sleep(0))
        await asyncio.sleep(0)
        began = loop.time()
        problem = await asyncio.wait_for(adapters.ensure_loaded("fix", LOADABLE), 20)
        await other
        return problem, loop.time() - began

    adapters.engine_call = engine_call
    if first_wait == "question":
        adapters.loaded["fix"] = True
    limit(2.0)

    problem, took = asyncio.run(ask())

    assert problem and questions == (2 if first_wait == "question" else 1)
    assert took < 3.0, "the second wait was given the whole time again"


def test_a_load_may_take_longer_than_the_question(adapters, limit):
    async def engine_call(method, path, payload):
        if method == "POST":
            await asyncio.sleep(0.8)
            return 200, b""
        return HOLDS_NONE

    adapters.engine_call = engine_call
    limit(0.3)

    assert asyncio.run(adapters.ensure_loaded("fix", LOADABLE)) is None
    assert list(adapters.loaded) == ["fix"]


# -- the engine's answer -------------------------------------------------------------------------------


def test_a_chunked_answer_is_joined_and_stops_at_its_last_chunk():
    answer = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n1\r\nc\r\n0\r\n\r\n2\r\nzz\r\n"

    assert ModelGateAdapters.parse_response(answer) == (200, b"abc")


@pytest.mark.parametrize(
    "answer",
    [
        b"",
        b"HTTP/1.1 200 OK\r\n",
        b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nab",
        b"HTTP/1.1 200 OK\r\ncontent-length:3\r\n\r\nab",
        b"HTTP/1.1 200 OK\r\nContent-Length: ?\r\n\r\nab",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n0",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n0\r\n",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n0\r\nX-Trailer: 1\r\n",
        b"HTTP/1.1 200 OK\r\ntransfer-encoding:chunked\r\n\r\n2\r\nab\r\n",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\nzz\r\ncd\r\n",
    ],
)
def test_an_answer_that_does_not_reach_its_end_is_no_answer(answer):
    assert ModelGateAdapters.parse_response(answer) == (0, b"")


@pytest.mark.parametrize(
    ("answer", "body"),
    [
        (b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n", b""),
        (b"HTTP/1.1 200 OK\r\ncontent-length:2\r\n\r\nab", b"ab"),
        (b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n", b""),
        (
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2;x=1\r\nab\r\n0\r\nX-T: 1\r\n\r\n",
            b"ab",
        ),
        # Neither framing: the close is the end.
        (b"HTTP/1.1 200 OK\r\n\r\nab", b"ab"),
        (b"HTTP/1.1 200 OK\r\n\r\n", b""),
    ],
)
def test_a_whole_answer_is_read_in_every_framing(answer, body):
    assert ModelGateAdapters.parse_response(answer) == (200, body)


# -- ragon-serve and the gate [key]

RAGON = {**LISTING, "engine": "ragon"}


def test_a_ragon_serve_request_keeps_its_id_and_swaps_nothing_back(adapters):
    async def engine_call(method, path, payload):
        assert (method, path) == ("GET", "/v1/models")
        return 200, json.dumps({"data": [{"id": "org/base"}, {"id": "org/base+fix"}]}).encode()

    adapters.engine_call = engine_call
    body = json.dumps({"model": "org/base+fix", "messages": []}).encode()

    refusal, sent, swap = asyncio.run(adapters.rewrite(body, RAGON))

    assert refusal is None and swap is None
    assert json.loads(sent)["model"] == "org/base+fix"


def test_the_separator_follows_the_engine_in_the_list():
    assert ModelGateAdapters.separator(RAGON) == "+"
    assert ModelGateAdapters.separator(LISTING) == ":"
    assert ModelGateAdapters.engine_model("org/base+fix", "+") == "org/base+fix"
    assert ModelGateAdapters.engine_model("org/base+fix") == "org/base:fix"


def test_ragon_serves_own_adapter_entries_are_read_and_hidden_from_clients():
    body = json.dumps({"data": [{"id": "org/base"}, {"id": "org/base+fix"}]}).encode()

    assert ModelGateAdapters.engine_adapters(body, "+") == ["fix"]
    shown = ModelGateAdapters.models(body, RAGON)["data"]
    # The engine's own entry is dropped; the one shown is the gate's, from the verified list.
    assert [entry["id"] for entry in shown] == ["org/base", "org/base+fix"]
    assert "ragon_adapter" in shown[1]


def test_a_load_the_engine_answers_with_success_false_is_a_refusal_not_the_base(adapters):
    calls = []

    async def engine_call(method, path, payload):
        calls.append((method, path))
        if method == "GET":
            return 200, b'{"data": [{"id": "org/base"}]}'
        return 200, b'{"success": false, "message": "rank too large"}'

    adapters.engine_call = engine_call
    listing = {**RAGON, "adapters": {"fix": {"path": "/x", "files": {}}}}
    body = json.dumps({"model": "org/base+fix"}).encode()

    refusal, _, _ = asyncio.run(adapters.rewrite(body, listing))

    assert refusal is not None and refusal[0] == 503
    assert refusal[1]["error"]["code"] == "adapter_unavailable"
    assert "rank too large" in refusal[1]["error"]["message"]
    assert calls == [("GET", "/v1/models"), ("POST", "/load_lora_adapter")]
    assert "fix" not in adapters.loaded


def test_load_and_unload_routes_stay_refused_on_the_public_port():
    from dreamference.vllm_server.model_gate_adapters import REFUSED_PATHS

    assert "/load_lora_adapter" in REFUSED_PATHS and "/unload_lora_adapter" in REFUSED_PATHS
