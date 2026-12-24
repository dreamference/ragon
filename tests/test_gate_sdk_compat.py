"""The vendor's Python SDK, unmodified, against the gate over TLS (specs/DREAMFERENCE_AUTH.md §18).

The SDK is the `sdk` test extra and is never in the node venv, so the file skips without it. The
gate runs on a scratch loopback port with the node's CA, in front of the mock engine and a real
accounts service; the SDK trusts the CA and sends a per-user `sk-ragon-` key.
"""

import asyncio
import json
import ssl
import sys
import threading
from pathlib import Path

import pytest

openai = pytest.importorskip("openai")
try:
    import httpx2 as httpx  # what the SDK uses since 3.75; before that, httpx
except ImportError:
    httpx = pytest.importorskip("httpx")

sys.path.insert(0, str(Path(__file__).parent / "fixtures"))
import recorded_engine  # noqa: E402
import test_gate_vendor_sdks as vendor  # noqa: E402
from mock_engine import MODEL, REPLY, MockEngine  # noqa: E402
from test_model_gate_openai import OpenaiGate  # noqa: E402

from dreamference.accounts import AccountsService, AccountsStore  # noqa: E402
from dreamference.vllm_server.model_gate_service import ModelGateService  # noqa: E402
from dreamference.vllm_server.model_gate_tls import ModelGateTls  # noqa: E402


@pytest.fixture
def gate(tmp_path, monkeypatch):
    lines: list[str] = []
    monkeypatch.setattr(ModelGateService, "log", classmethod(lambda cls, line: lines.append(line)))
    engine = MockEngine().start()
    folder = ModelGateTls.ensure(tmp_path / "tls", ["localhost"])
    state = tmp_path / "gate"
    state.mkdir()
    assert ModelGateTls.stage(folder, state)
    (state / "node.json").write_text(
        json.dumps({"node_id": "id-1", "name": "box", "primary_id": None}), encoding="utf-8"
    )
    store = AccountsStore(tmp_path / "a" / "accounts.db", primary_name="box", audit_sink=[].append)
    store.create_user("t-alice", "correct horse battery staple")
    key = store.mint_key("t-alice")
    accounts = AccountsService.server(AccountsService.build(store), port=0)
    threading.Thread(target=accounts.serve_forever, daemon=True).start()
    loop = asyncio.new_event_loop()
    service = ModelGateService(
        ("127.0.0.1", 0),
        ("127.0.0.1", engine.port),
        str(state),
        accounts=("127.0.0.1", accounts.server_address[1]),
        tls_dir=str(state / "tls"),
    )
    port = loop.run_until_complete(service.start())
    thread = threading.Thread(target=loop.run_forever, daemon=True)
    thread.start()

    def enforce(value: bool) -> None:
        (state / "auth.json").write_text(json.dumps({"enforce": value}), encoding="utf-8")
        service.auth.cache.clear()

    def client(api_key: str | None) -> "openai.OpenAI":
        return openai.OpenAI(
            base_url=f"https://localhost:{port}/v1",
            # The SDK insists on a key; the gate sees none when the header is stripped.
            api_key=api_key or "unused",
            max_retries=0,
            timeout=10,
            http_client=httpx.Client(
                verify=ssl.create_default_context(cafile=str(folder / "ca.pem")),
                event_hooks={"request": [] if api_key else [strip_authorization]},
            ),
        )

    yield {"client": client, "key": key, "enforce": enforce, "engine": engine, "service": service}
    loop.call_soon_threadsafe(service.server.close)
    loop.call_soon_threadsafe(loop.stop)
    thread.join(10)
    for server in (accounts,):
        server.shutdown()
        server.server_close()
    engine.stop()


def strip_authorization(request) -> None:
    request.headers.pop("Authorization", None)


def exercise(client) -> None:
    """Models, one response, one stream and one error, each parsed by the SDK."""
    assert MODEL in [model.id for model in client.models.list().data]
    reply = client.chat.completions.create(
        model=MODEL, messages=[{"role": "user", "content": "ping"}]
    )
    assert reply.choices[0].message.content == REPLY
    stream = client.chat.completions.create(
        model=MODEL, messages=[{"role": "user", "content": "ping"}], stream=True
    )
    assert (
        "".join(chunk.choices[0].delta.content or "" for chunk in stream if chunk.choices) == REPLY
    )
    with pytest.raises(openai.NotFoundError) as error:
        client.chat.completions.create(model="nope", messages=[{"role": "user", "content": "x"}])
    assert "`nope` does not exist" in str(error.value)  # the gate words the model error itself
    assert error.value.code == "model_not_found"


@pytest.mark.parametrize("mode", [False, True])
def test_the_sdk_with_a_per_user_key_is_served_over_tls(gate, mode):
    gate["enforce"](mode)
    exercise(gate["client"](gate["key"]))
    assert gate["service"].auth.unauthenticated == {}


def test_the_sdk_with_no_key_is_served_and_counted_when_not_enforcing(gate):
    gate["enforce"](False)
    exercise(gate["client"](None))
    counts = gate["service"].auth.unauthenticated
    assert sum(counts.values()) >= 3  # the open model list is not counted; the three posts are


def test_the_sdk_with_no_key_is_refused_when_enforcing(gate):
    gate["enforce"](True)
    client = gate["client"](None)
    assert MODEL in [model.id for model in client.models.list().data]  # open route
    seen = len(gate["engine"].seen)
    with pytest.raises(openai.AuthenticationError) as error:
        client.chat.completions.create(model=MODEL, messages=[{"role": "user", "content": "x"}])
    assert error.value.status_code == 401
    assert "ragon login" in str(error.value)
    assert len(gate["engine"].seen) == seen


def test_the_sdk_with_a_wrong_key_is_refused_in_both_modes(gate):
    for mode in (False, True):
        gate["enforce"](mode)
        with pytest.raises(openai.AuthenticationError):
            gate["client"]("sk-ragon-nope").chat.completions.create(
                model=MODEL, messages=[{"role": "user", "content": "x"}]
            )


# -- what the node lacks, with `[features] openai_api_gaps` on and off (RAGON_CLAUDE_API CA16) ---------

PARAMETERS = {"type": "object", "properties": {"city": {"type": "string"}}}
SCHEMA = {"type": "object", "properties": {"ok": {"type": "boolean"}}}
PICTURE = f"data:image/png;base64,{vendor.PIXEL}"
CALL = {"name": "weather", "arguments": '{"city": "Oslo"}'}
SAID = '{"ok": true}'


@pytest.fixture(params=[True, False], ids=["on", "off"])
def recorded(request, tmp_path):
    """A gate in front of the recorded engine: a call for a whole answer, text for a stream."""
    running = OpenaiGate(tmp_path / "gate", request.param)
    running.on = request.param
    running.service.auth.check = vendor.signed_in  # the tests above are about the sign-in

    def chat(body):
        if body.get("stream"):
            return recorded_engine.chunks({"content": SAID[:5]}, {"content": SAID[5:]})
        call = {"index": 0, "id": "call_1", "type": "function", "function": CALL}
        if not body.get("tools"):
            return recorded_engine.completion()
        return recorded_engine.completion({"content": None, "tool_calls": [call]}, "tool_calls")

    def respond(body):
        if not body.get("stream"):
            return [{"id": "i", "call_id": "call_1", "type": "function_call", **CALL}]
        text = {"type": "output_text", "text": SAID, "annotations": []}
        return [{"id": "m", "type": "message", "role": "assistant", "content": [text]}]

    running.engine.server.chat = chat
    running.engine.server.responses = respond
    yield running
    running.stop()


def check_what_was_read(gate, read):
    """What either SDK read, and what the engine was asked."""
    assert read["chat"] == read["response"] == CALL
    assert read["chatText"] == read["responseText"] == SAID
    notes = ("ignored=user", "ignored=truncation,tools.web_search")
    assert (read["chatNote"], read["responseNote"]) == (notes if gate.on else (None, None))
    assert read["older"] == (CALL if gate.on else None)
    if gate.on:
        assert read["missing"] == {"typed": True, "code": "unknown_url"}
    first, second = [
        next(b for p, _, b in gate.engine.seen if p == path)
        for path in ("/v1/chat/completions", "/v1/responses")
    ]
    assert first["messages"][0]["content"][1]["image_url"]["url"] == PICTURE
    assert second["input"][0]["content"][1]["image_url"] == PICTURE
    assert first["response_format"]["json_schema"]["schema"] == SCHEMA
    assert second["text"]["format"]["schema"] == SCHEMA
    assert len(second["tools"]) == (1 if gate.on else 2)


def test_the_python_sdk_names_what_the_node_lacks(recorded):
    client = openai.OpenAI(
        base_url=f"http://127.0.0.1:{recorded.port}/v1",
        api_key=vendor.KEY,
        max_retries=0,
        timeout=10,
    )
    picture = {"type": "image_url", "image_url": {"url": PICTURE}}
    messages = [{"role": "user", "content": [{"type": "text", "text": "What?"}, picture]}]
    chat = {
        "model": recorded_engine.MODEL,
        "messages": messages,
        "user": "u",
        "tools": [{"type": "function", "function": {"name": "weather", "parameters": PARAMETERS}}],
        "response_format": {
            "type": "json_schema",
            "json_schema": {"name": "answer", "schema": SCHEMA},
        },
    }
    shown = {"type": "input_image", "image_url": PICTURE, "detail": "auto"}
    asked = [{"type": "input_text", "text": "What?"}, shown]
    tool = {"type": "function", "name": "weather", "parameters": PARAMETERS, "strict": False}
    response = {
        "model": recorded_engine.MODEL,
        "input": [{"role": "user", "content": asked}],
        "truncation": "auto",
        "tools": [tool, {"type": "web_search"}],
        "text": {"format": {"type": "json_schema", "name": "answer", "schema": SCHEMA}},
    }
    first = client.chat.completions.with_raw_response.create(**chat)
    second = client.responses.with_raw_response.create(**response)
    call = first.parse().choices[0].message.tool_calls[0].function
    item = second.parse().output[0]
    read = {
        "chat": {"name": call.name, "arguments": call.arguments},
        "response": {"name": item.name, "arguments": item.arguments},
        "chatNote": first.headers.get("ragon-compat"),
        "responseNote": second.headers.get("ragon-compat"),
    }
    stream = client.chat.completions.create(**chat, stream=True)
    read["chatText"] = "".join(c.choices[0].delta.content or "" for c in stream if c.choices)
    events = list(client.responses.create(**response, stream=True))
    deltas = [event.delta for event in events if event.type == "response.output_text.delta"]
    read["responseText"] = "".join(deltas)
    assert events[-1].type == "response.completed"
    assert events[-1].response.output_text == SAID
    functions = [{"name": "weather", "parameters": PARAMETERS}]
    older = client.chat.completions.create(
        model=recorded_engine.MODEL, messages=messages, functions=functions
    )
    older = older.choices[0].message.function_call
    read["older"] = older and {"name": older.name, "arguments": older.arguments}
    with pytest.raises(openai.NotFoundError) as error:
        client.moderations.create(input="x")
    read["missing"] = {"typed": True, "code": error.value.code}
    check_what_was_read(recorded, read)


def test_the_typescript_sdk_names_what_the_node_lacks(recorded):
    check_what_was_read(recorded, vendor.typescript(recorded, "openai-gaps.mjs", PICTURE))
