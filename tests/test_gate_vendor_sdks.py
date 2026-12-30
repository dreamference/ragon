"""Both vendors' released SDKs, unmodified, against a real gate (RAGON_CLAUDE_API row CA1).

The gate is the real node front; the engine behind it plays recorded answers. The Python SDKs are
the `sdk` test extra, the TypeScript ones `tests/vendor_sdks` (`npm ci` there). Neither is in the
node's own environment, so a machine without them skips; with `RAGON_REQUIRE_VENDOR_SDKS=1`, as in
the workflow, a missing SDK fails instead.
"""

import base64
import hashlib
import importlib
import json
import math
import os
import shutil
import subprocess
import sys
import threading
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).parent / "fixtures"))
from api_service import EMBEDDED, HEARD, SPEECH, ApiService, staged
from picture_web import PictureWeb, level_off
from recorded_engine import MODEL, REPLY, WINDOW, chunks, completion
from test_model_gate_claude import Gate

from dreamference.chat.embedding import EmbeddingService

if os.name != "nt":  # That module skips itself there, and would take every test of this one along.
    from test_model_gate_claude_web import FETCH, PAGE, SEARCH, Node, calls, fetch, search, streamed

KEY = "sk-ragon-test"
REVOKED = "sk-ragon-revoked"
ASK = [{"role": "user", "content": "ping"}]
WEATHER = {
    "name": "weather",
    "description": "The weather in a city.",
    "input_schema": {"type": "object", "properties": {"city": {"type": "string"}}},
}
CALL = {
    "tool_calls": [
        {
            "index": 0,
            "id": "call_1",
            "type": "function",
            "function": {"name": "weather", "arguments": '{"city": "Oslo"}'},
        }
    ]
}
PIXEL = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg=="
PICTURE = "http://pictures.example/a.png"
TYPESCRIPT = Path(__file__).parent / "vendor_sdks"
NODE = shutil.which("node")  # looked up here: a test may change the PATH


def missing(what):
    if os.environ.get("RAGON_REQUIRE_VENDOR_SDKS") == "1":
        pytest.fail(f"{what} is not installed and RAGON_REQUIRE_VENDOR_SDKS is set")
    pytest.skip(f"{what} is not installed")


def sdk(name):
    try:
        return importlib.import_module(name)
    except ImportError:
        missing(f"the Python package {name}")


@pytest.fixture
def gate(tmp_path):
    running = Gate(tmp_path / "gate")
    # The stub behind the credential check: this test is about the shapes, not the sign-in.
    running.service.auth.check = signed_in
    yield running
    running.stop()


async def signed_in(head, method, path, headers):
    return {"verdict": "serve", "user": "t-alice", "sub": "u1", "credentialed": True}


def test_the_anthropic_python_sdk(gate):
    anthropic = sdk("anthropic")
    client = anthropic.Anthropic(
        base_url=f"http://127.0.0.1:{gate.port}", api_key=KEY, max_retries=0, timeout=20
    )
    message = client.messages.create(model="claude-opus-5-6", max_tokens=64, messages=ASK)
    assert isinstance(message, anthropic.types.Message)
    assert (message.content[0].text, message.stop_reason, message.model) == (
        REPLY,
        "end_turn",
        MODEL,
    )
    assert (message.usage.input_tokens, message.usage.cache_read_input_tokens) == (4, 8)
    assert message._request_id.startswith("req_")
    # The answer goes back in as the next turn, as an SDK loop sends it.
    turns = [*ASK, message.to_param(), {"role": "user", "content": "again"}]
    client.messages.create(model=MODEL, max_tokens=64, messages=turns)
    assert gate.engine.generated[-1]["messages"][1] == {"role": "assistant", "content": REPLY}

    names = [model.id for model in client.models.list(limit=1)]  # pages by itself
    assert names[0] == MODEL and len(names) > 1
    model = client.models.retrieve("claude-opus-5-6")
    assert (model.max_input_tokens, model.lifecycle) == (WINDOW, "active")
    assert model.capabilities.structured_outputs.supported is True
    assert model.capabilities.effort.max.supported is True

    gate.engine.queue(completion(matched_stop="END"))
    message = client.messages.create(
        model=MODEL, max_tokens=64, messages=ASK, stop_sequences=["END"]
    )
    assert (message.stop_reason, message.stop_sequence) == ("stop_sequence", "END")
    with pytest.raises(anthropic.NotFoundError) as error:
        client.messages.create(model="nope", max_tokens=64, messages=ASK)
    assert error.value.body["error"]["type"] == "not_found_error"


def queue_a_stream_and_a_tool_loop(gate):
    """One streamed answer, then a tool call and the answer after it, both streamed and not."""
    gate.engine.queue(chunks({"role": "assistant", "content": "po"}, {"content": "ng"}))
    gate.engine.queue(chunks({"content": "Let me look."}, CALL, finish="tool_calls"))
    gate.engine.queue(chunks({"content": "Rain."}))
    gate.engine.queue(completion({"content": "", **CALL}, "tool_calls"))
    gate.engine.queue(completion({"content": "Rain."}))


def the_tool_loops_were_whole(gate):
    """Each result went back to the engine beside the call it answers."""
    for asked in (gate.engine.generated[-3], gate.engine.generated[-1]):
        turn, result = asked["messages"][-2:]
        assert json.loads(turn["tool_calls"][0]["function"]["arguments"]) == {"city": "Oslo"}
        assert result == {
            "role": "tool",
            "tool_call_id": turn["tool_calls"][0]["id"],
            "content": "rain",
        }


def test_the_anthropic_python_sdk_streams_and_uses_tools(gate):
    anthropic = sdk("anthropic")
    client = anthropic.Anthropic(
        base_url=f"http://127.0.0.1:{gate.port}", api_key=KEY, max_retries=0, timeout=20
    )
    queue_a_stream_and_a_tool_loop(gate)
    with client.messages.stream(model=MODEL, max_tokens=64, messages=ASK) as stream:
        assert list(stream.text_stream) == ["po", "ng"]
        message = stream.get_final_message()
    assert (message.content[0].text, message.stop_reason) == (REPLY, "end_turn")
    assert (message.usage.input_tokens, message.usage.output_tokens) == (4, 3)

    def answered(message):
        call = message.content[-1]
        assert (call.type, call.name, call.input) == ("tool_use", "weather", {"city": "Oslo"})
        assert message.stop_reason == "tool_use"
        result = {"type": "tool_result", "tool_use_id": call.id, "content": "rain"}
        return [*ASK, message.to_param(), {"role": "user", "content": [result]}]

    asked = {"model": MODEL, "max_tokens": 64, "tools": [WEATHER]}
    with client.messages.stream(messages=ASK, **asked) as stream:
        turns = answered(stream.get_final_message())
    with client.messages.stream(messages=turns, **asked) as stream:
        assert stream.get_final_text() == "Rain."
    turns = answered(client.messages.create(messages=ASK, **asked))
    assert client.messages.create(messages=turns, **asked).content[0].text == "Rain."
    the_tool_loops_were_whole(gate)

    gate.engine.queue([*chunks({"content": "a"})[:1], {"error": {"message": "failed"}}])
    asked = client.messages.stream(model=MODEL, max_tokens=64, messages=ASK)
    with pytest.raises(anthropic.APIStatusError) as error, asked as stream:
        stream.until_done()
    assert error.value.body["error"]["type"] == "api_error"


def queue_the_thinking(gate):
    """A reasoned answer whole and streamed, a plain one, an error, then an error and an answer."""
    gate.engine.queue(completion({"reasoning_content": "Let me see."}))
    pieces = ({"reasoning_content": "Let me"}, {"reasoning_content": " see."}, {"content": REPLY})
    gate.engine.queue(chunks(*pieces))
    gate.engine.queue(completion())
    gate.engine.queue({"error": {"message": "slow"}}, 504)
    gate.engine.queue({"error": {"message": "slow"}}, 504)
    gate.engine.queue(completion())


def the_thinking_arrived(gate):
    """Budget and effort reached the engine, and its reasoning came back to it."""
    assert len(gate.engine.generated) == 6
    for asked in gate.engine.generated:
        assert asked["thinking_token_budget"] == 1024
        assert asked["chat_template_kwargs"] == {"enable_thinking": True, "reasoning_effort": "low"}
    assert gate.engine.generated[2]["messages"][1] == {
        "role": "assistant",
        "content": REPLY,
        "reasoning_content": "Let me see.",
    }


def test_the_anthropic_python_sdk_thinks_counts_and_reads_errors(gate):
    anthropic = sdk("anthropic")
    client = anthropic.Anthropic(
        base_url=f"http://127.0.0.1:{gate.port}", api_key=KEY, max_retries=0, timeout=20
    )
    queue_the_thinking(gate)
    asked = {
        "model": MODEL,
        "max_tokens": 2048,
        "thinking": {"type": "enabled", "budget_tokens": 1024},
        "output_config": {"effort": "low"},
    }
    whole = client.messages.create(messages=ASK, **asked)
    assert [block.type for block in whole.content] == ["thinking", "text"]
    assert whole.content[0].thinking == "Let me see."
    with client.messages.stream(messages=ASK, **asked) as stream:
        message = stream.get_final_message()
    assert message.content[0].to_dict() == whole.content[0].to_dict()
    client.messages.create(messages=[*ASK, message.to_param(), *ASK], **asked)

    counted = client.messages.count_tokens(model=MODEL, messages=ASK)
    assert counted.input_tokens == len(json.dumps(ASK).split())
    with pytest.raises(anthropic.BadRequestError) as error:
        old = {"anthropic-version": "2024-02-30"}
        client.messages.count_tokens(model=MODEL, messages=ASK, extra_headers=old)
    assert error.value.body["error"]["type"] == "invalid_request_error"
    assert "anthropic-version" in error.value.body["error"]["message"]
    with pytest.raises(anthropic.InternalServerError) as error:
        client.messages.create(messages=ASK, **asked)
    assert (error.value.status_code, error.value.body["error"]["type"]) == (504, "timeout_error")
    # By itself the SDK asks again for an error that says so.
    again = client.with_options(max_retries=1).messages.create(messages=ASK, **asked)
    assert again.content[0].text == REPLY
    the_thinking_arrived(gate)


def the_images_arrived(gate):
    """The engine got the picture in the turn, then the one in the tool result."""
    seen = {"type": "image_url", "image_url": {"url": f"data:image/png;base64,{PIXEL}"}}
    turn, _, result = gate.engine.generated[-1]["messages"]
    assert turn["content"] == [seen, {"type": "text", "text": "What is this?"}]
    assert result == {
        "role": "tool",
        "tool_call_id": "toolu_1",
        "content": [{"type": "text", "text": "The screen:"}, seen],
    }


def test_the_anthropic_python_sdk_sends_images(gate, web):
    anthropic = sdk("anthropic")
    client = anthropic.Anthropic(
        base_url=f"http://127.0.0.1:{gate.port}", api_key=KEY, max_retries=0, timeout=20
    )
    source = {"type": "base64", "media_type": "image/png", "data": PIXEL}
    image = {"type": "image", "source": source}
    shown = [{"type": "text", "text": "The screen:"}, image]
    turns = [
        {"role": "user", "content": [image, {"type": "text", "text": "What is this?"}]},
        {
            "role": "assistant",
            "content": [{"type": "tool_use", "id": "toolu_1", "name": "weather", "input": {}}],
        },
        {
            "role": "user",
            "content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": shown}],
        },
    ]
    asked = {"model": MODEL, "max_tokens": 64, "tools": [WEATHER]}
    assert client.messages.create(messages=turns, **asked).content[0].text == REPLY
    the_images_arrived(gate)
    assert client.models.retrieve(MODEL).capabilities.image_input.supported is True
    source.clear()
    source.update({"type": "url", "url": PICTURE})
    assert client.messages.create(messages=turns, **asked).content[0].text == REPLY
    the_images_arrived(gate)
    source.clear()
    source.update({"type": "base64", "media_type": "image/tiff", "data": PIXEL})
    with pytest.raises(anthropic.BadRequestError) as error:
        client.messages.create(messages=turns, **asked)
    assert error.value.body["error"]["type"] == "invalid_request_error"
    assert "media_type: Input should be 'image/jpeg'" in error.value.body["error"]["message"]


@pytest.fixture
def node(monkeypatch):
    """A gate with its web service, which runs stand-ins for the search and the fetch."""
    if os.name == "nt":
        pytest.skip("the gate's web service has a Unix socket")
    running = Node(monkeypatch)
    running.gate.service.auth.check = signed_in
    yield running
    running.close()


def queue_a_search_and_a_fetch(node):
    """A search and a fetch in one turn, streamed and not, then a search with the air gap on."""
    turn = [calls(search(), text="I will look."), calls(fetch()), completion({"content": "Sunny."})]
    node.queue(*(streamed(answer) for answer in turn), *turn)


def the_web_blocks_were_read(blocks):
    """What an SDK made of the turn: every block typed, none lost."""
    assert [block["type"] for block in blocks] == [
        "text",
        "server_tool_use",
        "web_search_tool_result",
        "server_tool_use",
        "web_fetch_tool_result",
        "text",
    ]
    assert blocks[1]["input"] == {"query": "weather Lisbon"}
    assert [entry["title"] for entry in blocks[2]["content"]] == ["Lisbon", "Porto"]
    page = blocks[4]["content"]
    assert (page["type"], page["content"]["title"]) == ("web_fetch_result", "Lisbon today")
    assert page["content"]["source"]["data"].startswith("It is sunny.")
    assert blocks[5]["text"] == "Sunny."


def test_the_anthropic_python_sdk_searches_and_fetches(node):
    anthropic = sdk("anthropic")

    client = anthropic.Anthropic(
        base_url=f"http://127.0.0.1:{node.gate.port}", api_key=KEY, max_retries=0, timeout=20
    )
    asked = {"model": MODEL, "max_tokens": 64, "tools": [SEARCH, FETCH]}
    ask = [{"role": "user", "content": PAGE}]
    queue_a_search_and_a_fetch(node)
    with client.messages.stream(messages=ask, **asked) as stream:
        first = stream.get_final_message()
    whole = client.messages.create(messages=ask, **asked)
    for message in (first, whole):
        assert isinstance(message.content[2], anthropic.types.WebSearchToolResultBlock)
        assert isinstance(message.content[4], anthropic.types.WebFetchToolResultBlock)
        the_web_blocks_were_read(message.to_dict()["content"])
        assert message.usage.server_tool_use.web_search_requests == 1
    # The turn goes back in as the SDK gives it, and the error form reads as one.
    node.level("on")
    node.queue(calls(search()), completion())
    turns = [*ask, whole.to_param(), {"role": "user", "content": "again"}]
    refused = client.messages.create(messages=turns, **asked).content[1]
    assert isinstance(refused.content, anthropic.types.WebSearchToolResultError)
    assert refused.content.error_code == "unavailable"


def test_the_openai_python_sdk(gate):
    openai = sdk("openai")
    client = openai.OpenAI(
        base_url=f"http://127.0.0.1:{gate.port}/v1", api_key=KEY, max_retries=0, timeout=20
    )
    reply = client.chat.completions.create(model=MODEL, messages=ASK)
    assert (reply.choices[0].message.content, reply.choices[0].finish_reason) == (REPLY, "stop")
    assert MODEL in [model.id for model in client.models.list()]


@pytest.mark.xfail(strict=True, reason="bug #5889: detail bypasses the advertised aliases")
def test_openai_models_retrieve_returns_an_advertised_alias(gate):
    openai = sdk("openai")
    client = openai.OpenAI(
        base_url=f"http://{gate.service.listen[0]}:{gate.port}/v1",
        api_key=KEY,
        max_retries=0,
        timeout=20,
    )
    advertised = {model.id: model for model in client.models.list()}
    assert "ragon-default" in advertised and MODEL != "ragon-default"
    assert client.models.retrieve("ragon-default") == advertised["ragon-default"]


def typescript(gate, script, *more):
    """What a script of `tests/vendor_sdks` read from the gate."""
    if NODE is None or not (TYPESCRIPT / "node_modules").is_dir():
        missing("the TypeScript SDKs (npm ci in tests/vendor_sdks)")
    run = subprocess.run(
        [NODE, script, f"http://127.0.0.1:{gate.port}", KEY, MODEL, *more],
        cwd=TYPESCRIPT,
        capture_output=True,
        text=True,
        timeout=60,
    )
    assert run.returncode == 0, run.stderr[-2000:]
    return json.loads(run.stdout)


def test_both_typescript_sdks(gate):
    read = typescript(gate, "plain.mjs")
    claude = read["anthropic"]
    assert (claude["text"], claude["stop"], claude["model"]) == (REPLY, "end_turn", MODEL)
    assert (claude["usage"]["input_tokens"], claude["usage"]["output_tokens"]) == (4, 3)
    assert claude["request"].startswith("req_") and claude["one"] == MODEL
    assert claude["models"][0] == MODEL and len(claude["models"]) > 1
    assert claude["refused"]["typed"] is True and claude["refused"]["status"] == 404
    assert read["openai"] == {"text": REPLY, "finish": "stop"}


def test_the_anthropic_typescript_sdk_streams_and_uses_tools(gate):
    queue_a_stream_and_a_tool_loop(gate)
    read = typescript(gate, "stream-tools.mjs")
    assert read["streamed"] == {"pieces": ["po", "ng"], "text": REPLY, "stop": "end_turn"}
    called = {"name": "weather", "input": {"city": "Oslo"}, "stop": "tool_use", "answer": "Rain."}
    assert read["loops"] == [called, called]
    the_tool_loops_were_whole(gate)


def test_the_anthropic_typescript_sdk_thinks_counts_and_reads_errors(gate):
    queue_the_thinking(gate)
    read = typescript(gate, "thinking-count.mjs")
    assert read["whole"] == [["thinking", "Let me see."], ["text", REPLY]]
    assert read["same"] is True and read["counted"] == len(json.dumps(ASK).split())
    assert read["version"] == {"typed": True, "status": 400, "type": "invalid_request_error"}
    assert read["late"] == {"typed": True, "status": 504, "type": "timeout_error"}
    assert read["again"] == REPLY
    the_thinking_arrived(gate)


def test_the_anthropic_typescript_sdk_sends_images(gate):
    read = typescript(gate, "images.mjs", PIXEL)
    assert read["text"] == REPLY
    the_images_arrived(gate)
    assert read["refused"] == {"typed": True, "status": 400}


@pytest.fixture
def web(gate, monkeypatch):
    gate.service.auth.fetch = level_off
    running = PictureWeb().start(monkeypatch)
    yield running
    running.stop()


def test_the_anthropic_typescript_sdk_sends_images_by_url(gate, web):
    assert typescript(gate, "images.mjs", "", PICTURE)["text"] == REPLY
    the_images_arrived(gate)
    assert web.seen == [("pictures.example", "/a.png")]


def test_the_anthropic_typescript_sdk_searches_and_fetches(node):
    queue_a_search_and_a_fetch(node)
    node.queue(calls(fetch("https://elsewhere.test/")), completion())
    read = typescript(node.gate, "web.mjs", PAGE, json.dumps([SEARCH, FETCH]))
    for blocks in (read["streamed"], read["whole"]):
        the_web_blocks_were_read(blocks)
    assert read["refused"]["type"] == "web_fetch_tool_result_error"
    assert read["refused"]["error_code"] == "url_not_in_prior_context"
    assert "elsewhere.test" not in str(node.ran("ragon-fetch"))


# -- the node's own services: embeddings, speech to text, text to speech (row CA17) ---------------


@pytest.fixture
def services(gate):
    """The three stand-in services behind the gate, with its real sign-in."""
    del gate.service.auth.check
    # As for the good key: the answer is kept, so no accounts service of this machine is asked.
    refused = hashlib.sha256(REVOKED.encode()).hexdigest()
    gate.service.auth.cache[refused] = (math.inf, None)
    running = {name: ApiService() for name in ("embeddings", "transcriptions", "speech")}
    running["embeddings"].says(EMBEDDED)
    running["transcriptions"].says(HEARD)
    running["speech"].says(SPEECH, kind="audio/mpeg")
    staged(gate.state, {name: service.port for name, service in running.items()})
    yield running
    for service in running.values():
        service.stop()


def openai_client(gate, key=KEY):
    openai = sdk("openai")
    return openai, openai.OpenAI(
        base_url=f"http://127.0.0.1:{gate.port}/v1", api_key=key, max_retries=0, timeout=20
    )


def service_calls(client):
    """One call of each service, as an app makes them."""
    return {
        "embeddings": lambda: client.embeddings.create(
            model="text-embedding-3-small", input="ping", encoding_format="float"
        ),
        "transcriptions": lambda: client.audio.transcriptions.create(
            model="whisper-1", file=("a.wav", b"RIFF-sound", "audio/wav")
        ),
        "speech": lambda: client.audio.speech.create(model="tts-1", voice="alloy", input="ping"),
    }


def the_services_were_asked(services):
    assert {name: len(service.seen) for name, service in services.items()} == {
        "embeddings": 1,
        "transcriptions": 1,
        "speech": 1,
    }
    form = services["transcriptions"].seen[0][2]
    assert b"served/speech-to-text" in form and b"whisper-1" not in form and b"RIFF-sound" in form
    assert all("authorization" not in service.seen[0][1] for service in services.values())


def test_the_openai_python_sdk_uses_the_services(gate, services):
    _, client = openai_client(gate)
    calls = service_calls(client)
    embedded = calls["embeddings"]()
    assert embedded.data[0].embedding == [0.5, -0.25]
    assert embedded.usage.total_tokens == 3
    assert calls["transcriptions"]().text == HEARD["text"]
    assert calls["speech"]().read() == SPEECH
    the_services_were_asked(services)


def test_the_openai_python_sdk_reads_the_nodes_own_embedding_service(gate, services):
    """As the SDK asks by itself, for base64."""

    class Model:
        def tokens(self, text):
            return [0] * len(text)

        def vector(self, tokens):
            return [3.0, 4.0] + [0.0] * 766

    server = EmbeddingService(Model()).server("127.0.0.1", 0)
    threading.Thread(target=server.serve_forever, args=(0.01,), daemon=True).start()
    try:
        staged(gate.state, {"embeddings": server.server_address[1]})
        _, client = openai_client(gate)
        found = client.embeddings.create(model="text-embedding-3-small", input=["ping", "pong!"])
        assert [entry.embedding[:2] for entry in found.data] == [pytest.approx([0.6, 0.8])] * 2
        assert (len(found.data[0].embedding), found.usage.total_tokens) == (768, 9)
    finally:
        server.shutdown()
        server.server_close()


def test_the_openai_python_sdk_names_a_missing_service_and_a_revoked_key(gate, services):
    openai, client = openai_client(gate)
    _, stranger = openai_client(gate, REVOKED)
    for call in service_calls(stranger).values():
        with pytest.raises(openai.AuthenticationError) as error:
            call()
        assert error.value.code == "invalid_api_key"
    staged(gate.state, {})
    for call in service_calls(client).values():
        with pytest.raises(openai.InternalServerError) as error:
            call()
        assert (error.value.status_code, error.value.code) == (503, "service_unavailable")
        assert error.value.request_id.startswith("req_")
    assert not any(service.seen for service in services.values())


def test_the_openai_typescript_sdk_uses_the_services(gate, services):
    assert typescript(gate, "services.mjs") == {
        "embeddings": [0.5, -0.25],
        "transcription": HEARD["text"],
        "speech": base64.b64encode(SPEECH).decode(),
    }
    the_services_were_asked(services)
    staged(gate.state, {})
    missing_one = {"status": 503, "type": "server_error", "code": "service_unavailable"}
    assert set(map(str, typescript(gate, "services.mjs").values())) == {str(missing_one)}
