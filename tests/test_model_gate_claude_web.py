"""Web search and web fetch on the Messages route (RAGON_CLAUDE_API §5.4, CL-45, row CA9).

The gate and its web service are the real ones and speak over their socket. Stand-ins play the
engine (`fixtures/recorded_engine.py`), `ragon-search`, `ragon-fetch` and `ragon airgapped`.
"""

import asyncio
import atexit
import base64
import http.client
import json
import os
import re
import shutil
import socket
import stat
import sys
import tempfile
import time
import tracemalloc
from pathlib import Path
from types import SimpleNamespace

import pytest

if os.name == "nt":
    pytest.skip("the gate and its Unix socket run on Linux", allow_module_level=True)

sys.path.insert(0, str(Path(__file__).parent / "fixtures"))
from picture_web import PNG, PictureWeb, level_off
from recorded_engine import MODEL, chunks, completion
from test_model_gate import _quiet_start
from test_model_gate_claude import ASK, OLD, Gate
from test_model_gate_claude_stream import assembled, kinds, stream

from dreamference.chat.api_sidecars import ApiSidecars
from dreamference.config import airgapped_resolver
from dreamference.config.airgapped_resolver import AirgappedResolver
from dreamference.mcp_server import web_tools
from dreamference.node import gate_web_service
from dreamference.node.gate_web_service import AIRGAPPED, GateWebService
from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server import model_gate, model_gate_claude, model_gate_claude_route
from dreamference.vllm_server import model_gate_claude_web as web
from dreamference.vllm_server.model_gate_claude_stream import ModelGateClaudeStream
from dreamference.vllm_server.model_gate_claude_thinking import ModelGateClaudeThinking
from dreamference.vllm_server.model_gate_claude_web import ModelGateClaudeWeb as Web
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

# These tests answer `subprocess.run` themselves, the question for the air-gap level included.
pytestmark = pytest.mark.usefixtures("airgap_off")

# As the vendor's reference has them, not as the code under test does.
VERSIONS = {
    "web_search": ("web_search_20250305", "web_search_20260209", "web_search_20260318"),
    "web_fetch": (
        "web_fetch_20250910",
        "web_fetch_20260209",
        "web_fetch_20260309",
        "web_fetch_20260318",
    ),
}
SEARCH = {"type": "web_search_20250305", "name": "web_search"}
FETCH = {"type": "web_fetch_20250910", "name": "web_fetch"}
CLOCK = {"name": "clock", "input_schema": {"type": "object", "properties": {}}}
PAGE = "https://example.com/lisbon"
FOUND = [
    {"title": "Lisbon", "url": PAGE, "snippet": "Sunny, 21 °C", "published": "2026-12-20"},
    {"title": "Porto", "url": "https://weather.test/porto", "snippet": "Rain"},
]
READ = {
    "url": PAGE,
    "final_url": PAGE,
    "status": 200,
    "content_type": "text/html",
    "title": "Lisbon today",
    "text": "It is sunny. See https://example.com/more for the week.",
    "truncated": False,
}


class Node:
    """A gate with its web service and the programs that service runs."""

    _PROGRAMS = ("ragon", "ragon-search", "ragon-fetch")
    _standins: Path | None = None

    @classmethod
    def _standin_bin(cls) -> Path:
        """One wrapper folder for the module so macOS scans each executable inode once."""
        if cls._standins is None or not cls._standins.is_dir():
            folder = Path(tempfile.mkdtemp(prefix="q3w-bin-", dir="/tmp"))
            for name in cls._PROGRAMS:
                wrapper = folder / name
                wrapper.write_text(
                    f'#!/bin/sh\nexec /bin/sh "$RAGON_TEST_NODE_DIR/{name}.sh" "$@"\n',
                    encoding="utf-8",
                )
                wrapper.chmod(0o700)
            atexit.register(shutil.rmtree, folder, True)
            cls._standins = folder
        return cls._standins

    def __init__(self, monkeypatch, switched_on=True):
        # A Unix socket's path has a small limit, which a test folder's could pass.
        self.folder = Path(tempfile.mkdtemp(prefix="q3w-", dir="/tmp"))
        self.bin = self._standin_bin()
        self.gate = Gate(self.folder / "gate", claude_api=switched_on)
        self.engine = self.gate.engine
        self.level("off")
        self.program("ragon-search", {"query": "q", "answers": [], "results": FOUND})
        self.program("ragon-fetch", READ)
        monkeypatch.setenv("RAGON_TEST_NODE_DIR", str(self.folder))
        monkeypatch.setenv("PATH", f"{self.bin}:/usr/bin:/bin")
        monkeypatch.setattr(web_tools, "BINARY_DIRS", ())
        monkeypatch.setattr(airgapped_resolver, "RESOLVE_TIMEOUT_SECONDS", 15.0)
        monkeypatch.setattr(
            AirgappedResolver, "binary", classmethod(lambda cls: str(self.bin / "ragon"))
        )
        self.lines = []
        monkeypatch.setattr(
            GateWebService, "log", classmethod(lambda cls, line: self.lines.append(line))
        )
        self.socket = self.gate.state / "runtime" / "web.sock"
        self.service = None
        if switched_on:
            serving = asyncio.run_coroutine_threadsafe(
                GateWebService.serve(self.socket), self.gate.loop
            )
            self.service = serving.result(10)

    def script(self, name, body):
        staging = self.folder / f".{name}.sh.tmp"
        staging.write_text(f"#!/bin/sh\n{body}\n", encoding="utf-8")
        staging.replace(self.folder / f"{name}.sh")

    def level(self, level):
        self.script("ragon", f"echo '{json.dumps({'level': level})}'")

    def program(self, name, answer, status=0):
        """A program that notes its arguments and prints an answer."""
        (self.folder / f"{name}.json").write_text(json.dumps(answer), encoding="utf-8")
        log = self.folder / f"{name}.log"
        self.script(
            name,
            f"printf '%s\\t' \"$@\" >> {log}; echo >> {log}\n"
            f"cat {self.folder / name}.json; exit {status}",
        )

    def ran(self, name):
        """The arguments of each run of a program."""
        log = self.folder / f"{name}.log"
        text = log.read_text(encoding="utf-8") if log.exists() else ""
        return [line.split("\t")[:-1] for line in text.splitlines()]

    def queue(self, *answers):
        for answer in answers:
            self.engine.queue(answer)

    def close(self):
        if self.service is not None:
            self.gate.loop.call_soon_threadsafe(self.service.close)
        self.gate.stop()
        shutil.rmtree(self.folder)


@pytest.fixture
def node(monkeypatch):
    running = Node(monkeypatch)
    yield running
    running.close()


def calls(*wanted, text=None, finish="tool_calls", **usage):
    """An answer of the engine that calls tools: (name, input) each."""
    made = [
        {
            "id": f"call_{index}",
            "type": "function",
            "function": {"name": name, "arguments": json.dumps(given)},
        }
        for index, (name, given) in enumerate(wanted)
    ]
    return completion({"content": text, "tool_calls": made}, finish=finish, usage=usage)


def streamed(answer):
    """The same answer as the engine streams it."""
    choice = answer["choices"][0]
    said = choice["message"]
    deltas = [{name: said[name]} for name in ("reasoning_content", "content") if said.get(name)]
    for index, call in enumerate(said.get("tool_calls") or []):
        deltas.append({"tool_calls": [{"index": index, **call}]})
    return chunks(*deltas, finish=choice["finish_reason"], usage=answer["usage"])


def search(query="weather Lisbon"):
    return ("web_search", {"query": query})


def fetch(url=PAGE):
    return ("web_fetch", {"url": url})


def message(node, streaming, *answers, **fields):
    """The message for a request, asked for whole or put together from its events."""
    if streaming:
        node.queue(*(streamed(answer) for answer in answers))
        return assembled(stream(node.gate, **fields)[1])
    node.queue(*answers)
    status, _, body = node.gate.ask(**fields)
    assert status == 200, body
    return body


def types(body):
    return [block["type"] for block in body["content"]]


def code(block):
    return block["content"]["error_code"]


both = pytest.mark.parametrize("streaming", [False, True], ids=["whole", "streamed"])

# -- the acceptance: search and fetch answer through the node's services ---------------------------


@both
def test_a_search_runs_on_the_node_and_the_model_goes_on_with_its_results(node, streaming):
    body = message(
        node,
        streaming,
        calls(search(), text="I will look."),
        completion({"content": "Sunny."}),
        tools=[SEARCH],
    )
    assert types(body) == ["text", "server_tool_use", "web_search_tool_result", "text"]
    _, use, result, said = body["content"]
    assert use["id"].startswith("srvtoolu_") and use["name"] == "web_search"
    assert use["input"] == {"query": "weather Lisbon"}
    assert result["tool_use_id"] == use["id"]
    first, second = result["content"]
    assert (first["type"], first["url"], first["title"]) == ("web_search_result", PAGE, "Lisbon")
    assert first["page_age"] == "2026-12-20" and second["page_age"] is None
    assert isinstance(first["encrypted_content"], str) and first["encrypted_content"]
    assert said["text"] == "Sunny." and body["stop_reason"] == "end_turn"
    assert node.ran("ragon-search") == [
        ["--json", "-n", "10", "-c", "general", "--", "weather Lisbon"]
    ]
    # What the model was offered, and what it read.
    before, after = node.engine.generated
    (offered,) = before["tools"]
    assert offered["function"]["name"] == "web_search"
    assert offered["function"]["parameters"]["required"] == ["query"]
    asked, answered = after["messages"][-2:]
    assert asked["content"] == "I will look."
    assert asked["tool_calls"][0]["id"] == answered["tool_call_id"] == use["id"]
    assert PAGE in answered["content"] and "Sunny, 21 °C" in answered["content"]
    # Both answers of the engine are counted.
    usage = body["usage"]
    assert usage["server_tool_use"] == {"web_search_requests": 1, "web_fetch_requests": 0}
    assert (usage["input_tokens"], usage["cache_read_input_tokens"]) == (8, 16)
    assert usage["output_tokens"] == 6


@both
def test_a_fetch_runs_on_the_node_for_public_addresses_only(node, streaming):
    body = message(
        node,
        streaming,
        calls(fetch()),
        completion(),
        tools=[{**FETCH, "max_content_tokens": 100}],
        messages=[{"role": "user", "content": f"Read {PAGE}."}],
    )
    assert types(body) == ["server_tool_use", "web_fetch_tool_result", "text"]
    page = body["content"][1]["content"]
    assert (page["type"], page["url"]) == ("web_fetch_result", PAGE)
    assert re.fullmatch(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ", page["retrieved_at"])
    document = page["content"]
    assert (document["type"], document["title"]) == ("document", "Lisbon today")
    assert document["source"] == {"type": "text", "media_type": "text/plain", "data": READ["text"]}
    assert node.ran("ragon-fetch") == [
        ["--json", "--public-only", "--max-chars", "400", "--", PAGE]
    ]
    assert READ["text"] in node.engine.generated[-1]["messages"][-1]["content"]
    assert body["usage"]["server_tool_use"]["web_fetch_requests"] == 1


@both
@pytest.mark.parametrize("tool", ["web_search", "web_fetch"])
def test_with_the_air_gap_on_a_call_is_refused_with_a_clear_error(node, streaming, tool):
    node.level("on")
    wanted, declared = (search(), SEARCH) if tool == "web_search" else (fetch(), FETCH)
    body = message(
        node,
        streaming,
        calls(wanted),
        completion(),
        tools=[declared],
        messages=[{"role": "user", "content": PAGE}],
    )
    result = body["content"][1]
    assert result["type"] == f"{tool}_tool_result"
    assert result["content"] == {
        "type": f"{tool}_tool_result_error",
        "error_code": "unavailable",
        "message": AIRGAPPED,
    }
    assert "/airgapped on" in AIRGAPPED
    assert AIRGAPPED in node.engine.generated[-1]["messages"][-1]["content"]
    assert node.ran("ragon-search") == node.ran("ragon-fetch") == []
    assert body["usage"]["server_tool_use"] is None
    # The level is read for every call: nothing is restarted when it changes.
    node.level("off")
    body = message(node, False, calls(search()), completion(), tools=[SEARCH])
    assert isinstance(body["content"][1]["content"], list)


def test_a_node_that_cannot_tell_its_level_sends_nothing(node):
    node.script("ragon", "exit 1")
    body = message(node, False, calls(search()), completion(), tools=[SEARCH])
    assert code(body["content"][1]) == "unavailable"
    assert node.ran("ragon-search") == []


def test_every_dated_version_is_offered_and_the_wrong_name_refused(node):
    versions = [(kind, name) for name, kinds in VERSIONS.items() for kind in kinds]
    for kind, name in versions:
        chat, compat = node.gate.sent(tools=[{"type": kind, "name": name}])
        assert chat["tools"][0]["function"]["name"] == name
        assert compat == f"mapped={kind}"
        assert f"tools.0.{kind}.name" in node.gate.refused(tools=[{"type": kind, "name": "x"}])
    idle = {"response_inclusion": "excluded", "use_cache": True, "citations": {"enabled": True}}
    _, compat = node.gate.sent(tools=[{**FETCH, **idle}])
    assert compat == "ignored=citations,response_inclusion; mapped=web_fetch_20250910"
    place = {"type": "approximate", "city": "Lisbon", "country": "PT"}
    chat, _ = node.gate.sent(tools=[{**SEARCH, "user_location": place}])
    assert "near Lisbon, PT" in chat["tools"][0]["function"]["description"]


def test_the_model_list_says_that_the_node_searches(node):
    status, _, body = node.gate.call("GET", f"/v1/models/{MODEL}", headers={"x-api-key": "k"})
    assert status == 200
    tools = body["capabilities"]["server_tools"]
    assert tools["supported"] and tools["web_search"]["supported"]
    assert not tools["code_execution"]["supported"]


def test_with_the_switch_off_there_is_no_route_and_no_service(monkeypatch, units):
    unit, asked = units
    monkeypatch.setattr(NodeSettings, "claude_api", classmethod(lambda cls: False))
    node = Node(monkeypatch, switched_on=False)
    try:
        status, _, _ = node.gate.ask(tools=[SEARCH])
        assert status == 404
        assert node.engine.generated == [] and node.ran("ragon-search") == []
        assert model_gate.ModelGate.start_web() is False
        assert not unit.exists() and asked == [] and not node.socket.exists()
    finally:
        node.close()


# -- the limits ------------------------------------------------------------------------------------


@both
def test_max_uses_holds_and_the_last_calls_say_so(node, streaming):
    body = message(
        node,
        streaming,
        calls(search("a"), search("b"), search("c")),
        completion(),
        tools=[{**SEARCH, "max_uses": 2}],
    )
    results = [block for block in body["content"] if block["type"] == "web_search_tool_result"]
    assert [isinstance(block["content"], list) for block in results] == [True, True, False]
    assert code(results[2]) == "max_uses_exceeded"
    assert len(node.ran("ragon-search")) == 2
    assert body["usage"]["server_tool_use"]["web_search_requests"] == 2


@both
def test_a_loop_at_its_limit_pauses_and_goes_on_when_the_client_returns_it(node, streaming):
    rounds = [calls(search(str(index))) for index in range(web.ROUNDS)]
    body = message(node, streaming, *rounds, tools=[{**SEARCH, "max_uses": 11}])
    assert body["stop_reason"] == "pause_turn"
    assert types(body) == ["server_tool_use", "web_search_tool_result"] * web.ROUNDS
    live = node.engine.generated[-1]["messages"]
    back = [*ASK["messages"], {"role": "assistant", "content": body["content"]}]
    more = [calls(search("x"), search("y")), completion()]
    body = message(node, False, *more, tools=[{**SEARCH, "max_uses": 11}], messages=back)
    # The model reads the same words again, so the engine's prefix cache holds.
    again = node.engine.generated[-2]["messages"]
    assert again[: len(live)] == live
    assert again[-1]["role"] == "tool"
    # `max_uses` is a turn's, and this is still the same turn.
    assert [isinstance(block["content"], list) for block in body["content"][2:4]] == [True, False]
    # A new question starts a new turn.
    fresh = [*back, {"role": "user", "content": "And now?"}]
    more = [calls(search("x"), search("y")), completion()]
    body = message(node, False, *more, tools=[{**SEARCH, "max_uses": 2}], messages=fresh)
    assert all(isinstance(block["content"], list) for block in body["content"][2:4])


def test_a_forced_call_is_forced_once(node):
    choice = {"type": "tool", "name": "web_search"}
    message(node, False, calls(search()), completion(), tools=[SEARCH], tool_choice=choice)
    first, second = node.engine.generated
    assert first["tool_choice"]["function"]["name"] == "web_search"
    assert second["tool_choice"] == "auto"


@both
def test_the_output_limit_is_the_whole_messages(node, streaming):
    body = message(
        node, streaming, calls(search(), completion_tokens=60), completion(), tools=[SEARCH]
    )
    assert [sent["max_tokens"] for sent in node.engine.generated] == [64, 4]
    assert body["stop_reason"] == "end_turn"
    body = message(node, streaming, calls(search(), completion_tokens=64), tools=[SEARCH])
    assert body["stop_reason"] == "max_tokens"
    assert types(body) == ["server_tool_use", "web_search_tool_result"]
    # A call the limit cut has a result too, so that the client can go on with the message.
    cut = calls(search(), finish="length", completion_tokens=64)
    body = message(node, streaming, cut, tools=[SEARCH])
    assert body["stop_reason"] == "max_tokens"
    assert types(body) == ["server_tool_use", "web_search_tool_result"]


@both
def test_results_that_fill_the_window_end_the_message(node, streaming):
    full = {
        "message": "The input (5000 tokens) is longer than the model's context length (4096 tokens)."
    }
    node.queue(streamed(calls(search())) if streaming else calls(search()))
    node.engine.server.queued.append((400, {"error": full}))
    body = message(node, streaming, tools=[SEARCH])
    assert body["stop_reason"] == "model_context_window_exceeded"
    assert types(body) == ["server_tool_use", "web_search_tool_result"]


@both
def test_a_smaller_limit_is_asked_for_when_the_results_took_the_room(node, streaming):
    tight = {
        "message": "Requested token count exceeds the model's maximum context length of 4096 "
        "tokens. You requested a total of 4120 tokens: 4090 tokens from the input messages and "
        "30 tokens for the completion."
    }
    answers = [calls(search()), completion()]
    first, last = (streamed(answer) if streaming else answer for answer in answers)
    node.engine.server.queued += [(200, first), (400, {"error": tight}), (200, last)]
    body = message(node, streaming, tools=[SEARCH])
    assert node.engine.generated[-1]["max_tokens"] == 6
    assert types(body)[-1] == "text"


# -- domains ---------------------------------------------------------------------------------------


@pytest.mark.parametrize(
    ("lists", "kept"),
    [
        ({}, [PAGE, "https://weather.test/porto"]),
        ({"allowed_domains": ["example.com"]}, [PAGE]),
        ({"allowed_domains": ["example.com/lis*"]}, [PAGE]),
        ({"allowed_domains": ["example.com/porto"]}, []),
        ({"allowed_domains": ["www.example.com"]}, []),
        ({"blocked_domains": ["example.com"]}, ["https://weather.test/porto"]),
        ({"blocked_domains": ["test"]}, [PAGE]),
    ],
)
def test_the_domain_lists_hold_for_a_search(node, lists, kept):
    body = message(node, False, calls(search("rain")), completion(), tools=[{**SEARCH, **lists}])
    rows = body["content"][1]["content"]
    assert isinstance(rows, list), rows
    assert [row["url"] for row in rows] == kept
    asked = node.ran("ragon-search")[0][-1]
    sites = [entry.partition("/")[0] for entry in lists.get("allowed_domains", [])]
    assert asked == "rain" + "".join(f" site:{site}" for site in sites)


def test_the_domain_lists_hold_for_a_search_under_slow_level_resolution(monkeypatch):
    first = Node(monkeypatch)
    try:
        first_inodes = [(first.bin / name).stat().st_ino for name in Node._PROGRAMS]
        first.script("ragon", f"sleep 5.2; echo '{json.dumps({'level': 'off'})}'")
        test_the_domain_lists_hold_for_a_search(
            first, {"allowed_domains": ["example.com/lis*"]}, [PAGE]
        )
    finally:
        first.close()
    second = Node(monkeypatch)
    try:
        assert [(second.bin / name).stat().st_ino for name in Node._PROGRAMS] == first_inodes
    finally:
        second.close()


def test_the_domain_lists_hold_for_a_fetch_and_for_where_it_leads(node):
    def fetched(url=PAGE, **lists):
        words = [{"role": "user", "content": url}]
        body = message(
            node, False, calls(fetch(url)), completion(), tools=[{**FETCH, **lists}], messages=words
        )
        return body["content"][1]["content"].get("error_code")

    assert fetched(allowed_domains=["example.com"]) is None
    assert fetched(blocked_domains=["other.test", "b.test"]) is None
    assert fetched(allowed_domains=["example.com/"]) is None
    # The program gets the lists, for it alone sees where each redirect leads.
    assert [line[2:-4] for line in node.ran("ragon-fetch")] == [
        ["--allow-domain=example.com"],
        ["--block-domain=other.test", "--block-domain=b.test"],
        ["--allow-domain=example.com/"],
    ]
    runs = len(node.ran("ragon-fetch"))
    assert fetched(allowed_domains=["other.test"]) == "url_not_allowed"
    assert fetched(blocked_domains=["example.com"]) == "url_not_allowed"
    # As the API has it: an entry with a path never matches an address to fetch.
    assert fetched(allowed_domains=["example.com/lisbon"]) == "url_not_allowed"
    assert len(node.ran("ragon-fetch")) == runs
    node.program("ragon-fetch", {**READ, "final_url": "https://elsewhere.test/"})
    assert fetched(allowed_domains=["example.com"]) == "url_not_allowed"


def test_a_domain_entry_covers_its_subdomains_and_what_is_below_its_path():
    def covers(entry, url):
        return Web.covers(entry, url, "web_search")

    assert covers("example.com", "https://docs.example.com/x")
    assert covers("Example.com", "http://EXAMPLE.com:8080/")
    assert not covers("example.com", "https://notexample.com/")
    assert not covers("example.com", "https://example.com.evil.test/")
    assert not covers("example.com", "https://example.com@evil.test/")
    assert not covers("docs.example.com", "https://example.com/")
    assert covers("example.com/blog", "https://example.com/blog/post-1")
    assert covers("example.com/blog", "https://example.com/blog?page=2")
    assert not covers("example.com/blog", "https://example.com/blogger")
    assert covers("example.com/*/articles", "https://example.com/en/articles/7")
    assert not covers("example.com/*/articles", "https://example.com/articles")
    assert covers("example.com/*", "https://example.com/")


def test_malformed_tools_are_refused_before_the_engine(node):
    refused = node.gate.refused
    lists = {"allowed_domains": ["a.test"], "blocked_domains": ["b.test"]}
    assert "only one of" in refused(tools=[{**SEARCH, **lists}])
    for entry in ("https://a.test", "*.a.test", "a*.test", "", "a test", "a.test?x", "bücher.test"):
        assert "allowed_domains.0" in refused(tools=[{**SEARCH, "allowed_domains": [entry]}])
    assert "allowed_domains" in refused(tools=[{**SEARCH, "allowed_domains": "a.test"}])
    for most in (0, -1, "2", True):
        assert "max_uses" in refused(tools=[{**SEARCH, "max_uses": most}])
    assert "unique" in refused(tools=[SEARCH, {**CLOCK, "name": "web_search"}])
    for rule in (
        {"other": {"type": "all"}},
        {"user_input": {"type": "only", "tools": []}},
        {"client_tool_results": {"type": "only", "tools": [{"name": "nope"}]}},
        {"server_tool_results": {"type": "except", "tools": [{"name": "clock"}]}},
    ):
        assert "url_sources" in refused(tools=[{**FETCH, "url_sources": rule}, CLOCK])


# -- which addresses may be fetched ----------------------------------------------------------------


def test_only_an_address_the_conversation_gave_is_fetched(node):
    def fetched(url, *words, system=None, **rules):
        node.queue(calls(fetch(url)), completion())
        fields = {"system": system} if system else {}
        tools = [{**FETCH, **rules}, CLOCK, SEARCH]
        status, _, body = node.gate.ask(messages=list(words), tools=tools, **fields)
        assert status == 200, body
        found = body["content"][1]["content"]
        return found.get("error_code", "fetched")

    def user(text):
        return {"role": "user", "content": text}

    def clock(text):
        use = {"type": "tool_use", "id": "t1", "name": "clock", "input": {}}
        result = {"type": "tool_result", "tool_use_id": "t1", "content": text}
        return [
            user("go"),
            {"role": "assistant", "content": [use]},
            {"role": "user", "content": [result]},
        ]

    unknown = "url_not_in_prior_context"
    assert fetched(PAGE, user(f"See [this]({PAGE}).")) == "fetched"
    assert fetched(f"{PAGE}#top", user(f"“{PAGE}”, please")) == "fetched"
    assert fetched("https://example.com/", user("What does example.com say?")) == "fetched"
    assert fetched(PAGE, user("Hello")) == unknown
    assert fetched(f"{PAGE}?leak=1", user(PAGE)) == unknown
    assert fetched(PAGE[:-1], user(PAGE)) == unknown
    assert fetched(PAGE, user("Hello"), system=f"Use {PAGE}") == unknown
    said = {"role": "assistant", "content": f"There is {PAGE}"}
    assert fetched(PAGE, user("Hi"), said, user("Read it")) == unknown
    assert fetched(PAGE, *clock(json.dumps({"url": PAGE}))) == "fetched"
    none = {"client_tool_results": {"type": "none"}}
    assert fetched(PAGE, *clock(PAGE), url_sources=none) == unknown
    only = {"type": "only", "tools": [{"type": "tool_reference", "name": "clock"}]}
    assert fetched(PAGE, *clock(PAGE), url_sources={"client_tool_results": only}) == "fetched"
    but = {"client_tool_results": {**only, "type": "except"}}
    assert fetched(PAGE, *clock(PAGE), url_sources=but) == unknown
    assert fetched(PAGE, user(PAGE), url_sources={"user_input": {"type": "none"}}) == unknown
    assert fetched(f"https://example.com/{'a' * 250}", user(PAGE)) == "url_too_long"
    for bad in ("file:///etc/passwd", "example.com", "http://", "  "):
        assert fetched(bad, user(bad)) == "invalid_tool_input"


def test_an_address_a_search_or_a_page_gave_may_be_fetched_next(node):
    rounds = [calls(search()), calls(fetch()), calls(fetch("https://example.com/more"))]
    body = message(node, False, *rounds, completion(), tools=[SEARCH, FETCH])
    assert len(node.ran("ragon-fetch")) == 2
    # And so it is in the next request, which only has the blocks.
    back = [
        *ASK["messages"],
        {"role": "assistant", "content": body["content"]},
        {"role": "user", "content": "Read more"},
    ]
    more = [calls(fetch("https://example.com/more")), completion()]
    body = message(node, False, *more, tools=[SEARCH, FETCH], messages=back)
    assert body["content"][1]["content"]["type"] == "web_fetch_result"


# -- failures --------------------------------------------------------------------------------------


@pytest.mark.parametrize(
    ("answer", "expected"),
    [
        ({"error": "Dns Failed", "refused": "not_public"}, "url_not_allowed"),
        ({"error": "Dns Failed", "refused": "not_allowed"}, "url_not_allowed"),
        ({"error": "Dns Failed", "refused": "proxied"}, "unavailable"),
        ({"error": "request failed: HTTP 404 Not Found for url: x"}, "url_not_accessible"),
        ({"error": "request failed: Connection refused 10.1.2.3"}, "url_not_accessible"),
        ({"error": "not text: image/png, 12 bytes"}, "unsupported_content_type"),
        ({"error": "something else at /home/x"}, "unavailable"),
    ],
)
def test_a_failed_fetch_has_the_apis_code_and_no_detail_of_the_node(node, answer, expected):
    node.program("ragon-fetch", answer, status=1)
    words = [{"role": "user", "content": PAGE}]
    body = message(node, False, calls(fetch()), completion(), tools=[FETCH], messages=words)
    failed = body["content"][1]["content"]
    assert (failed["type"], failed["error_code"]) == ("web_fetch_tool_result_error", expected)
    assert not re.search(r"10\.1|/home|Dns", failed["message"])
    assert node.lines == [f"{expected}: {failed['message']}"]
    assert body["stop_reason"] == "end_turn"


def test_neither_the_answer_nor_the_journal_has_what_a_client_read_or_searched(node):
    """A program's own words name the address or the query (DREAMFERENCE_LOGGING.md §7.4)."""
    private = "https://example.com/q7marker"
    said = f"request failed: HTTP 404 Not Found for url: {private}"
    node.program("ragon-fetch", {"error": said}, status=1)
    node.program("ragon-search", {"error": "no answer to q7marker"}, status=1)
    words = [{"role": "user", "content": private}]
    wanted = calls(fetch(private), search("q7marker"))
    body = message(node, False, wanted, completion(), tools=[FETCH, SEARCH], messages=words)
    failed = [block["content"] for block in body["content"] if "content" in block]
    assert [one["error_code"] for one in failed] == ["url_not_accessible", "unavailable"]
    assert failed[0]["message"] == "The page answered HTTP 404."
    assert "q7marker" not in json.dumps(failed)
    # Neither when a program dies without an answer, nor for a line that is no request.
    node.script("ragon-fetch", 'echo "panicked at $*" >&2; exit 3')
    message(node, False, calls(fetch(private)), completion(), tools=[FETCH], messages=words)
    with asking(node, b'{"tool": "q7marker'):
        pass
    until(lambda: len(node.lines) == 4)
    assert "q7marker" not in "".join(node.lines)


def test_a_ragon_fetch_without_the_guard_fetches_nothing(node):
    """An older program does not know `--public-only`: it is told apart, never run without it."""
    node.script("ragon-fetch", "echo \"error: unexpected argument '--public-only'\" >&2; exit 2")
    words = [{"role": "user", "content": PAGE}]
    body = message(node, False, calls(fetch()), completion(), tools=[FETCH], messages=words)
    assert code(body["content"][1]) == "unavailable"


def test_a_service_that_is_down_and_a_bad_query_are_error_results(node):
    node.program("ragon-search", {"error": "cannot reach http://127.0.0.1:8888"}, status=1)
    wanted = [search(), ("web_search", {}), search(" "), search("q" * 1001)]
    body = message(node, False, calls(*wanted), completion(), tools=[SEARCH])
    codes = [code(block) for block in body["content"] if "content" in block]
    assert codes == ["unavailable", "invalid_tool_input", "invalid_tool_input", "query_too_long"]
    assert "8888" not in json.dumps(body)
    node.socket.unlink()
    body = message(node, False, calls(search()), completion(), tools=[SEARCH])
    assert code(body["content"][1]) == "unavailable"


def test_a_search_that_found_nothing_is_an_empty_list(node):
    node.program("ragon-search", {"query": "q", "results": []})
    body = message(node, False, calls(search()), completion(), tools=[SEARCH])
    assert body["content"][1]["content"] == []
    assert "found nothing" in node.engine.generated[-1]["messages"][-1]["content"]


def test_a_malformed_block_is_the_clients_error(node):
    use = {"type": "server_tool_use", "id": "s1", "name": "web_search", "input": {"query": "q"}}
    result = {"type": "web_search_tool_result", "tool_use_id": "s1", "content": []}
    wrong = [
        ("content.0.type", [{**use, "type": ["server_tool_use"]}]),
        ("content.0.type", [{**use, "type": {}}]),
        ("content.0.id", [{**use, "id": ["s1"]}, result]),
        ("content.0.id", [{**use, "id": {"a": 1}}]),
        ("content.0.name", [{**use, "name": ["web_search"]}]),
        ("content.0.input", [{**use, "input": ["query"]}]),
        ("content.0.input", [{**use, "input": "query"}]),
        ("content.1.type", [use, {**result, "type": []}]),
        ("content.1.tool_use_id", [use, {**result, "tool_use_id": ["s1"]}]),
        ("content.1.tool_use_id", [use, {**result, "tool_use_id": None}]),
    ]
    for tools in ([SEARCH], []):
        for place, blocks in wrong:
            words = [*ASK["messages"], {"role": "assistant", "content": blocks}]
            said = node.gate.refused(tools=tools, messages=words)
            assert said.startswith(f"messages.1.{place}: Input should be"), said
    only = {"client_tool_results": {"type": "only", "tools": [{"name": ["clock"]}]}}
    assert "url_sources" in node.gate.refused(tools=[{**FETCH, "url_sources": only}, CLOCK])


# -- the service's queue ---------------------------------------------------------------------------


def until(holds, limit=10.0):
    """Waits for something the service does on its own."""
    end = time.monotonic() + limit
    while not holds():
        assert time.monotonic() < end, "it did not happen"
        time.sleep(0.01)


def asking(node, asked):
    """A connection to the service that has sent one line, or a search for a text."""
    line = asked if isinstance(asked, bytes) else json.dumps({"tool": "web_search", "query": asked})
    connection = socket.socket(socket.AF_UNIX)
    connection.settimeout(10)
    connection.connect(str(node.socket))
    connection.sendall((line if isinstance(line, bytes) else line.encode()) + b"\n")
    return connection


def answered(connection):
    with connection, connection.makefile("rb") as lines:
        return json.loads(lines.readline())


@pytest.fixture
def held(node):
    """Searches that note their process and their query, and run until `go` is there."""
    node.script(
        "ragon-search",
        f'for last; do :; done; echo "$$ $last" >> {node.folder}/started\n'
        f"while [ -d {node.folder} ] && [ ! -e {node.folder}/go ]; do sleep 0.02; done\n"
        f"cat {node.folder}/ragon-search.json",
    )

    def started():
        path = node.folder / "started"
        lines = path.read_text(encoding="utf-8").splitlines() if path.exists() else []
        return {query: int(pid) for pid, query in map(str.split, lines)}

    yield started
    (node.folder / "go").touch()


def runs(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    return True


def test_the_service_runs_a_few_at_once(node, held):
    assert stat.S_IMODE(node.socket.stat().st_mode) == 0o600
    most = gate_web_service.AT_ONCE
    connections = [asking(node, f"q{index}") for index in range(most + 2)]
    until(lambda: len(held()) == most)
    time.sleep(0.2)
    assert len(held()) == most
    (node.folder / "go").touch()
    assert all(answered(one)["results"] == FOUND for one in connections)
    assert len(held()) == most + 2


def test_a_request_whose_client_leaves_the_queue_never_runs(node, held):
    running = [asking(node, f"q{index}") for index in range(gate_web_service.AT_ONCE)]
    until(lambda: len(held()) == len(running))
    gone, stays = asking(node, "gone"), asking(node, "stays")
    gone.close()
    time.sleep(0.2)
    (node.folder / "go").touch()
    assert answered(stays)["results"] == FOUND
    assert all(answered(one)["results"] == FOUND for one in running)
    assert "gone" not in held() and "stays" in held()


def test_a_client_that_leaves_ends_its_program_and_frees_its_place(node, held):
    running = [asking(node, f"q{index}") for index in range(gate_web_service.AT_ONCE)]
    until(lambda: len(held()) == len(running))
    waits = asking(node, "waits")
    pid = held()["q0"]
    assert runs(pid)
    running.pop(0).close()
    until(lambda: not runs(pid))
    until(lambda: "waits" in held())
    assert all(runs(held()[f"q{index}"]) for index in range(1, gate_web_service.AT_ONCE))
    (node.folder / "go").touch()
    assert all(answered(one)["results"] == FOUND for one in (*running, waits))


@both
def test_an_api_client_that_leaves_ends_its_search(node, held, streaming):
    answer = calls(search("alone"))
    node.queue(streamed(answer) if streaming else answer)
    client = http.client.HTTPConnection("127.0.0.1", node.gate.port, timeout=10)
    asked = {**ASK, "tools": [SEARCH], "stream": streaming}
    client.request("POST", "/v1/messages", json.dumps(asked), OLD)
    until(lambda: "alone" in held())
    client.close()
    until(lambda: not runs(held()["alone"]))


def test_a_full_queue_and_a_long_wait_are_told(node, held, monkeypatch):
    monkeypatch.setattr(gate_web_service, "MOST_WAITING", 1)
    running = [asking(node, f"q{index}") for index in range(gate_web_service.AT_ONCE)]
    until(lambda: len(held()) == len(running))
    waits = asking(node, "waits")
    time.sleep(0.2)
    assert answered(asking(node, "full"))["error_code"] == "too_many_requests"
    waits.close()
    time.sleep(0.2)
    monkeypatch.setattr(gate_web_service, "QUEUE_TIMEOUT_S", 0.1)
    # The model and the client are told so, and the turn goes on.
    body = message(node, False, calls(search("late")), completion(), tools=[SEARCH])
    assert code(body["content"][1]) == "too_many_requests"
    assert body["content"][1]["content"]["message"] == gate_web_service.BUSY["message"]
    (node.folder / "go").touch()
    assert all(answered(one)["results"] == FOUND for one in running)
    assert set(held()) == {f"q{index}" for index in range(gate_web_service.AT_ONCE)}


def test_the_calls_of_one_answer_do_not_fill_the_queue(node, monkeypatch):
    monkeypatch.setattr(gate_web_service, "MOST_WAITING", 1)
    many = [search(str(index)) for index in range(3 * gate_web_service.AT_ONCE)]
    body = message(node, False, calls(*many), completion(), tools=[SEARCH])
    results = [block["content"] for block in body["content"] if "content" in block]
    assert len(results) == len(many) and all(isinstance(one, list) for one in results)


def test_a_domain_list_that_cannot_be_read_is_not_dropped(node):
    for wrong in ("example.com", [1], {"a": 1}, None):
        line = json.dumps({"tool": "web_fetch", "url": PAGE, "allowed": wrong}).encode()
        assert answered(asking(node, line))["error_code"] == "invalid_tool_input"
    assert node.ran("ragon-fetch") == []


# -- the stream ------------------------------------------------------------------------------------


def test_the_events_are_one_messages_and_a_result_comes_whole(node, monkeypatch):
    monkeypatch.setattr(model_gate_claude_route, "PING_S", 0.1)
    node.script("ragon-search", f"sleep 0.5; cat {node.folder}/ragon-search.json")
    node.queue(streamed(calls(search(), text="Look.")), streamed(completion({"content": "Sunny."})))
    _, events = stream(node.gate, tools=[SEARCH])
    shown = [event for event in events if event["type"] != "ping"]
    assert len(events) - len(shown) >= 2  # A client is told that the node is at work.
    block = ["content_block_start", "content_block_delta", "content_block_stop"]
    call = [block[0], block[1], block[1], block[2]]
    end = ["message_delta", "message_stop"]
    assert kinds(shown) == ["message_start", *block, *call, block[0], block[2], *block, *end]
    indexes = [event["index"] for event in shown if "index" in event]
    assert indexes == sorted(indexes) and set(indexes) == {0, 1, 2, 3}
    start = next(event for event in shown if event.get("index") == 1)["content_block"]
    assert (start["type"], start["input"]) == ("server_tool_use", {})
    assert shown[-2]["usage"]["server_tool_use"]["web_search_requests"] == 1


def test_a_stream_without_web_tools_keeps_nothing_of_what_it_passed_on():
    """It had a copy of all the text made for every piece of it."""
    relay = ModelGateClaudeStream({}, MODEL, ModelGateClaudeThinking(None, {}))
    said = [{"choices": [{"delta": {"content": f"{index:0100}"}}]} for index in range(12_000)]
    relay.feed(said[0])
    tracemalloc.start()
    try:
        before = tracemalloc.get_traced_memory()[0]
        events = sum(len(relay.feed(chunk)) for chunk in said[1:])
        kept = tracemalloc.get_traced_memory()[0] - before
    finally:
        tracemalloc.stop()
    assert events == len(said) - 1
    assert kept < 50_000  # Of 1.2 MB.


# -- the conversation ------------------------------------------------------------------------------


@both
def test_beside_a_clients_tool_a_call_waits_until_the_client_is_back(node, streaming):
    mixed = calls(search(), ("clock", {}), text="Both.")
    body = message(node, streaming, mixed, tools=[SEARCH, CLOCK])
    assert body["stop_reason"] == "tool_use"
    assert types(body) == ["text", "server_tool_use", "tool_use"]
    assert node.ran("ragon-search") == []
    _, use, own = body["content"]
    result = {"type": "tool_result", "tool_use_id": own["id"], "content": "noon"}
    words = [
        *ASK["messages"],
        {"role": "assistant", "content": body["content"]},
        {"role": "user", "content": [result]},
    ]
    body = message(
        node, streaming, completion({"content": "Noon."}), tools=[SEARCH, CLOCK], messages=words
    )
    # The answer starts with the result of the call that waited.
    assert types(body) == ["web_search_tool_result", "text"]
    assert body["content"][0]["tool_use_id"] == use["id"]
    read = node.engine.generated[-1]["messages"][-3:]
    assert [m["role"] for m in read] == ["assistant", "tool", "tool"]
    assert {m["tool_call_id"] for m in read[1:]} == {use["id"], own["id"]}
    # Later the client returns the result where it got it, and the model reads the same.
    words += [
        {"role": "assistant", "content": body["content"]},
        {"role": "user", "content": "Thanks"},
    ]
    chat, _ = node.gate.sent(tools=[SEARCH, CLOCK], messages=words)
    assert chat["messages"][-5:-2] == read
    # A new question while a call still waits is refused, as the API does, and so is a lost tool.
    late = [*words[:2], {"role": "user", "content": [result, {"type": "text", "text": "And?"}]}]
    assert "without a corresponding" in node.gate.refused(tools=[SEARCH, CLOCK], messages=late)
    assert "no `web_search` tool" in node.gate.refused(tools=[CLOCK], messages=words[:3])


def test_a_conversation_from_elsewhere_is_read(node):
    use = {"type": "server_tool_use", "id": "s1", "name": "web_search", "input": {"query": "q"}}
    row = {"type": "web_search_result", "url": PAGE, "title": "T", "encrypted_content": "Eqgf"}
    result = {"type": "web_search_tool_result", "tool_use_id": "s1", "content": [row]}
    failed = {
        "type": "web_search_tool_result",
        "tool_use_id": "s1",
        "content": {"type": "web_search_tool_result_error", "error_code": "max_uses_exceeded"},
    }
    for block, read in ((result, PAGE), (failed, "may not be used again")):
        words = [
            *ASK["messages"],
            {"role": "assistant", "content": [use, block, {"type": "text", "text": "So."}]},
            {"role": "user", "content": "And?"},
        ]
        chat, compat = node.gate.sent(messages=words)  # The tool need not be offered any more.
        roles = [m["role"] for m in chat["messages"]]
        assert roles == ["user", "assistant", "tool", "assistant", "user"]
        assert read in chat["messages"][2]["content"] and compat == ""
    lost = [*ASK["messages"], {"role": "assistant", "content": [result]}, ASK["messages"][0]]
    assert "unexpected `tool_use_id`" in node.gate.refused(messages=lost)


@pytest.mark.parametrize(
    ("content", "read", "left_out"),
    [
        ("Lisbon is sunny.", "Lisbon is sunny.", False),
        (
            [{"type": "text", "text": "Lisbon"}, {"type": "text", "text": "is sunny."}],
            "Lisbon\n\nis sunny.",
            False,
        ),
        (
            [
                {"type": "image", "source": {"type": "url", "url": PAGE}},
                {"type": "text", "text": "x"},
            ],
            "x",
            True,
        ),
        ([], "[This document could not be read on this node.]", True),
    ],
    ids=["string", "texts", "picture-and-text", "nothing"],
)
def test_the_text_of_a_page_given_as_content_reaches_the_model(node, content, read, left_out):
    """#2148: the node read only pages that came as one text."""
    document = {"type": "document", "title": "T", "source": {"type": "content", "content": content}}
    page = {"type": "web_fetch_result", "url": PAGE, "content": document}
    use = {"type": "server_tool_use", "id": "s1", "name": "web_fetch", "input": {"url": PAGE}}
    result = {"type": "web_fetch_tool_result", "tool_use_id": "s1", "content": page}
    words = [
        *ASK["messages"],
        {"role": "assistant", "content": [use, result]},
        {"role": "user", "content": "And?"},
    ]
    chat, compat = node.gate.sent(messages=words)
    assert chat["messages"][2]["content"] == (
        f"<document>\n<source>{PAGE}</source>\n<title>T</title>\n{read}\n</document>"
    )
    assert ("document" in compat) is left_out, "a picture that is left out is named"


@both
def test_the_models_reasoning_goes_on_with_it_after_a_search(node, streaming):
    first, last = calls(search()), completion({"content": "Sunny."})
    first["choices"][0]["message"]["reasoning_content"] = "I should look."
    node.queue(*(streamed(answer) if streaming else answer for answer in (first, last)))
    fields = {"tools": [SEARCH], "thinking": {"type": "adaptive"}}
    body = assembled(stream(node.gate, **fields)[1]) if streaming else node.gate.ask(**fields)[2]
    assert types(body) == ["thinking", "server_tool_use", "web_search_tool_result", "text"]
    asked = node.engine.generated[-1]["messages"][-2]
    assert asked["reasoning_content"] == "I should look." and len(asked["tool_calls"]) == 1


def test_an_image_by_address_is_there_beside_a_call_that_waited(node, monkeypatch):
    pictures = PictureWeb().start(monkeypatch)
    node.gate.service.auth.fetch = level_off
    source = {"type": "url", "url": "http://pictures.example/a.png"}
    ask = {"role": "user", "content": [{"type": "image", "source": source}]}
    try:
        node.queue(calls(search(), ("clock", {})), completion())
        fields = {"tools": [SEARCH, CLOCK]}
        _, _, body = node.gate.ask(messages=[ask], **fields)
        noon = {"type": "tool_result", "tool_use_id": body["content"][1]["id"], "content": "noon"}
        back = {"role": "assistant", "content": body["content"]}
        words = [ask, back, {"role": "user", "content": [noon]}]
        _, _, body = node.gate.ask(messages=words, **fields)
    finally:
        pictures.stop()
    assert types(body) == ["web_search_tool_result", "text"]
    asked = node.engine.generated[-1]["messages"]
    assert [m["role"] for m in asked] == ["user", "assistant", "tool", "tool"]
    assert asked[0]["content"][0]["image_url"]["url"].startswith("data:image/png;base64,")
    assert len(pictures.seen) == 2  # Once a request.


@pytest.mark.parametrize("route", ["messages", "stream", "count_tokens"])
def test_images_over_the_limit_are_refused_before_a_call_that_waited(node, monkeypatch, route):
    pictures = PictureWeb().start(monkeypatch)
    node.gate.service.auth.fetch = level_off
    data = base64.b64encode(PNG + bytes(3000)).decode()
    pictures.pages["/a.png"] = (200, {}, PNG + bytes(3000))
    limit = 2 * len(f"data:image/png;base64,{data}") - 1
    monkeypatch.setattr(model_gate_claude, "BODY_LIMIT", limit)
    sources = [
        {"type": "base64", "media_type": "image/png", "data": data},
        {"type": "url", "url": "http://pictures.example/a.png"},
    ]
    use = {"type": "server_tool_use", "id": "s1", "name": "web_search", "input": {"query": "q"}}
    clock = {"type": "tool_use", "id": "t1", "name": "clock", "input": {}}
    noon = {"type": "tool_result", "tool_use_id": "t1", "content": "noon"}
    asked = {**ASK, "tools": [SEARCH, CLOCK]}
    asked["messages"] = [
        {"role": "user", "content": [{"type": "image", "source": source} for source in sources]},
        {"role": "assistant", "content": [use, clock]},
        {"role": "user", "content": [noon]},
    ]
    path = "/v1/messages"
    if route == "count_tokens":
        path = f"{path}/count_tokens"
        del asked["max_tokens"]
    asked |= {"stream": True} if route == "stream" else {}
    client = http.client.HTTPConnection("127.0.0.1", node.gate.port, timeout=20)
    try:
        client.request("POST", path, json.dumps(asked), OLD)
        answer = client.getresponse()
        said = answer.read()
    finally:
        client.close()
        pictures.stop()
    assert answer.status == 413 and b"request_too_large" in said
    assert node.ran("ragon-search") == []
    assert node.engine.generated == node.engine.counted == []


def test_a_prefilled_answer_goes_on_after_a_search(node):
    words = [*ASK["messages"], {"role": "assistant", "content": "The weather"}]
    message(node, False, calls(search(), text=" is"), completion(), tools=[SEARCH], messages=words)
    first, second = node.engine.generated
    assert first["continue_final_message"] is True and "continue_final_message" not in second
    assert [m["role"] for m in second["messages"]] == ["user", "assistant", "tool"]
    assert second["messages"][1]["content"] == "The weather is"


# -- the service's unit ----------------------------------------------------------------------------


@pytest.fixture
def units(monkeypatch, tmp_path):
    """The service's unit folder and what systemctl was asked."""
    asked = []
    monkeypatch.setattr(GateWebService, "unit_dir", classmethod(lambda cls: tmp_path))
    monkeypatch.setattr(
        GateWebService, "systemctl", classmethod(lambda cls, *args: asked.append(args) or 0)
    )
    monkeypatch.setattr(gate_web_service.shutil, "which", lambda name: f"/usr/bin/{name}")
    return tmp_path / gate_web_service.UNIT, asked


def test_the_service_starts_and_stops_with_the_switch(units, monkeypatch):
    unit, asked = units
    monkeypatch.setattr(NodeSettings, "claude_api", classmethod(lambda cls: False))
    assert model_gate.ModelGate.start_web() is False
    assert model_gate.ModelGate.stop_web() is True
    assert not unit.exists() and asked == []
    monkeypatch.setattr(NodeSettings, "claude_api", classmethod(lambda cls: True))
    assert model_gate.ModelGate.start_web() is True
    text = unit.read_text(encoding="utf-8")
    assert f"ExecStart={sys.executable} -m dreamference.node.gate_web_service\n" in text
    name = unit.name
    assert asked == [("daemon-reload",), ("enable", name), ("restart", name)]
    asked.clear()
    monkeypatch.setattr(NodeSettings, "claude_api", classmethod(lambda cls: False))
    assert model_gate.ModelGate.start_web() is False
    assert asked == [("disable", "--now", name)]


def test_without_systemd_the_command_is_named(units, monkeypatch, capsys):
    monkeypatch.setattr(gate_web_service.shutil, "which", lambda name: None)
    assert GateWebService.ensure_running() is False
    assert "dreamference.node.gate_web_service" in capsys.readouterr().out
    assert GateWebService.stop() is True


def test_the_gate_and_the_service_name_the_same_socket():
    folder = model_gate.GATE_DIR
    assert GateWebService.socket_path() == folder.joinpath(*web.SOCKET)
    assert "model_gate_claude_web.py" in [path.name for path in model_gate.CLAUDE_SOURCES]


class Systemd:
    """The user's systemd: whether the service runs, by what it was asked."""

    def __init__(self):
        self.runs = False
        self.refuses = False

    def __call__(self, *asked):
        if self.refuses:
            return 1
        if asked[0] == "restart":
            self.runs = True
        elif asked[:2] == ("disable", "--now"):
            self.runs = False
        return 0


@pytest.fixture
def systemd(units, monkeypatch):
    """The service as an earlier start with the switch on left it: running."""
    machine = Systemd()
    monkeypatch.setattr(GateWebService, "systemctl", classmethod(lambda cls, *a: machine(*a)))
    monkeypatch.setattr(NodeSettings, "claude_api", classmethod(lambda cls: True))
    monkeypatch.setattr(model_gate.ModelGate, "stop", classmethod(lambda cls, port: None))
    monkeypatch.setattr(model_gate.ModelGate, "stop_accounts", classmethod(lambda cls: True))
    # The same switch asks docker for the API's side services (#921): none runs here.
    monkeypatch.setattr(ApiSidecars, "state", classmethod(lambda cls, sidecar: ""))
    assert model_gate.ModelGate.start_web() and machine.runs
    return machine


def launch(monkeypatch, gate_starts, **options):
    manager = VLLMServerManager()
    built, events = _quiet_start(monkeypatch, manager, gate_starts=gate_starts)
    manager.start_server(model="qwen3.8-27b-nvfp4-dflash2", background=False, **options)
    # Either way the engine serves the port itself, as it did.
    return built[-1]["gate"], ("docker", "run") in events


ENDS = {
    "a gate that did not start": lambda patch: launch(patch, gate_starts=False),
    "a start without the gate": lambda patch: launch(patch, gate_starts=True, gate=False),
    "stop": lambda patch: stopped(patch, "stop_server"),
    "remove": lambda patch: stopped(patch, "remove_server"),
    "a launch given up": lambda patch: stopped(patch, "_abandon_launch"),
}


def stopped(monkeypatch, method):
    done = SimpleNamespace(returncode=0, stdout="", stderr="")
    monkeypatch.setattr("subprocess.run", lambda *args, **kwargs: done)
    monkeypatch.setattr(model_gate.ModelGate, "remove", classmethod(lambda cls, port: None))
    getattr(VLLMServerManager(), method)(8000)
    return False, True


@pytest.mark.parametrize("end", ENDS)
def test_the_service_ends_with_the_gate_however_that_ends(systemd, monkeypatch, capsys, end):
    assert ENDS[end](monkeypatch) == (False, True)
    assert not systemd.runs
    assert "did not stop" not in capsys.readouterr().out


@pytest.mark.parametrize("end", ENDS)
def test_a_service_that_does_not_stop_is_told_and_holds_nothing_up(
    systemd, monkeypatch, capsys, end
):
    systemd.refuses = True
    assert ENDS[end](monkeypatch) == (False, True)
    out = capsys.readouterr().out
    assert "did not stop" in out and f"disable --now {gate_web_service.UNIT}" in out


def test_a_start_behind_the_gate_leaves_the_service_running(systemd, monkeypatch):
    assert launch(monkeypatch, gate_starts=True) == (True, True)
    assert systemd.runs
