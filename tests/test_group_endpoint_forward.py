"""Forwarding a request to a node over real mutual TLS (specs/DREAMFERENCE_FRONTDOOR.md R17, R31, R45).

The certificates come from the cluster's own authority, the primary's side is the product's code,
and the nodes are stand-ins in this process behind the product's own node-port context.
"""

import asyncio
import contextlib
import errno
import json
import shutil
import socket
import ssl
import time

import pytest

from dreamference.node.cluster_tls import ClusterTls, ClusterTlsError
from dreamference.node.group_endpoint import forward
from dreamference.node.group_endpoint.errors import GroupEndpointError
from dreamference.node.group_endpoint.forward import Forwarder
from dreamference.node.group_endpoint.forward_client import ForwardClient
from dreamference.node.group_endpoint.forward_node import ForwardNode
from dreamference.node.group_endpoint.forward_request import ForwardRequest
from dreamference.node.group_endpoint.node_failed_error import NodeFailedError
from dreamference.node.group_endpoint.node_link import NodeLink
from dreamference.node.group_endpoint.session_key import session_key
from dreamference.node.node_certificate import NodeCertificate
from tests.test_cluster_certificates import (  # noqa: F401 - three of them are fixtures
    NODE,
    OTHER,
    authority,
    nodes,
    primary,
    pytestmark,
)

USER = "7d0c-user-id"
NAME = "marie.curie"
THREAD = "thread-0f3a"
KEY = session_key({"thread-id": THREAD}, {}, USER)
SCOPE = "ab" * 16
SECRETS = (USER, NAME, THREAD, "sk-secret", "session-cookie", "203.0.113.9", "installation-1")
RESPONSES = "/v1/responses"
CHAT = "/v1/chat/completions"
SSE = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n"


def event(kind, number, **fields):
    data = json.dumps({"type": kind, "sequence_number": number, **fields})
    return f"event: {kind}\ndata: {data}\n\n".encode()


CREATED = event("response.created", 0, response={"id": "resp_1", "status": "in_progress"})
MARK = event("response.in_progress", 1, response={"id": "resp_1", "status": "in_progress"})
FIRST = event("response.output_text.delta", 1, delta="Hel")
SECOND = event("response.output_text.delta", 2, delta='lo "sequence_number": 9 é')
LAST = event("response.completed", 3, response={"id": "resp_1", "status": "completed"})


def chunk(data):
    return b"%x\r\n%b\r\n" % (len(data), data)


class StandIn:
    """One node: the product's node port in front of a script that answers each request."""

    def __init__(self, folder, node_id, script):
        self.folder, self.node_id, self.script = folder, node_id, script
        self.requests = []
        self.closed = asyncio.Event()
        self.connected = asyncio.Event()
        self.lost = asyncio.Event()
        self.hung = asyncio.Event()

    async def __aenter__(self):
        context = ClusterTls.node_server_context(self.folder)
        self.server = await asyncio.start_server(self._serve, "127.0.0.1", 0, ssl=context)
        self.port = self.server.sockets[0].getsockname()[1]
        return self

    async def __aexit__(self, *_):
        self.server.close()

    def node(self, marks=None):
        return ForwardNode(
            self.node_id, "127.0.0.1", self.port, marks, lost=self.lost, hung=self.hung
        )

    async def _serve(self, reader, writer):
        self.connected.set()
        with contextlib.suppress(OSError, asyncio.IncompleteReadError):
            await self.script(self, reader, writer)
        self.closed.set()
        writer.transport.abort()

    async def read(self, reader):
        head = (await reader.readuntil(b"\r\n\r\n")).decode()
        lines = head.rstrip("\r\n").split("\r\n")
        headers = dict(line.split(": ", 1) for line in lines[1:])
        body = await reader.readexactly(int(headers["content-length"]))
        self.requests.append((lines[0], headers, body))


def answers(*pieces, end=b"0\r\n\r\n", head=SSE):
    """A node that reads the request, sends the pieces, and closes."""

    async def script(node, reader, writer):
        await node.read(reader)
        writer.write(head + b"".join(chunk(piece) for piece in pieces) + end)
        await writer.drain()

    return script


def then_waits(*pieces, head=SSE):
    """A node that sends the pieces and then nothing, until its peer closes."""

    async def script(node, reader, writer):
        await node.read(reader)
        if pieces or head:
            writer.write(head + b"".join(chunk(piece) for piece in pieces))
            await writer.drain()
        assert await reader.read() == b""

    return script


class Browser:
    """The client's end of a real connection, and the gate's writer to it."""

    async def __aenter__(self):
        accepted = asyncio.Queue()
        self.server = await asyncio.start_server(
            lambda *streams: accepted.put_nowait(streams), "127.0.0.1", 0
        )
        address = self.server.sockets[0].getsockname()
        self.reader, self.writer = await asyncio.open_connection(*address)
        self.gate_reader, self.gate_writer = await accepted.get()
        return self

    async def __aexit__(self, *_):
        self.writer.transport.abort()
        self.gate_writer.transport.abort()
        self.server.close()

    async def gone(self):
        while await self.gate_reader.read(1024):
            pass

    async def head(self):
        head = await asyncio.wait_for(self.reader.readuntil(b"\r\n\r\n"), 10)
        return int(head.split(b" ")[1]), head.decode().lower()

    async def piece(self):
        size = int(await asyncio.wait_for(self.reader.readline(), 10), 16)
        return (await self.reader.readexactly(size + 2))[:-2]

    async def body(self):
        whole = b""
        while piece := await self.piece():
            whole += piece
        return whole


def request(path=RESPONSES, stream=True, **fields):
    body = json.dumps({"model": "m", "input": "hi", "stream": stream, **fields}).encode()
    return ForwardRequest.build(path, [], body, KEY, SCOPE)


EXPECTED_ONCE = object()


async def no_other(*_):
    raise AssertionError("no retry was expected")


def to(node):
    async def another(*_):
        return node

    return another


# The certificates of one cluster, made once: file name to its bytes, for each machine.
MADE: dict[str, dict[str, bytes]] = {}


@pytest.fixture
def links(request, tmp_path):
    """The certificate folders of the primary and of two nodes, by the authority's own path."""
    if not MADE:
        made = request.getfixturevalue("nodes")
        for node_id in (NODE, OTHER):
            assert made[node_id].certify() == ""
            folder = made[node_id].folder
            MADE[node_id] = {path.name: path.read_bytes() for path in folder.glob("*.pem")}
        NodeCertificate.ensure_primary()
        folder = ClusterTls.directory()
        MADE["primary"] = {path.name: path.read_bytes() for path in folder.glob("*.pem")}
    for machine, files in MADE.items():
        for name, data in files.items():
            ClusterTls.write(tmp_path / "links" / machine / name, data)
    return tmp_path / "links"


def run(scenario):
    asyncio.run(asyncio.wait_for(scenario, 30))


async def soon(waited):
    """Waits for what must happen at once, not at some time-out."""
    await asyncio.wait_for(waited, 1.0)


def forwarder(links, **limits):
    return Forwarder(links / "primary", **limits)


async def forwarded(links, first, second=EXPECTED_ONCE, asked=None, **limits):
    """Forwards a request to the first node, with the second for the retry; what the client saw.

    A second of None says that no other node is left. Without a second, a retry is an error.
    """
    async with Browser() as browser:
        work = asyncio.ensure_future(
            forwarder(links, **limits).run(
                asked or request(),
                first,
                ForwardClient(browser.gate_writer),
                browser.gone(),
                no_other if second is EXPECTED_ONCE else to(second),
            )
        )
        status, _ = await browser.head()
        body = await browser.body()
        return status, body, await work


def test_an_answer_streams_through_unchanged_and_as_it_comes(links):
    async def scenario():
        more = asyncio.Event()

        async def script(node, reader, writer):
            await node.read(reader)
            # The first event arrives in two chunks, the later ones share one.
            writer.write(SSE + chunk(CREATED + FIRST[:20]) + chunk(FIRST[20:]))
            await more.wait()
            writer.write(chunk(SECOND + LAST) + b"0\r\n\r\n")
            await writer.drain()

        async with StandIn(links / NODE, NODE, script) as node, Browser() as browser:
            client = ForwardClient(browser.gate_writer, [("x-extra", "1")])
            work = asyncio.ensure_future(
                forwarder(links).run(request(), node.node(), client, browser.gone(), no_other)
            )
            status, head = await browser.head()
            assert status == 200 and "content-type: text/event-stream" in head
            assert "x-extra: 1" in head
            assert await browser.piece() == CREATED + FIRST  # while the node still waits
            more.set()
            assert await browser.body() == SECOND + LAST
            result = await work
            assert (result.outcome, result.status, result.failures) == ("finished", 200, [])
            assert result.node_id == NODE

    run(scenario())


def test_the_forwarded_request_names_nobody(links):
    headers = [
        (b"authorization", b"Bearer sk-secret"),
        (b"x-api-key", b"sk-secret"),
        (b"cookie", b"sid=session-cookie"),
        (b"thread-id", THREAD.encode()),
        (b"session-id", THREAD.encode()),
        (b"x-ragon-session", THREAD.encode()),
        (b"x-ragon-user", NAME.encode()),
        (b"x-ragon-source", b"203.0.113.9"),
        (b"x-forwarded-for", b"203.0.113.9"),
        (b"x-ragon-share-scope", USER.encode()),
        (b"x-codex-installation-id", b"installation-1"),
        (b"user-agent", NAME.encode()),
        (b"accept", b"text/event-stream"),
        (b"content-length", b"1"),
    ]
    turn = json.dumps({"ragon_workload": "ask", "user_id": USER, "thread_id": THREAD})
    record = {
        "model": "m",
        "stream": True,
        "temperature": 0.5,
        "input": [
            {"role": "user", "name": NAME, "content": "hi", "metadata": {"user": USER}},
            {"type": "function_call", "name": "shell", "arguments": "{}", "call_id": "c1"},
        ],
        "tools": [
            {"type": "function", "name": "shell", "parameters": {}},
            {"type": "mcp", "server_url": "https://x", "authorization": "sk-secret"},
        ],
        "user": NAME,
        "safety_identifier": USER,
        "metadata": {"user": USER},
        "prompt_cache_key": THREAD,
        "previous_response_id": THREAD,
        "client_metadata": {"x-codex-turn-metadata": turn, "id": "installation-1"},
        "a_field_of_tomorrow": USER,
    }
    asked = ForwardRequest.build(
        RESPONSES + "?api_key=sk-secret", headers, json.dumps(record).encode(), KEY, SCOPE
    )

    async def scenario():
        async with StandIn(links / NODE, NODE, answers(CREATED, FIRST, LAST)) as node:
            await forwarded(links, node.node(), asked=asked)
            line, sent, body = node.requests[0]
        assert line == "POST /v1/responses HTTP/1.1"
        assert set(sent) == {
            "host",
            "content-type",
            "accept",
            "x-ragon-share-scope",
            "content-length",
            "connection",
        }
        assert sent["x-ragon-share-scope"] == SCOPE
        wire = line + repr(sent) + body.decode()
        assert [secret for secret in SECRETS if secret in wire] == []
        assert json.loads(body) == {
            "model": "m",
            "stream": True,
            "temperature": 0.5,
            "input": [{"role": "user", "content": "hi"}, record["input"][1]],
            "tools": [record["tools"][0]],
            "prompt_cache_key": KEY,
            "ragon": {"workload": "ask"},
        }

    run(scenario())
    assert set(asked.left_out) == {
        "user",
        "safety_identifier",
        "metadata",
        "previous_response_id",
        "client_metadata",
        "a_field_of_tomorrow",
    }


@pytest.mark.parametrize(
    ("path", "body", "session", "scope"),
    [
        ("/v1/models", b"{}", KEY, SCOPE),
        (RESPONSES, b"[]", KEY, SCOPE),
        (RESPONSES, b"{", KEY, SCOPE),
        (RESPONSES, b"[" * 200_000, KEY, SCOPE),
        (RESPONSES, b"{}", THREAD, SCOPE),
        (RESPONSES, b"{}", KEY, "my-repository"),
    ],
)
def test_a_request_that_cannot_be_made_anonymous_is_refused(path, body, session, scope):
    with pytest.raises(ValueError):
        ForwardRequest.build(path, [], body, session, scope)


def test_what_the_translation_of_a_messages_request_asks_for_reaches_the_node():
    fields = {
        "model": "m",
        "stream": True,
        "stream_options": {"include_usage": True},
        "tool_stream": True,
        "thinking_token_budget": 1024,
        "chat_template_kwargs": {"enable_thinking": True},
        "continue_final_message": True,
    }
    made = ForwardRequest.build(CHAT, [], json.dumps(fields).encode(), None, None)
    assert (json.loads(made.body), made.left_out) == (fields, ())


def test_a_request_without_a_session_or_scope_sends_neither():
    body = json.dumps({"input": "hi", "prompt_cache_key": THREAD}).encode()
    made = ForwardRequest.build(RESPONSES, [(b"accept", NAME.encode())], body, None, None)
    assert json.loads(made.body) == {"input": "hi"}
    assert made.headers == (("content-type", "application/json"),)


async def takes_nothing(node, reader, _writer):
    """A node that stops reading in the middle of the upload."""
    await reader.readexactly(100)
    await asyncio.sleep(0.3)
    while await reader.read(1 << 20):
        pass


@pytest.mark.parametrize(
    ("script", "size", "seen"),
    [
        (takes_nothing, 40 << 20, 0),
        (then_waits(head=b""), 10, 0),  # it reads the prompt and has said nothing
        (then_waits(CREATED, MARK), 10, 0),
        (then_waits(CREATED, FIRST), 10, 1),
    ],
    ids=["upload", "prompt", "marks", "answer"],
)
def test_a_client_that_leaves_ends_the_nodes_connection_at_once(links, script, size, seen):
    async def scenario():
        async with StandIn(links / NODE, NODE, script) as node, Browser() as browser:
            work = asyncio.ensure_future(
                forwarder(links).run(
                    request(input="x" * size),
                    node.node(),
                    ForwardClient(browser.gate_writer),
                    browser.gone(),
                    no_other,
                )
            )
            await node.connected.wait()
            if seen:
                await browser.head()
                await browser.piece()
            await asyncio.sleep(0.1)
            assert not node.closed.is_set() and not work.done()
            browser.writer.transport.abort()
            await soon(node.closed.wait())
            result = await work
            assert (result.outcome, result.failures) == ("client-gone", [])

    run(scenario())


def test_a_client_that_leaves_while_the_retry_waits_for_a_seat(links):
    async def scenario():
        waiting = asyncio.Event()

        async def another(*_):
            waiting.set()
            await asyncio.Event().wait()

        async with (
            StandIn(links / NODE, NODE, answers(end=b"", head=b"")) as node,
            Browser() as browser,
        ):
            work = asyncio.ensure_future(
                forwarder(links).run(
                    request(),
                    node.node(),
                    ForwardClient(browser.gate_writer),
                    browser.gone(),
                    another,
                )
            )
            await waiting.wait()
            browser.writer.transport.abort()
            await soon(asyncio.wait({work}))
            assert work.result().outcome == "client-gone"

    run(scenario())


def test_a_client_that_leaves_does_not_disturb_another_request(links):
    async def scenario():
        async with (
            StandIn(links / NODE, NODE, then_waits(CREATED, FIRST)) as node,
            StandIn(links / OTHER, OTHER, answers(CREATED, FIRST, LAST)) as other,
            Browser() as leaving,
            Browser() as staying,
        ):
            shared = forwarder(links)
            first, second = (
                asyncio.ensure_future(
                    shared.run(
                        request(), to_, ForwardClient(browser.gate_writer), browser.gone(), no_other
                    )
                )
                for to_, browser in ((node.node(), leaving), (other.node(), staying))
            )
            await leaving.head()
            leaving.writer.transport.abort()
            assert (await first).outcome == "client-gone"
            await staying.head()
            assert await staying.body() == CREATED + FIRST + LAST
            assert (await second).outcome == "finished"

    run(scenario())


def unavailable(status):
    return answers(head=f"HTTP/1.1 {status} No\r\nTransfer-Encoding: chunked\r\n\r\n".encode())


def sized(length):
    """A node that names a length for its answer that is not plain digits."""
    head = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: %b\r\n\r\n"
    return answers(end=b"hello", head=head % length)


@pytest.mark.parametrize(
    ("script", "marks", "kind"),
    [
        (answers(end=b"", head=b""), None, "lost"),
        (answers(CREATED, MARK, end=b""), None, "lost"),
        (then_waits(CREATED, MARK), 0.1, "stalled"),
        (then_waits(head=b""), 0.1, "stalled"),
        (unavailable(502), None, "node-error"),
        (unavailable(401), None, "refused"),
        (answers(head=b"nonsense\r\n\r\n"), None, "node-error"),
        (answers(head=SSE.replace(b" 200 ", b" 2\xb20 ")), None, "node-error"),
        (answers(head=SSE.replace(b" 200 ", b" 099 ")), None, "node-error"),
        (sized(b"-5"), None, "node-error"),
        (sized(b"+5"), None, "node-error"),
        (sized(b"1_0"), None, "node-error"),
        (sized(b"5\xb2"), None, "node-error"),
        (sized(b"9" * 5000), None, "node-error"),
        (answers(head=SSE, end=b"-1\r\n"), None, "node-error"),
        (answers(head=SSE, end=b"0x5\r\nhello\r\n0\r\n\r\n"), None, "node-error"),
    ],
    ids=[
        "no-head",
        "after-marks",
        "stalled",
        "stalled-silent",
        "502",
        "401",
        "not-http",
        "status-not-digits",
        "status-too-low",
        "length-negative",
        "length-signed",
        "length-underscore",
        "length-superscript",
        "length-endless",
        "chunk-negative",
        "chunk-prefixed",
    ],
)
def test_a_failure_before_the_first_token_is_retried_unnoticed(links, script, marks, kind):
    async def scenario():
        good = answers(CREATED, FIRST, SECOND, LAST)
        async with (
            StandIn(links / NODE, NODE, script) as bad,
            StandIn(links / OTHER, OTHER, good) as other,
        ):
            first, second = bad.node(marks), other.node()
            status, body, result = await forwarded(links, first, second, stall_s=0.4)
            assert (status, body) == (200, CREATED + FIRST + SECOND + LAST)
            assert result.failures == [(NODE, kind)]
            assert (result.outcome, result.node_id) == ("finished", OTHER)
            assert bad.requests[0][2] == other.requests[0][2]

    run(scenario())


def test_a_node_that_is_not_there_or_is_another_one_is_replaced(links):
    async def scenario():
        with socket.create_server(("127.0.0.1", 0)) as taken:
            free = taken.getsockname()[1]
        gone = ForwardNode(NODE, "127.0.0.1", free, None)
        async with StandIn(links / OTHER, OTHER, answers(CREATED, FIRST, LAST)) as other:
            posing = ForwardNode(NODE, "127.0.0.1", other.port, None)
            for bad, kind in ((gone, "unreachable"), (posing, "refused")):
                status, _, result = await forwarded(links, bad, other.node())
                assert (status, result.failures) == (200, [(NODE, kind)])
            assert len(other.requests) == 2

    run(scenario())


def test_a_node_that_refuses_the_primarys_certificate_gets_no_request(links):
    shutil.copy(links / OTHER / "node.pem", links / "primary" / "primary.pem")

    async def scenario():
        async with StandIn(links / NODE, NODE, answers(CREATED, LAST)) as node:
            status, _, result = await forwarded(links, node.node(), node.node())
            assert (status, result.outcome, len(result.failures)) == (502, "failed", 2)
            # An asyncio port closes without the TLS alert, so the refusal may look like a loss.
            assert {kind for _, kind in result.failures} <= {"refused", "lost"}
            assert node.requests == []

    run(scenario())


@pytest.mark.parametrize(
    ("error", "kind"),
    [
        (ssl.SSLError(1, "tlsv13 alert certificate required"), "refused"),
        (ssl.SSLEOFError(8, "EOF occurred in violation of protocol"), "lost"),
        (TimeoutError(errno.ETIMEDOUT, "the kernel's probes had no answer"), "lost"),
        (OSError(errno.EHOSTUNREACH, "no route"), "lost"),
        (asyncio.LimitOverrunError("too long", 1), "node-error"),
    ],
)
def test_a_failure_on_the_connection_has_a_name(error, kind):
    async def step():
        raise error

    with pytest.raises(NodeFailedError) as failed:
        asyncio.run(NodeLink._guard(step(), 1.0))
    assert failed.value.kind == kind


def test_a_failure_after_the_first_token_ends_with_an_error_to_retry(links):
    async def scenario():
        async with StandIn(
            links / NODE, NODE, answers(CREATED, FIRST, SECOND[:30], end=b"")
        ) as node:
            status, body, result = await forwarded(links, node.node())
        assert status == 200 and body.startswith(CREATED + FIRST)
        name, data = body[len(CREATED + FIRST) :].decode().rstrip("\n").split("\n")
        assert name == "event: response.failed"
        failed = json.loads(data.removeprefix("data: "))
        assert failed["sequence_number"] == 2
        assert (failed["response"]["id"], failed["response"]["status"]) == ("resp_1", "failed")
        assert failed["response"]["error"]["code"] == "answer_interrupted"
        assert (result.outcome, result.failures) == ("cut", [(NODE, "lost")])

    run(scenario())


def test_a_chat_answer_is_held_and_cut_in_its_own_form(links):
    def said(**delta):
        return b"data: " + json.dumps({"choices": [{"delta": delta}]}).encode() + b"\n\n"

    role, hello, done = said(role="assistant", content=""), said(content="Hi"), b"data: [DONE]\n\n"

    async def scenario():
        chat = request(CHAT)
        async with (
            StandIn(links / NODE, NODE, answers(b": keep-alive\n\n", role, end=b"")) as early,
            StandIn(links / OTHER, OTHER, answers(role, hello, done)) as good,
            StandIn(links / OTHER, OTHER, answers(role, hello, end=b"")) as late,
        ):
            _, body, result = await forwarded(links, early.node(), good.node(), chat)
            assert (body, result.outcome) == (role + hello + done, "finished")
            _, body, result = await forwarded(links, late.node(), asked=chat)
        assert body.startswith(role + hello) and b"[DONE]" not in body
        error = json.loads(body[len(role + hello) :].decode().removeprefix("data: "))["error"]
        assert (error["type"], error["code"]) == ("server_error", "answer_interrupted")
        assert result.outcome == "cut"

    run(scenario())


def test_a_request_is_retried_once_and_then_ends_with_a_clear_error(links):
    async def scenario():
        dead = answers(end=b"", head=b"")
        async with (
            StandIn(links / NODE, NODE, dead) as first,
            StandIn(links / OTHER, OTHER, dead) as second,
        ):
            status, body, result = await forwarded(links, first.node(), second.node())
            assert (len(first.requests), len(second.requests)) == (1, 1)
            assert (status, json.loads(body)["error"]["code"]) == (502, "node_unreachable")
            assert (result.outcome, result.status) == ("failed", 502)
            assert result.failures == [(NODE, "lost"), (OTHER, "lost")]

            full = GroupEndpointError.overloaded(120)
            status, body, result = await forwarded(links, first.node(), full)
            assert (status, json.loads(body)) == (503, full.body)
            assert (result.outcome, result.failures) == ("failed", [(NODE, "lost")])

    run(scenario())


def busy(status, body, **headers):
    """A node that answers with an error of its own."""
    lines = [f"HTTP/1.1 {status} No", *(f"{k.replace('_', '-')}: {v}" for k, v in headers.items())]
    head = "\r\n".join([*lines, f"Content-Length: {len(body)}", "", ""]).encode()
    return answers(end=body, head=head)


def test_the_only_node_gives_its_own_error_to_the_client(links):
    """A node that is full says when to come back; a 502 of the primary would hide that."""
    said = b'{"error":{"code":"server_overloaded"}}'
    script = busy(503, said, Retry_After="7", Content_Type="application/json", X_Host="node-name")

    async def scenario():
        async with StandIn(links / NODE, NODE, script) as node, Browser() as browser:
            kinds = []

            async def another(failed, kind):
                kinds.append((failed.node_id, kind))

            work = asyncio.ensure_future(
                forwarder(links).run(
                    request(),
                    node.node(),
                    ForwardClient(browser.gate_writer),
                    browser.gone(),
                    another,
                )
            )
            status, head = await browser.head()
            assert (status, await browser.body()) == (503, said)
            assert "retry-after: 7" in head and "node-name" not in head
            result = await work
            assert (result.outcome, result.failures) == ("failed", [(NODE, "node-error")])
            assert kinds == [(NODE, "node-error")]

        async with (
            StandIn(links / NODE, NODE, script) as first,
            StandIn(links / OTHER, OTHER, answers(end=b"", head=b"")) as second,
        ):
            assert (await forwarded(links, first.node(), second.node()))[:2] == (503, said)
        async with StandIn(links / NODE, NODE, answers(end=b"", head=b"")) as node:
            assert (await forwarded(links, node.node(), None))[0] == 502

    run(scenario())


def test_an_error_answer_that_is_cut_or_endless_is_not_passed_on(links, monkeypatch):
    monkeypatch.setattr(forward, "ERROR_S", 0.3)
    head = b"HTTP/1.1 500 No\r\nContent-Length: 99\r\n\r\n"
    long = busy(500, b"x" * (forward.ERROR_LIMIT + 1))

    async def scenario():
        for script in (answers(end=b"half", head=head), then_waits(head=head), long):
            async with StandIn(links / NODE, NODE, script) as node:
                status, body, _ = await forwarded(links, node.node(), None)
                assert (status, json.loads(body)["error"]["code"]) == (502, "node_unreachable")

    run(scenario())


def test_what_a_node_says_about_the_request_is_the_answer(links):
    """A prompt that is too long would be too long on the next node as well."""
    error = {"code": "context_length_exceeded", "message": "too long"}
    failed = event("response.failed", 1, response={"status": "failed", "error": error})
    refused = json.dumps({"error": error}).encode()
    head = (
        b"HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: %d\r\n\r\n"
    )

    async def plain(node, reader, writer):
        await node.read(reader)
        writer.write(head % len(refused) + refused)
        await writer.drain()

    async def scenario():
        async with StandIn(links / NODE, NODE, answers(CREATED, failed)) as node:
            assert (await forwarded(links, node.node()))[:2] == (200, CREATED + failed)
        async with StandIn(links / NODE, NODE, plain) as node:
            assert (await forwarded(links, node.node()))[:2] == (400, refused)

    run(scenario())


@pytest.mark.parametrize(
    "case", ["no-marks", "rare-marks", "unstreamed", "first-tool-call", "later-tool-call"]
)
def test_no_limit_cuts_an_answer_when_no_mark_is_due(links, case):
    """A node that is silent for five times the stall limit still gives its answer."""
    # As ragon-serve writes a tool call: its marks stop at the first token and the call comes whole.
    before = {"first-tool-call": CREATED + MARK, "later-tool-call": CREATED + FIRST}.get(case, b"")
    marks = {"rare-marks": 0.15, "unstreamed": 0.05}.get(case)

    async def script(node, reader, writer):
        await node.read(reader)
        writer.write(SSE + (chunk(before) if before else b""))
        await asyncio.sleep(1.0)
        writer.write(chunk(SECOND + LAST) + b"0\r\n\r\n")
        await writer.drain()

    async def scenario():
        asked = request(stream=case != "unstreamed")
        async with StandIn(links / NODE, NODE, script) as node:
            _, body, result = await forwarded(links, node.node(marks), asked=asked, stall_s=0.2)
        assert (body, result.outcome) == (before + SECOND + LAST, "finished")

    run(scenario())


def test_a_node_that_promises_marks_and_stalls_in_its_answer_is_dead(links):
    async def scenario():
        async with StandIn(links / NODE, NODE, then_waits(CREATED, FIRST)) as node:
            _, body, result = await forwarded(links, node.node(0.1), stall_s=0.3)
        assert body.startswith(CREATED + FIRST + b"event: response.failed")
        assert (result.outcome, result.failures) == ("cut", [(NODE, "stalled")])

    run(scenario())


@pytest.mark.parametrize("sent", [b"", CREATED], ids=["head", "created"])
def test_a_silent_node_does_not_hold_the_client_past_the_limit(links, sent):
    async def scenario():
        more = asyncio.Event()

        async def script(node, reader, writer):
            await node.read(reader)
            writer.write(SSE + (chunk(sent) if sent else b""))
            await more.wait()
            writer.write(chunk(FIRST + LAST) + b"0\r\n\r\n")
            await writer.drain()

        async with StandIn(links / NODE, NODE, script) as node, Browser() as browser:
            client = ForwardClient(browser.gate_writer)
            started = time.monotonic()
            work = asyncio.ensure_future(
                forwarder(links, hold_s=0.4).run(
                    request(), node.node(), client, browser.gone(), no_other
                )
            )
            await browser.head()
            assert 0.35 < time.monotonic() - started < 2
            if sent:
                assert await browser.piece() == sent
            more.set()
            assert await browser.body() == FIRST + LAST
            assert (await work).outcome == "finished"

    run(scenario())


def test_an_event_that_is_not_json_passes_through(links):
    odd = b"event: response.completed\ndata: {oops\n\n"

    async def scenario():
        async with StandIn(links / NODE, NODE, answers(CREATED, odd, LAST)) as node:
            _, body, result = await forwarded(links, node.node())
        assert (body, result.outcome) == (CREATED + odd + LAST, "finished")

    run(scenario())


def test_marks_keep_a_long_prompt_alive_and_reach_a_client_that_waits_long(links):
    async def script(node, reader, writer):
        await node.read(reader)
        writer.write(SSE + chunk(CREATED))
        for _ in range(8):
            await asyncio.sleep(0.1)
            writer.write(chunk(MARK))
            await writer.drain()

    async def scenario():
        async with StandIn(links / NODE, NODE, script) as node:
            started = time.monotonic()
            _, body, result = await forwarded(links, node.node(0.1), stall_s=0.35, hold_s=0.5)
            assert time.monotonic() - started > 0.75
        # The client had the marks, so the node's end is the error of OP12 and not a silent retry.
        assert body.startswith(CREATED + MARK * 8 + b"event: response.failed")
        assert (result.outcome, result.failures) == ("cut", [(NODE, "lost")])

    run(scenario())


@pytest.mark.parametrize("begun", [False, True])
def test_a_node_declared_dead_fails_its_requests_at_once(links, begun):
    async def scenario():
        silent = then_waits(CREATED, *([FIRST] if begun else []))
        async with (
            StandIn(links / NODE, NODE, silent) as node,
            StandIn(links / OTHER, OTHER, answers(CREATED, FIRST, LAST)) as other,
        ):
            work = asyncio.ensure_future(forwarded(links, node.node(), other.node()))
            await node.connected.wait()
            await asyncio.sleep(0.2)
            node.lost.set()
            await soon(node.closed.wait())
            _, _, result = await work
            assert result.outcome == ("cut" if begun else "finished")
            assert result.failures == [(NODE, "lost")]
            assert len(other.requests) == (0 if begun else 1)

    run(scenario())


@pytest.mark.parametrize("piece", [FIRST, MARK])
def test_a_hung_node_ends_only_the_requests_that_bring_nothing(links, piece):
    async def moves(node, reader, writer):
        await node.read(reader)
        writer.write(SSE + chunk(CREATED))
        for _ in range(12):
            await asyncio.sleep(0.1)
            writer.write(chunk(piece))
            await writer.drain()
        writer.write(chunk(LAST) + b"0\r\n\r\n")
        await writer.drain()

    async def scenario():
        async with StandIn(links / NODE, NODE, moves) as node:
            node.hung.set()
            _, body, result = await forwarded(links, node.node(), stall_s=0.6)
            assert (body, result.outcome) == (CREATED + piece * 12 + LAST, "finished")
        async with StandIn(links / NODE, NODE, then_waits(CREATED, FIRST)) as node:
            started = time.monotonic()
            node.hung.set()
            _, _, result = await asyncio.wait_for(forwarded(links, node.node(), stall_s=0.6), 5)
            assert time.monotonic() - started > 0.6
            assert (result.outcome, result.failures) == ("cut", [(NODE, "lost")])

    run(scenario())


def test_a_client_that_reads_slowly_is_not_a_hung_node(links):
    """While the client takes its piece, the node owes nothing."""

    async def scenario():
        async with StandIn(links / NODE, NODE, answers(CREATED, FIRST, LAST)) as node:
            now = [0.0]
            context = ClusterTls.primary_client_context(links / "primary")
            link = NodeLink(node.node(), context, 0.6, lambda: now[0])
            await link.open(5)
            await link.send(request())
            now[0] = 40.0
            assert link.quiet_s == 40.0
            await link.head()
            pieces = link.body()
            await anext(pieces)
            now[0] = 90.0
            assert link.quiet_s == 0.0
            await anext(pieces)
            link.drop()

    run(scenario())


def test_a_node_that_is_back_from_a_hang_ends_no_request(links):
    async def script(node, reader, writer):
        await node.read(reader)
        writer.write(SSE + chunk(CREATED) + chunk(FIRST))
        await asyncio.sleep(0.2)
        node.hung.clear()
        await asyncio.sleep(1.0)
        writer.write(chunk(LAST) + b"0\r\n\r\n")
        await writer.drain()

    async def scenario():
        async with StandIn(links / NODE, NODE, script) as node:
            node.hung.set()
            _, body, result = await forwarded(links, node.node(), stall_s=0.6)
            assert (body, result.outcome) == (CREATED + FIRST + LAST, "finished")

    run(scenario())


def test_an_unstreamed_answer_is_passed_whole_or_retried(links):
    whole = json.dumps({"id": "resp_1", "output": ["é" * 100]}).encode()
    head = (
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n"
    )

    async def scenario():
        async with (
            StandIn(links / NODE, NODE, answers(whole[:50], end=b"", head=head)) as bad,
            StandIn(links / OTHER, OTHER, answers(whole[:50], whole[50:], head=head)) as good,
        ):
            asked = request(stream=False)
            status, body, result = await forwarded(links, bad.node(), good.node(), asked)
        assert (status, body, result.outcome) == (200, whole, "finished")

    run(scenario())


def test_the_primarys_own_engine_is_reached_without_tls_and_only_here(links):
    async def scenario():
        node = StandIn(links, "primary", answers(CREATED, FIRST, LAST))
        server = await asyncio.start_server(node._serve, "127.0.0.1", 0)
        port = server.sockets[0].getsockname()[1]
        own = ForwardNode("primary", "127.0.0.1", port, 15.0, local=True, engine_key="engine-key")
        _, body, _ = await forwarded(links, own)
        server.close()
        assert body == CREATED + FIRST + LAST
        assert node.requests[0][1]["authorization"] == "Bearer engine-key"
        assert "engine-key" not in repr(own)

    run(scenario())
    with pytest.raises(ValueError):
        ForwardNode(NODE, "192.0.2.1", 1, None, local=True)
    with pytest.raises(ValueError):
        ForwardNode(NODE, "192.0.2.1", 1, None, engine_key="engine-key")


def test_without_its_certificate_the_primary_sends_nothing(links):
    (links / "primary" / "primary.pem").unlink()

    async def scenario():
        async with StandIn(links / NODE, NODE, answers(CREATED, LAST)) as node:
            status, _, result = await forwarded(links, node.node())
            assert (status, result.outcome, result.failures) == (502, "no-link", [])
            assert not node.connected.is_set()

    run(scenario())


def test_a_new_certificate_or_trust_is_used_for_the_next_request(links):
    made = forwarder(links)
    before = made._context()
    assert made._context() is before
    ClusterTls.write(links / "primary" / "trust.pem", MADE["primary"]["trust.pem"])
    assert made._context() is not before
    (links / "primary" / "trust.pem").unlink()
    with pytest.raises(ClusterTlsError):
        made._context()
