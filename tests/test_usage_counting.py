"""One meter counts every model request on HTTP, once (specs/DREAMFERENCE_USAGE_LIMITS.md, row W2).

The rows are read from the primary's own file, as the limits will read them. The gate is the real
one: staged, in a process of its own, where nodes and accounts matter, and in this process with an
engine that sends exact bytes everywhere else.
"""

import asyncio
import base64
import contextlib
import http.client
import json
import re
import socket
import sqlite3
import threading
import time
import tracemalloc
from typing import ClassVar

import pytest

from dreamference.node.group_endpoint import forward_request
from dreamference.vllm_server import (
    model_gate_adapters,
    model_gate_claude_route,
    model_gate_key_meter,
    model_gate_nodes,
    model_gate_raw_usage,
    model_gate_service,
    model_gate_unframed,
)
from tests.fixtures.recorded_engine import completion
from tests.test_front_door_gate import (  # noqa: F401 - fixtures
    ASKED,
    CHAT,
    COMPLETIONS,
    EMBEDDINGS,
    MESSAGES,
    RESPONSES,
    ROUTES,
    SETTINGS_FILE,
    STREAM,
    TURN,
    Engine,
    _raw,
    authority,
    chatting,
    left_running,
    machines,
    nodes,
    primary,
    pytestmark,
    routed,
    signed_in,
    start_all,
    started,
)
from tests.test_model_gate_claude import KEY, Gate
from tests.test_model_gate_claude_stream import stream
from tests.test_model_gate_claude_web import (  # noqa: F401 - a fixture
    SEARCH,
    both,
    calls,
    message,
    node,
    search,
    streamed,
)

PRIMARY_NODE = {"node_id": "one", "primary_id": "one", "secondary": False}
COUNTED = {"prompt_tokens": 100, "completion_tokens": 9, "total_tokens": 109}
CACHED = COUNTED | {"prompt_tokens_details": {"cached_tokens": 60}}
OVER = b"data: [DONE]\n\n"


def rows(state):
    """What the primary wrote: (subject, new input, cached input, output, estimated), in order."""
    path = state / "runtime" / "raw-usage.sqlite3"
    if not path.exists():
        return []
    with contextlib.closing(sqlite3.connect(path)) as db:
        db.row_factory = sqlite3.Row
        with contextlib.suppress(sqlite3.OperationalError):  # the file is there before its table
            found = [dict(row) for row in db.execute("SELECT * FROM completions ORDER BY rowid")]
            names = ("subject", "new_input", "cached_input", "output", "estimated")
            return [tuple(row.get(name) for name in names) for row in found]
    return []


def settled(state, wanted=1, wait_s=3.0):
    """The rows once `wanted` are there, and a moment later, when a second one would be too."""
    deadline = time.monotonic() + wait_s
    while len(rows(state)) < wanted and time.monotonic() < deadline:
        time.sleep(0.02)
    time.sleep(0.15)
    return rows(state)


def counts(state, wanted=1):
    return [row[1:] for row in settled(state, wanted)]


def is_primary(folder):
    settings = json.loads((folder / "node.json").read_text())
    named = settings.get("node_id") or "one"
    settings |= PRIMARY_NODE | {"node_id": named, "primary_id": named}
    (folder / "node.json").write_text(json.dumps(settings))


# -- an engine that sends exact bytes ----------------------------------------------------------------


def event(record):
    return b"data: " + json.dumps(record).encode() + b"\n\n"


def said(text):
    return event({"choices": [{"index": 0, "delta": {"content": text}, "finish_reason": None}]})


def report(usage):
    return event({"choices": [], "usage": usage})


def head(kind="text/event-stream", length=None, status="200 OK"):
    lines = [f"HTTP/1.1 {status}", f"Content-Type: {kind}"]
    lines += [] if length is None else [f"Content-Length: {length}"]
    return ("\r\n".join(lines) + "\r\n\r\n").encode()


def whole(record, status="200 OK"):
    body = json.dumps(record).encode()
    return head("application/json", len(body), status) + body


def chunked(*pieces):
    body = b"".join(b"%x\r\n%b\r\n" % (len(piece), piece) for piece in pieces)
    return head().replace(b"\r\n\r\n", b"\r\nTransfer-Encoding: chunked\r\n\r\n") + body


def received(link):
    """The next piece; a peer that closed early ends the wait instead of being read for ever."""
    if piece := link.recv(65536):
        return piece
    raise ConnectionAbortedError("closed before the end")


class Scripted:
    """An engine that answers each generation request with the next of its answers, byte for byte."""

    def __init__(self):
        self.answers, self.asked = [], []
        self.free = threading.Event()  # an answer in two parts waits between them
        self.free.set()
        self.listener = socket.create_server(("127.0.0.1", 0))
        self.port = self.listener.getsockname()[1]
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        with contextlib.suppress(OSError):
            while True:
                link, _ = self.listener.accept()
                threading.Thread(target=self.one, args=(link,), daemon=True).start()

    def one(self, link):
        with link, contextlib.suppress(OSError):
            data = b""
            while b"\r\n\r\n" not in data:
                data += received(link)
            top, _, body = data.partition(b"\r\n\r\n")
            if top.startswith(b"GET /v1/models "):
                link.sendall(whole({"object": "list", "data": [{"id": "m"}]}))
                return
            if not top.startswith(b"POST /v1/"):
                link.sendall(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                return
            size = re.search(rb"(?i)\r\ncontent-length: *(\d+)", top)
            while len(body) < int(size[1]) if size else not body.endswith(b"\r\n0\r\n\r\n"):
                body += received(link)
            self.asked.append((top.split(b" ")[1].decode(), body))
            first, *rest = self.answers.pop(0)
            link.sendall(first)
            for part in rest:
                self.free.wait(10)
                time.sleep(0.01)
                link.sendall(part)

    def stop(self):
        self.free.set()
        self.listener.close()


class Desk:
    """A primary's gate in this process, before a scripted engine."""

    def __init__(self, folder):
        self.gate = Gate(folder, claude_api=True)
        self.state = folder
        (folder / "runtime").mkdir(exist_ok=True)
        is_primary(folder)
        self.engine = Scripted()
        address = ("127.0.0.1", self.engine.port)
        self.gate.service.upstream = self.gate.service.adapters.upstream = address

    def open(self, body, path=CHAT, key=KEY, headers=()):
        data = body if isinstance(body, bytes) else json.dumps(body).encode()
        lines = [f"POST {path} HTTP/1.1", "Host: gate", "Content-Type: application/json"]
        lines += headers
        if not any(line.startswith("Transfer-Encoding") for line in headers):
            lines.append(f"Content-Length: {len(data)}")
        lines += [f"Authorization: Bearer {key}"] if key else []
        link = socket.create_connection(("127.0.0.1", self.gate.port), timeout=20)
        link.sendall("\r\n".join([*lines, "", ""]).encode() + data)
        return link

    def ask(self, body, *answer, **more):
        """One request and the engine's answer to it; what the client got, byte for byte."""
        self.engine.answers.append(answer)
        with self.open(body, **more) as link:
            return b"".join(iter(lambda: link.recv(65536), b""))

    def leave(self, body, first, words, *, silent=False, **more):
        """A client that leaves once it has read `words`; the engine goes on, or says no more."""
        before = len(rows(self.state))
        self.engine.free.clear()
        self.engine.answers.append((first, *[b": more\n\n"] * (1 if silent else 200)))
        with self.open(body, **more) as link:
            read = b""
            while words not in read:
                read += received(link)
        if silent:  # nothing but the client's leaving can end it
            settled(self.state, before + 1)
        self.engine.free.set()

    def close(self):
        self.gate.stop()
        self.engine.stop()


@pytest.fixture
def desk(tmp_path):
    made = Desk(tmp_path / "gate")
    yield made
    made.close()


# -- UL-3 ------------------------------------------------------------------------------------------

# Another way to write each path, which an engine reads as the same one.
SPELLED = [
    ("/v1/chat/completions/", TURN, (11, 0, 2, 0)),
    ("/v1/%63hat/completions", TURN | STREAM, (11, 0, 2, 0)),
    ("/v1/completions/", {"model": "m", "prompt": "hi"}, (11, 0, 2, 0)),
    ("/v1/responses/", {"model": "m", "input": "hi"}, (7, 0, 3, 0)),
    ("/v1/messages/", TURN, (11, 0, 2, 0)),
]


@pytest.mark.parametrize("credential", ["token", "key"])
@pytest.mark.parametrize("place", ["alone", "nodes"])
def test_every_route_and_path_is_charged_once(signed_in, place, credential):  # noqa: F811
    """One row with the engine's counts for each request, through the FrontDoor or past it."""
    front, secrets = signed_in(place, True)
    is_primary(front.folder)
    asked = [(path, body, name) for name, (path, body, *_) in ROUTES.items()]
    asked += [(path, body, path) for path, body, _ in SPELLED]
    wanted = {path: counted for path, _, counted in SPELLED}
    found, due = {}, {}
    for path, body, name in asked:
        before = len(rows(front.folder))
        headers = [f"Authorization: Bearer {secrets[credential]}"]
        headers += ["anthropic-version: 2023-06-01"] if path.startswith(MESSAGES) else []
        sent = body
        if name.endswith("chunked"):
            data = json.dumps(body).encode()
            sent = b"%x\r\n%b\r\n0\r\n\r\n" % (len(data), data)
            headers.append("Transfer-Encoding: chunked")
        answer = front.post(sent, *headers, path=path)
        assert answer.startswith(b"HTTP/1.1 200 "), (name, answer)
        due[name] = wanted.get(name, (7, 0, 3, 0) if path == RESPONSES else (11, 0, 2, 0))
        due[name] = [] if path == EMBEDDINGS else [due[name]]
        found[name] = counts(front.folder, before + len(due[name]))[before:]
    assert found == due
    subjects = {row[0] for row in rows(front.folder)}
    assert len(subjects) == 1 and None not in subjects, "the account pays, not the key"


@both
def test_a_messages_request_of_several_calls_is_one_charge(node, streaming):  # noqa: F811
    """The model searches and goes on: two answers of the engine, one request of the person."""
    is_primary(node.gate.state)
    message(
        node,
        streaming,
        calls(search(), text="I will look."),
        completion({"content": "Sunny."}),
        tools=[SEARCH],
    )
    assert len(node.engine.generated) == 2
    assert settled(node.gate.state) == [("u-test", 8, 16, 6, 0)]


# -- UL-4 ------------------------------------------------------------------------------------------


def test_engine_counts_win_and_estimates_are_marked(desk):
    body = TURN | {"messages": [{"role": "user", "content": "word " * 60}]}
    stream, words = body | ASKED, "answer " * 30
    desk.ask(stream, head() + said(words) + report(CACHED) + OVER)
    desk.ask(body, whole({"choices": [], "usage": CACHED}))
    # Written badly or beyond the prompt: a report must not make a request free or negative.
    many = COUNTED | {"prompt_tokens_details": {"cached_tokens": 5000}}
    desk.ask(body, whole({"choices": [], "usage": many}))
    desk.ask(body, whole({"choices": [], "usage": COUNTED | {"prompt_tokens_details": None}}))
    assert counts(desk.state, 4) == [(40, 60, 9, 0), (40, 60, 9, 0), (0, 100, 9, 0), (100, 0, 9, 0)]

    # The person stopped it.
    desk.leave(stream, head() + said(words), b"answer")
    desk.leave(stream, head() + said(words), b"answer", silent=True)
    # Whole, and the engine said nothing of tokens.
    desk.ask(stream, head() + said(words) + OVER)
    desk.ask(body, whole({"choices": [{"message": {"content": words}}]}))
    # No credential: the engine is asked for no report, so there is none in the stream.
    desk.ask(body | STREAM, head() + said(words) + OVER, key=None)
    found = settled(desk.state, 9)[4:]
    assert [row[4] for row in found] == [1] * 5, found
    assert [row[0] for row in found] == ["u-test"] * 4 + [None]
    for _, new, cached, output, _ in found:
        assert 80 <= new <= 160 and cached == 0 and 50 <= output <= 90, found


PICTURE = base64.b64encode(bytes(range(256)) * 40).decode()
EMBEDDED = {
    "image_url": (
        CHAT,
        {"type": "image_url", "image_url": {"url": "data:image/png;base64," + PICTURE}},
    ),
    "audio": (CHAT, {"type": "input_audio", "input_audio": {"data": PICTURE, "format": "wav"}}),
    "file_data": (RESPONSES, {"type": "input_file", "file_data": PICTURE, "filename": "a.pdf"}),
}


@pytest.mark.parametrize("name", EMBEDDED)
def test_an_embedded_file_counts_nothing_in_an_estimate(desk, name):
    path, part = EMBEDDED[name]
    field = "messages" if path == CHAT else "input"
    sent = {"model": "m", "stream": True}
    for more in ([], [part]):
        content = [{"type": "text", "text": "data: is the word I ask about " * 10}, *more]
        desk.leave(
            sent | {field: [{"role": "user", "content": content}]},
            head() + said("some words"),
            b"some words",
            path=path,
        )
    bare, filled = settled(desk.state, 2)
    assert bare[4] == filled[4] == 1 and bare[1] >= 90
    assert 0 <= filled[1] - bare[1] < 40, "only the names around the file"


# -- UL-5 ------------------------------------------------------------------------------------------

ERROR = {"message": "the engine failed", "type": "server_error"}
FAILED = {
    "cut": (True, (head() + said("some words"),)),
    "cut in a chunk": (True, (chunked(said("some words")),)),
    "error beside the usage": (False, (whole({"usage": COUNTED, "error": ERROR}),)),
    "error beside the usage, long": (
        False,
        (whole({"text": "x" * 300_000, "usage": COUNTED, "error": ERROR}),),
    ),
    "error beside the usage, very long": (
        False,
        (whole({"error": ERROR, "text": "x" * 3_000_000, "usage": COUNTED}),),
    ),
    "error in the stream": (
        True,
        (head() + said("a") + event({"error": ERROR, "usage": COUNTED}) + OVER,),
    ),
    "refused": (False, (whole({"error": ERROR, "usage": COUNTED}, "400 Bad Request"),)),
    "engine error": (False, (whole({"usage": COUNTED}, "500 Internal Server Error"),)),
    "a byte short": (False, (whole({"choices": [], "usage": COUNTED})[:-1],)),
    "short of its length": (
        False,
        (head("application/json", 900) + json.dumps({"choices": [], "usage": COUNTED}).encode(),),
    ),
    "no last chunk": (
        False,
        (
            chunked(json.dumps({"choices": [], "usage": COUNTED}).encode()).replace(
                b"text/event-stream", b"application/json"
            ),
        ),
    ),
    "half a body": (False, (head("application/json", 900) + b'{"usage": {"prompt_tok',)),
}


@pytest.mark.parametrize("name", FAILED)
def test_failed_attempts_are_free(desk, name):
    streamed, answer = FAILED[name]
    desk.ask(TURN | (ASKED if streamed else {}), *answer)
    desk.ask(TURN, whole({"choices": [], "usage": COUNTED}))  # and what comes next is not
    assert settled(desk.state, 1) == [("u-test", 100, 0, 9, 0)]


@pytest.mark.parametrize("kind", ["response.failed", "error"])
def test_a_response_that_failed_is_free(desk, kind):
    usage = {"input_tokens": 100, "output_tokens": 9}
    failed = {"type": kind, "response": {"status": "failed", "error": ERROR, "usage": usage}}
    sent = {"model": "m", "input": "hi", "stream": True}
    made = event({"type": "response.output_text.delta", "delta": "some words"})
    desk.ask(sent, head() + made + event(failed), path=RESPONSES)
    status = {"status": "failed", "usage": usage}
    desk.ask(sent | {"stream": False}, whole(status), path=RESPONSES)
    done = {"type": "response.completed", "response": {"status": "completed", "usage": usage}}
    desk.ask(sent, head() + made + event(done), path=RESPONSES)
    assert settled(desk.state, 1) == [("u-test", 100, 0, 9, 0)]


def test_a_messages_turn_that_ends_in_an_error_is_free(desk):
    sent = {**TURN, "stream": True}
    more = {"path": MESSAGES, "headers": ("anthropic-version: 2023-06-01",)}
    answer = desk.ask(sent, head() + said("some words"), **more)
    assert b"event: error" in answer
    done = event({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]})
    desk.ask(sent, head() + said("some words") + done + report(COUNTED) + OVER, **more)
    assert settled(desk.state, 1) == [("u-test", 100, 0, 9, 0)]


class Leaves:
    """A client's stream that breaks when the error of its answer is written."""

    def __init__(self, writer):
        self.writer = writer

    def write(self, data):
        if b"event: error" in data:
            raise ConnectionResetError
        self.writer.write(data)

    def __getattr__(self, name):
        return getattr(self.writer, name)


def test_a_failed_messages_request_is_free_though_its_client_leaves_too(node, monkeypatch):  # noqa: F811
    """The model searched, its second answer broke off, and the error reached nobody."""
    is_primary(node.gate.state)
    sound = model_gate_claude_route.ClaudeCall
    monkeypatch.setattr(
        model_gate_claude_route,
        "ClaudeCall",
        lambda reader, writer, *rest: sound(reader, Leaves(writer), *rest),
    )
    cut = streamed(completion({"content": "Sunny."}))[:1]
    node.queue(streamed(calls(search(), text="I will look.")), cut)
    with contextlib.suppress(OSError, ValueError, http.client.HTTPException):
        stream(node.gate, tools=[SEARCH])
    assert len(node.engine.generated) == 2
    assert settled(node.gate.state, 1, 0.5) == []


class Counting(Engine):
    """An engine with counts of its own, which can cut an answer in the middle."""

    usage: ClassVar = {"input_tokens": 100, "output_tokens": 5}
    cuts = False

    def answer(self, call, body):
        if self.cuts:
            call.wfile.write(head("application/json", 900) + b'{"usage": {"input_tok')
            return
        call.reply(200, json.dumps({"model": self.model, "usage": self.usage}).encode())


@pytest.fixture
def counting(chatting):  # noqa: F811
    """The cluster of three with those engines, and a person with a key at the primary."""
    for machine in chatting:
        machine.engine.stop()
        machine.engine = Counting(machine.engine.model)
    is_primary(chatting[0].folder)
    start_all(*chatting)
    return chatting


def test_an_attempt_that_failed_on_a_node_is_free(counting):
    front, a, b = counting
    a.engine.cuts = b.engine.cuts = front.engine.cuts = True
    front.post({"model": "m", "input": "hi"}, "thread-id: s1")
    front.until(lambda: len(routed(front)) == 1)
    assert routed(front)[0]["outcome"] != "finished"
    assert (routed(front)[0]["tokens_in"], routed(front)[0]["tokens_out"]) == (None, None)
    a.engine.cuts = b.engine.cuts = front.engine.cuts = False
    front.post({"model": "m", "input": "hi"}, "thread-id: s1")
    assert counts(front.folder) == [(100, 0, 5, 0)]


def test_a_request_that_ended_in_the_queue_is_free(machines):  # noqa: F811
    front, *_ = machines
    is_primary(front.folder)
    (front.folder / SETTINGS_FILE).write_text('{"version": 1, "user_cap": 9, "nodes": {}}')
    for machine in machines:
        machine.engine.free.clear()
    body = {"model": "m", "input": "some words " * 50, "stream": True}
    with contextlib.ExitStack() as links:
        for number in range(6):
            links.enter_context(front.send(body, f"thread-id: busy-{number}"))
        front.until(lambda: sum(machine.engine.running for machine in machines) == 6)
        with front.send(body):
            time.sleep(0.7)
        front.until(lambda: len(routed(front)) == 1)
        assert settled(front.folder, 1, 0.5) == []
        for machine in machines:
            machine.engine.free.set()
        front.until(lambda: len(routed(front)) == 7)
    assert counts(front.folder, 6) == [(7, 0, 3, 0)] * 6


# -- UL-6 ------------------------------------------------------------------------------------------


@pytest.mark.parametrize("signed", [True, False], ids=["account", "no account"])
def test_a_moved_session_pays_its_history_as_cached(counting, signed):
    """Its home stops: the next node reads the whole history, and the person pays it as cached."""
    front, a, b = counting

    def turn(prompt, cached=0, session="s1", more=()):
        details = {"cached_tokens": cached}
        for machine in counting:
            machine.engine.usage = {
                "input_tokens": prompt,
                "input_tokens_details": details,
                "output_tokens": 5,
            }
        seen = len(rows(front.folder))
        person = [f"Authorization: Bearer {front.key}"] if signed else []
        named = (*person, f"thread-id: {session}", *more)
        answer = front.post({"model": "m", "input": "hi"}, *named)
        (row,) = counts(front.folder, seen + 1)[seen:]
        return re.search(rb'"model": "(\w+)"', answer)[1].decode(), row

    home, row = turn(100)
    assert home in "ab" and row == (100, 0, 5, 0)
    assert turn(140, 100) == (home, (40, 100, 5, 0))
    assert turn(150, 0) == (home, (150, 0, 5, 0)), "at home the engine's report counts"
    first, second = (a, b) if home == "a" else (b, a)
    first.stop()
    front.until(lambda: not front.is_open(first.link))
    model = second.engine.model
    assert turn(200, 10) == (model, (50, 150, 5, 0))
    assert turn(120, 0) == (model, (120, 0, 5, 0)), "that is its home now"
    # A fork begins with its parent's history, and one of nobody with none.
    fork = json.dumps({"thread_id": "f1", "forked_from_thread_id": "s1"})
    assert turn(130, 90, "f1", (f"x-codex-turn-metadata: {fork}",)) == (model, (40, 90, 5, 0))
    assert turn(130, 0, "s2")[1] == (130, 0, 5, 0)


def test_the_cached_part_of_an_estimate_is_the_length_of_the_last_complete_request(desk):
    named = {"headers": ("thread-id: s1",)}
    body = TURN | {"messages": [{"role": "user", "content": "word " * 600}]}
    desk.ask(body, whole({"choices": [], "usage": CACHED}), **named)
    desk.leave(body | ASKED, head() + said("some words"), b"some words", **named)
    desk.leave(body | ASKED, head() + said("some words"), b"some words")
    first, named_one, other = settled(desk.state, 3)
    assert first[1:] == (40, 60, 9, 0)
    assert named_one[2] == 100 and named_one[1] == other[1] - 100
    assert other[2] == 0


# -- UL-38 -----------------------------------------------------------------------------------------

STRANGE = [
    "/generate",
    "/invocations",
    "/score",
    "/rerank",
    "/v1/score",
    "/v1/rerank",
    "/v1/pooling",
    "/v1/generate",
    "/v1/completions/render",
    "/v1/chat/completions/render",
    "/v1/chat/completions/c1/messages",
    "/v1/responses/compact",
    "/v1/engines/m/completions",
    "/v1/audio/translations",
    "/v1/realtime",
    "/v2/chat/completions",
    "/v1/Chat/completions",
    "/chat/completions",
    "/V1/chat/completions",
    "/v1/chat//completions",
    "/v1/chat%2Fcompletions",
    "/v1/chat/completions//",
    "/v1",
]
# Each path the gate passes on, and why one is not metered.
METERED = {CHAT, COMPLETIONS, RESPONSES, MESSAGES}
EXEMPT = {
    EMBEDDINGS: "embeddings are not counted in v1 (§3)",
    "/v1/models": "a list, no model runs",
}


@pytest.mark.parametrize("gaps", [False, True])
def test_only_listed_paths_reach_the_engine(desk, gaps):
    settings = json.loads((desk.state / "node.json").read_text())
    for claude_api in (True, False):
        settings |= {"claude_api": claude_api, "openai_api_gaps": gaps}
        (desk.state / "node.json").write_text(json.dumps(settings))
        closed = STRANGE if claude_api else [*STRANGE, MESSAGES, "/v1/audio/speech"]
        for path in closed:
            answer = desk.ask(TURN, whole({"choices": [], "usage": COUNTED}), path=path)
            assert answer.split(b" ")[1] in (b"400", b"404"), (path, answer)
            assert desk.engine.asked == [], path
            desk.engine.answers.clear()

    # A route somebody adds has to be put on one side, or this fails.
    passed_on = getattr(model_gate_service, "ENGINE_PATHS", None)
    assert passed_on is not None, "there is no closed list"
    assert set(passed_on) == (METERED - {MESSAGES}) | set(EXEMPT)
    metered = METERED - {MESSAGES}  # translated by the gate into the chat route
    assert set(model_gate_service.METERED_PATHS) == metered
    for known in (
        model_gate_adapters.GENERATION_PATHS,
        model_gate_nodes.MODEL_PATHS,
        forward_request.PATHS,
    ):
        assert set(known) <= metered


# -- a body the gate does not read (#2247) ---------------------------------------------------------


@pytest.mark.parametrize("framing", ["length", "chunked"])
def test_a_body_too_large_to_read_is_counted_and_goes_on_unchanged(desk, monkeypatch, framing):
    monkeypatch.setattr(model_gate_service, "BODY_LIMIT", 2000)
    text = "word " * 1200
    picture = {"type": "image_url", "image_url": {"url": "data:image/png;base64," + PICTURE}}
    content = [{"type": "text", "text": text}, picture]
    body = json.dumps({"model": "m", "messages": [{"role": "user", "content": content}]}).encode()
    more = {}
    if framing == "chunked":  # one of a client without a credential, which is not read either
        parts = [body[at : at + 900] for at in range(0, len(body), 900)]
        body = b"".join(b"%x\r\n%b\r\n" % (len(part), part) for part in parts) + b"0\r\n\r\n"
        more = {"key": None, "headers": ("Transfer-Encoding: chunked",)}
    desk.ask(body, whole({"choices": [], "usage": CACHED}), **more)
    desk.ask(body, head() + said("answer " * 30) + OVER, **more)
    assert [sent for _, sent in desk.engine.asked] == [body, body]
    counted, estimated = settled(desk.state, 2)
    assert counted == (None if more else "u-test", 40, 60, 9, 0)
    assert estimated[4] == 1 and 1900 <= estimated[1] <= 2200 and 50 <= estimated[3] <= 90


# -- the answer stays the engine's, whatever happens to the counting --------------------------------

ANSWERS = {
    "json": (TURN, whole({"choices": [], "usage": COUNTED})),
    "stream, asked": (
        TURN | ASKED,
        chunked(said("a"), said("b"), report(COUNTED), OVER) + b"0\r\n\r\n",
    ),
    "error": (TURN, whole({"error": ERROR}, "400 Bad Request")),
}


def as_the_client_gets_it(answer):
    """The engine's bytes: the gate adds that the connection closes, and nothing in the body."""
    return answer.partition(b"\r\n\r\n")[2]


@pytest.mark.parametrize("key", [KEY, None])
@pytest.mark.parametrize("name", ANSWERS)
def test_the_client_gets_the_engines_own_bytes(desk, name, key):
    body, answer = ANSWERS[name]
    got = desk.ask(body, answer, key=key)
    assert as_the_client_gets_it(got) == as_the_client_gets_it(answer)
    if key is None:
        plain = desk.ask(TURN | STREAM, chunked(said("a"), OVER) + b"0\r\n\r\n", key=None)
        assert (
            as_the_client_gets_it(plain)
            == chunked(said("a"), OVER).partition(b"\r\n\r\n")[2] + b"0\r\n\r\n"
        )
        assert json.loads(desk.engine.asked[-1][1]) == TURN | STREAM, "nobody asked for a report"


def test_a_file_of_before_the_estimates_keeps_its_rows_and_takes_new_ones(desk):
    with contextlib.closing(sqlite3.connect(desk.state / "runtime" / "raw-usage.sqlite3")) as db:
        db.execute(
            "CREATE TABLE completions (request_id TEXT PRIMARY KEY NOT NULL, subject TEXT,"
            " day TEXT NOT NULL, new_input INTEGER NOT NULL, cached_input INTEGER NOT NULL,"
            " output INTEGER NOT NULL)"
        )
        db.execute("INSERT INTO completions VALUES ('old', 'u-old', '2026-12-26', 1, 2, 3)")
        db.commit()
    desk.ask(TURN, whole({"choices": [], "usage": CACHED}))
    assert settled(desk.state, 2) == [("u-old", 1, 2, 3, 0), ("u-test", 40, 60, 9, 0)]


def broken(*_, **__):
    raise RuntimeError("the counting is broken")


@pytest.mark.parametrize("fault", ["reader", "counts", "file", "locked"])
def test_a_fault_in_the_counting_stops_and_delays_no_answer(desk, monkeypatch, fault):
    answers = {}
    for name in ("sound", fault):
        if name != "sound":
            settled(desk.state, 3)  # no write is open that would make the file anew
            meter = model_gate_key_meter.ModelGateKeyMeter
            if fault == "reader":
                monkeypatch.setattr(meter, "passes", broken)
                monkeypatch.setattr(meter, "observe", broken, raising=False)
            elif fault == "counts":
                monkeypatch.setattr(meter, "used", broken)
                monkeypatch.setattr(meter, "charge", broken, raising=False)
            path = desk.state / "runtime" / "raw-usage.sqlite3"
            if fault == "file":
                path.unlink(missing_ok=True)
                path.mkdir()
            elif fault == "locked":
                blocker = sqlite3.connect(path, isolation_level=None)
                blocker.execute("BEGIN EXCLUSIVE")
        began = time.monotonic()
        got = [
            desk.ask(TURN, whole({"choices": [], "usage": COUNTED})),
            desk.ask(TURN | ASKED, head() + said("a") + report(COUNTED) + OVER),
            desk.ask(TURN | STREAM, head() + said("a") + OVER),
        ]
        answers[name] = [as_the_client_gets_it(each) for each in got]
        assert time.monotonic() - began < 3
    assert answers[fault] == answers["sound"]
    if fault == "locked":
        blocker.execute("ROLLBACK")
        blocker.close()
        assert len(settled(desk.state, 6, 10)) == 6, "what waited for the file is not lost"


# -- an answer that the client left ----------------------------------------------------------------

SPOKEN = 'He said "caf\u00e9 \U0001f600 \\ u12" and\nleft. ' * 6
CALL = {"id": "call_1", "type": "function", "function": {"name": "look", "arguments": '{"a": 1}'}}
JSON_ANSWERS = {
    "chat": {
        "id": "chatcmpl-1",
        "choices": [
            {
                "index": 0,
                "message": {"role": "assistant", "content": SPOKEN, "tool_calls": [CALL]},
                "logprobs": None,
                "finish_reason": "stop",
            }
        ],
    },
    "completions": {"id": "cmpl-1", "choices": [{"index": 0, "text": SPOKEN}]},
    "responses": {
        "id": "resp_1",
        "status": "completed",
        "error": None,
        "output": [
            {
                "id": "msg_1",
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "annotations": [], "text": SPOKEN}],
            }
        ],
    },
}


def metered(text, *, left=True, cut_into=65536, path=CHAT, body=TURN):
    """What a meter says of an answer that came in pieces."""
    meter = model_gate_key_meter.ModelGateKeyMeter(path, json.dumps(body).encode())
    for at in range(0, len(text), cut_into):
        assert meter.feed(text[at : at + cut_into]) == text[at : at + cut_into]
    return meter, meter.used(200, left=left)


@pytest.mark.parametrize("ascii_only", [True, False], ids=["escaped", "utf-8"])
@pytest.mark.parametrize("route", JSON_ANSWERS)
def test_a_json_answer_that_was_left_is_charged_for_the_text_until_there(route, ascii_only):
    """At whatever byte it is cut: no framing, no more than the whole of it, and all that was said."""
    record = JSON_ANSWERS[route]
    text = json.dumps(record | {"usage": CACHED}, ensure_ascii=ascii_only).encode()
    begins = text.index(b"He said")
    ends = text.index(b'"', text.rindex(b"left. "))
    reported = text.rindex(b"}")  # the end of the report; the answer's own is still to come
    spoken = len(SPOKEN.encode())
    before = 0
    for end in range(1, len(text)):
        meter, used = metered(text[:end])
        assert metered(text[:end], left=False)[1] is None, "the engine's own stop is free"
        if end >= reported:
            assert used == CACHED and meter.charge(used) == (40, 60, 9, False)
            continue
        assert used is not meter.usage, (end, "half a report is none")
        assert used["output_tokens"] == meter.written // 3 and meter.written >= before
        before = meter.written
        assert end > begins or before == 0, text[:end]
        assert end < ends or before >= spoken, text[:end]
        # An escape is up to six bytes long, a character up to two of those.
        assert end > ends or before >= (end - begins - 12) // 6, text[:end]
    assert spoken <= before <= spoken + len('look{"a": 1}')


@pytest.mark.parametrize("path", [CHAT, RESPONSES])
def test_a_client_that_leaves_a_json_answer_pays_for_what_it_got(desk, path):
    route = "chat" if path == CHAT else "responses"
    sent = TURN if path == CHAT else {"model": "m", "input": "hi"}
    record = JSON_ANSWERS[route]
    text = json.dumps(record | {"usage": COUNTED}).encode()
    part = text[: text.rindex(b"left. ")]
    first = head("application/json", len(text)) + part
    desk.leave(sent, first, part[-20:], silent=True, path=path)
    # One that failed is free, though its client left it too.
    failed = json.dumps({"error": ERROR, "choices": [{"text": SPOKEN}]}).encode()[:-9]
    desk.leave(sent, head("application/json", 900) + failed, failed[-9:], path=path)
    desk.ask(sent, whole({"choices": [], "usage": COUNTED}), path=path)
    ((_, _, cached, output, estimated), last) = settled(desk.state, 2)
    assert (cached, estimated) == (0, 1) and last[1:] == (100, 0, 9, 0)
    assert len(SPOKEN.encode()) // 3 - 5 <= output <= len(SPOKEN.encode()) // 3


@pytest.mark.parametrize("name", ["text", "framing"])
def test_a_long_json_answer_that_was_left_is_charged_for_its_text(name):
    """Of a longer answer only the first part is kept; it stands for the rest."""
    row = {"token": "x", "bytes": [120], "top_logprobs": []}
    record = {
        "text": {"choices": [{"message": {"role": "assistant", "content": "word " * 600_000}}]},
        "framing": {
            "choices": [{"text": "word " * 20_000, "logprobs": {"content": [row] * 50_000}}]
        },
    }[name]
    text = json.dumps(record).encode()
    assert len(text) > 2 * model_gate_key_meter.READ_WHOLE
    meter, _ = metered(text[:-9])
    most = {"text": 3_000_000, "framing": 300_000}[name]
    assert most // 3 - 1000 <= meter.written <= most


# -- what is held of an answer ----------------------------------------------------------------------


def in_pieces(meter, data, size):
    """Feeds `data`; what went on, the most that was held, and the bytes copied on the way.

    The copies are what each piece had allocated beyond what was there before it.
    """
    out, most, copied, passed = [], 0, 0, 0
    pieces = [data[at : at + size] for at in range(0, len(data), size)]
    tracemalloc.start()
    try:
        start = tracemalloc.get_traced_memory()[0]
        for piece in pieces:
            before = tracemalloc.get_traced_memory()[0]
            tracemalloc.reset_peak()
            out.append(meter.feed(piece))
            now, peak = tracemalloc.get_traced_memory()
            copied += peak - before
            # What went on is not held, and a piece that went on as it was is no new memory.
            passed += len(out[-1]) if out[-1] is not piece else 0
            most = max(most, now - start - passed)
    finally:
        tracemalloc.stop()
    return b"".join([*out, meter.rest()]), most, copied


def long_event(route, size):
    """A stream whose longest line has `size` bytes, and what the client may get of it."""
    if route == "responses":
        # vLLM names the type last, and repeats the tools: one of them has a field "error".
        tools = [{"type": "function", "parameters": {"properties": {"error": {"type": "string"}}}}]
        usage = {"input_tokens": 100, "output_tokens": 9}
        response = {"tools": tools, "output": [{"text": "x" * size}], "status": "completed"}
        data = event({"response": response | {"usage": usage}, "type": "response.completed"})
        return data, data
    data = said("a") + said("word " * (size // 5)) + said("b")
    return data + report(CACHED) + OVER, data + OVER


@pytest.mark.parametrize("route", ["asked", "hidden", "responses"])
def test_a_long_line_is_held_in_part_and_goes_on_unchanged(route):
    bound = model_gate_key_meter.READ_WHOLE
    data, passed = long_event(route, 6 * bound)
    path = RESPONSES if route == "responses" else CHAT
    body = TURN | (ASKED if route == "asked" else STREAM)
    meter = model_gate_key_meter.ModelGateKeyMeter(path, json.dumps(body).encode())
    assert meter.hides == (route == "hidden")
    got, most, copied = in_pieces(meter, data, 2000)
    assert got == (passed if meter.hides else data[: len(got)]) and (meter.hides or got)
    assert most < 2 * bound, "held"
    assert copied < 12 * len(data), "copied"
    used = meter.used(200, left=False)
    assert meter.fault == "" and used is not None and used is meter.usage
    assert meter.charge(used)[:3] == ((100, 0, 9) if route == "responses" else (40, 60, 9))


@pytest.mark.parametrize("size", [1, 700, 65536])
def test_a_line_over_the_bound_changes_no_byte_however_it_is_cut(monkeypatch, size):
    """Beside the hidden report, before and after it, and at the end of a stream without an end."""
    monkeypatch.setattr(model_gate_key_meter, "READ_WHOLE", 3000)
    long = said('a "quoted" \\ word ' * 900)
    ask = json.dumps(TURN | STREAM).encode()
    for data, passed in (
        (long + report(CACHED) + OVER, long + OVER),
        (report(CACHED) + long + OVER, long + OVER),
        (report(CACHED).rstrip() + b"\n" + long + OVER, long + OVER),
        (b": " + b"x" * 9000 + b"\r\n\r\n" + report(CACHED) + OVER, None),
        (long + long.rstrip(), long + long.rstrip()),
    ):
        meter = model_gate_key_meter.ModelGateKeyMeter(CHAT, ask)
        got = b"".join(meter.feed(data[at : at + size]) for at in range(0, len(data), size))
        assert len(meter.held) <= 16384 + size, "no line is kept for ever"
        assert got + meter.rest() == (passed or data.replace(report(CACHED), b""))
    # Left in the middle of it: the text in the part that was kept is paid for.
    meter = model_gate_key_meter.ModelGateKeyMeter(CHAT, ask)
    cut = long[:9000]
    got = b"".join(meter.feed(cut[at : at + size]) for at in range(0, len(cut), size))
    assert got == cut
    assert 800 <= meter.used(200, left=True)["output_tokens"] <= 3000


def test_a_response_that_failed_in_a_long_line_is_free():
    response = {"output": [{"text": "x" * 3_000_000}], "status": "failed"}
    usage = {"input_tokens": 100, "output_tokens": 9}
    data = event({"response": response | {"usage": usage}, "type": "response.failed"})
    meter = model_gate_key_meter.ModelGateKeyMeter(RESPONSES, json.dumps(TURN | STREAM).encode())
    got, most, _ = in_pieces(meter, data, 20_000)
    assert got == data[: len(got)] and most < 2 * model_gate_key_meter.READ_WHOLE
    assert meter.used(200, left=True) is None


@pytest.mark.parametrize("first", [True, False], ids=["type first", "type last"])
@pytest.mark.parametrize("kind", ["response.created", "response.completed"])
def test_what_a_client_sent_is_no_report_in_a_long_line(kind, first):
    """A response repeats the request's tools, and their fields may look like its end and report."""
    fake = {"type": "response.failed", "usage": {"input_tokens": 1, "output_tokens": 1}}
    tool = {
        "type": "function",
        "parameters": {"a": fake, "b": fake | {"type": "response.completed"}},
    }
    tools = [tool | {"description": "x" * 1_500_000}, tool | {"description": "x" * 1_500_000}]
    usage = {"input_tokens": 100, "output_tokens": 9} if kind == "response.completed" else None
    response = {"error": None, "tools": tools, "usage": usage, "user": None}
    named, rest = {"type": kind}, {"response": response, "sequence_number": 7}
    data = event(named | rest if first else rest | named)
    meter = model_gate_key_meter.ModelGateKeyMeter(RESPONSES, json.dumps(TURN | STREAM).encode())
    got, most, _ = in_pieces(meter, data, 20_000)
    assert got == data[: len(got)] and most < 2 * model_gate_key_meter.READ_WHOLE
    used = meter.used(200, left=True)
    assert used is not None and meter.ended == (usage is not None)
    assert used == usage if usage else (used is not meter.usage and used["output_tokens"] == 0)


def test_a_line_without_an_end_in_the_place_of_a_chunks_size_is_not_kept():
    body = model_gate_unframed.ModelGateUnframed([(b"transfer-encoding", b"chunked")])
    with pytest.raises(ValueError, match="too long"):
        for _ in range(1000):
            body.feed(b"1;" + b"x" * 1000)
    assert len(body.line) < 100_000


# -- rows that wait for the disk --------------------------------------------------------------------


@pytest.mark.parametrize("ending", ["written", "failed first", "stopped"])
def test_a_row_that_is_dropped_is_said_with_the_number(tmp_path, monkeypatch, ending):
    """A write is held open while more rows come than may wait: each is in the file or in the log."""
    monkeypatch.setattr(model_gate_raw_usage, "WAITING", 50)
    monkeypatch.setattr(model_gate_raw_usage, "AGAIN_S", 0.01)
    monkeypatch.setattr(model_gate_raw_usage, "FLUSH_S", 0.2 if ending == "stopped" else 10)
    (tmp_path / "runtime").mkdir()
    lines, begun, free = [], threading.Event(), threading.Event()
    sound = model_gate_raw_usage.ModelGateRawUsage.insert

    def slow(self, batch):
        first = not begun.is_set()
        begun.set()
        assert free.wait(20)
        if first and ending == "failed first":
            raise sqlite3.OperationalError("disk I/O error")
        sound(self, batch)

    monkeypatch.setattr(model_gate_raw_usage.ModelGateRawUsage, "insert", slow)

    async def run():
        rows_of = model_gate_raw_usage.ModelGateRawUsage(str(tmp_path), lines.append)
        for number in range(30):
            rows_of.add("u", (number, 0, 0, False))
        await asyncio.to_thread(begun.wait, 20)
        began = time.monotonic()
        for number in range(30, 80):
            rows_of.add("u", (number, 0, 0, False))
        assert lines == [], "those of the open write are not lost, and there is room for the others"
        for number in range(80, 110):
            rows_of.add("u", (number, 0, 0, False))
        assert time.monotonic() - began < 1, "no answer waits"
        if ending == "stopped":
            await getattr(rows_of, "close", rows_of.flush)()
            free.set()
            return
        free.set()
        await rows_of.flush()
        rows_of.add("u", (110, 0, 0, False))
        await rows_of.flush()

    asyncio.run(run())
    dropped = [line for line in lines if line[0].isdigit()]
    assert [int(line.split()[0]) for line in dropped] == [30, 80][: 1 + (ending == "stopped")]
    assert len(lines) == 2 + (ending != "written"), "one series, not a line for each row"
    if ending != "stopped":
        kept = [*range(30), *range(60, 111)]
        assert [row[1] for row in rows(tmp_path)] == kept
