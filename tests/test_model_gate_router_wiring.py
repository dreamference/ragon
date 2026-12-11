"""The router wired into the gate (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.3, row RS2, T17).

Two gates run in this process on loopback with test certificates (the placement test's cluster),
each in front of a stand-in app-server that speaks JSON-RPC over WebSocket. The primary's
`placement.json` says `"router": true`; a client attaches with a bearer and talks JSON-RPC. No
network beyond loopback, no account, no model. The unit tests of the handshake and of the dialer
use a scripted TLS server. Without the wiring none of this exists.
"""

import asyncio
import base64
import json
import ssl

import pytest
import test_model_gate_placement as tgp
from test_model_gate_placement import (
    ALICE,
    BOB,
    TEXT,
    attach_at,
    cluster,
    refused_at,
    run,
    upgrade_as,
)
from test_model_gate_session_ws import CLOSE, AppServer, accept_key, frame, read_frame

from dreamference.vllm_server import model_gate_placement as mgp
from dreamference.vllm_server import model_gate_router as mgr
from dreamference.vllm_server.model_gate_service import ModelGateService
from dreamference.vllm_server.model_gate_tls import ModelGateTls

KEY = base64.b64encode(bytes(range(16)))


class RpcAppServer(AppServer):
    """A stand-in app-server that answers JSON-RPC requests and records the methods it saw."""

    def __init__(self, path, status=b"101 Switching Protocols"):
        super().__init__(path, status)
        self.name = str(path).rsplit("/", 1)[-1].removesuffix(".sock")
        self.started = 0

    def methods(self):
        return [json.loads(p).get("method") for op, p in self.frames if op == TEXT]

    def answer(self, method, params):
        if method == "initialize":
            return {"codexHome": f"/home/{self.name}", "userAgent": self.name}
        if method == "thread/start":
            self.started += 1
            return {
                "thread": {"id": f"{self.name}-t{self.started}", "createdAt": 5, "updatedAt": 5}
            }
        if method == "thread/list":
            stamp = 100 if self.name == "P" else 200
            return {
                "data": [{"id": f"{self.name}-old", "createdAt": stamp, "updatedAt": stamp}],
                "nextCursor": None,
                "backwardsCursor": None,
            }
        if method == "fs/readFile":
            return {"node": self.name}
        return {}

    async def converse(self, reader, writer):
        while True:
            opcode, payload = await read_frame(reader)
            self.frames.append((opcode, payload))
            if opcode == CLOSE:
                writer.write(frame(CLOSE, payload, masked=False))
                await writer.drain()
                return
            message = json.loads(payload)
            if "id" in message and "method" in message:
                reply = {
                    "id": message["id"],
                    "result": self.answer(message["method"], message.get("params")),
                }
                writer.write(frame(TEXT, json.dumps(reply).encode(), masked=False))
                await writer.drain()


@pytest.fixture(autouse=True)
def rpc(monkeypatch):
    monkeypatch.setattr(tgp, "AppServer", RpcAppServer)
    lines: list[str] = []
    monkeypatch.setattr(ModelGateService, "log", classmethod(lambda cls, line: lines.append(line)))
    return lines


async def until(condition, seconds=5.0):
    """Waits for a condition instead of a fixed pause."""
    loop = asyncio.get_running_loop()
    end = loop.time() + seconds
    while not condition():
        assert loop.time() < end, "condition not reached"
        await asyncio.sleep(0.01)


def set_router(c, value=True, node="P"):
    path = c.nodes[node]["state"] / mgp.PLACEMENT_FILE
    document = json.loads(path.read_text())
    document["router"] = value
    path.write_text(json.dumps(document))


async def call(reader, writer, ident, method, params=None):
    body = {"id": ident, "method": method}
    if params is not None:
        body["params"] = params
    writer.write(frame(TEXT, json.dumps(body).encode(), masked=True))
    await writer.drain()
    while True:
        _opcode, payload = await asyncio.wait_for(read_frame(reader), 5)
        message = json.loads(payload)
        if message.get("id") == ident and "method" not in message:
            return message


async def routed(c, token=ALICE):
    reader, writer, head = await attach_at(c.nodes["P"], token)
    assert head.startswith(b"HTTP/1.1 101 "), head
    await call(reader, writer, 1, "initialize", {"clientInfo": {"name": "t", "version": "1"}})
    writer.write(frame(TEXT, b'{"method":"initialized"}', masked=True))
    await writer.drain()
    return reader, writer, head


# -- the front door ---------------------------------------------------------------------------


def test_a_router_attach_answers_101_without_extensions_and_hides_the_codex_home(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            set_router(c)
            reader, writer, head = await attach_at(
                c.nodes["P"], ALICE, b"Sec-WebSocket-Extensions: permessage-deflate\r\n"
            )
            answer = await call(
                reader, writer, 1, "initialize", {"clientInfo": {"name": "t", "version": "1"}}
            )
            writer.close()
            return head, answer

    head, answer = run(go())
    assert head.startswith(b"HTTP/1.1 101 ") and b"sec-websocket-extensions" not in head.lower()
    assert b"Sec-WebSocket-Accept: " + accept_key(b"dGhlIHNhbXBsZSBub25jZQ==") in head
    assert answer["result"]["codexHome"] == "/ragon"


def test_without_the_router_flag_the_attach_is_carried_byte_for_byte_as_before(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            _reader, writer, head = await attach_at(c.nodes["P"], ALICE)
            writer.write(frame(TEXT, b"not json at all", masked=True))
            await writer.drain()
            await until(lambda: c.frames("P"))
            writer.close()
            return head, c.frames("P"), None

    head, frames, _ = run(go())
    assert head.startswith(b"HTTP/1.1 101 ")
    assert frames == [(TEXT, b"not json at all")]  # a router would have refused it


@pytest.mark.parametrize("value", ["yes", 1, None, "true"])
def test_a_router_flag_that_is_not_a_boolean_makes_the_file_unusable_and_refuses_attaches(
    tmp_path, value
):
    async def go():
        async with cluster(tmp_path) as c:
            set_router(c, value)
            return await refused_at(c.nodes["P"], ALICE)

    assert b" 503 " in run(go()).split(b"\r\n")[0]


def test_a_secondary_with_the_router_flag_is_refused(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            set_router(c, True, node="S")
            return await refused_at(c.nodes["S"], ALICE)

    assert b" 503 " in run(go()).split(b"\r\n")[0]


@pytest.mark.parametrize(
    "extra",
    [b"Sec-WebSocket-Version: 12\r\n", b"Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"],
)
def test_a_router_attach_with_a_bad_handshake_is_400_and_reaches_no_node(tmp_path, extra):
    async def go():
        async with cluster(tmp_path) as c:
            set_router(c)
            reader, writer = await asyncio.open_connection("127.0.0.1", c.nodes["P"]["port"])
            head = (
                upgrade_as(ALICE)
                .replace(b"Sec-WebSocket-Version: 13\r\n", b"")
                .replace(b"Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n", b"")
            )
            writer.write(head.replace(b"\r\n\r\n", b"\r\n" + extra + b"\r\n", 1))
            await writer.drain()
            answer = await asyncio.wait_for(reader.read(), 5)
            return answer, c.nodes["P"]["app"].heads, c.nodes["S"]["app"].heads

    answer, primary, secondary = run(go())
    assert b" 400 " in answer.split(b"\r\n")[0] and b"101" not in answer.split(b"\r\n")[0]
    assert primary == [] and secondary == []


def test_a_router_attach_without_a_bearer_is_401_and_a_dead_home_app_server_is_502(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            set_router(c)
            nobody = await refused_at(c.nodes["P"])
            await c.nodes["P"]["app"].stop()

            async def stopped():
                return None

            c.nodes["P"]["app"].stop = stopped
            down = await refused_at(c.nodes["P"], ALICE)
            c.closers.clear()
            return nobody, down

    nobody, down = run(go())
    assert b" 401 " in nobody.split(b"\r\n")[0]
    assert b" 502 " in down.split(b"\r\n")[0] and b"101" not in down.split(b"\r\n")[0]


# -- the nodes behind it ----------------------------------------------------------------------


def test_the_list_merges_both_nodes_and_the_second_node_is_dialled_with_a_ticket_not_a_bearer(
    tmp_path,
):
    async def go():
        async with cluster(tmp_path) as c:
            set_router(c)
            reader, writer, _ = await routed(c)
            listing = await call(reader, writer, 2, "thread/list", {"limit": 10})
            result = (listing, c.nodes["S"]["app"].heads, c.nodes["S"]["app"].methods())
            writer.close()
            return result

    listing, heads, methods = run(go())
    assert [t["id"] for t in listing["result"]["data"]] == ["S-old", "P-old"]
    assert len(heads) == 1
    seen = heads[0].lower()
    assert b"authorization" not in seen and b"sk-ragon" not in seen
    assert methods == ["initialize", "initialized", "thread/list"]  # the handshake was replayed


def test_a_thread_is_placed_by_the_rule_on_the_secondary_while_other_requests_stay_home(tmp_path):
    async def go():
        async with cluster(tmp_path, capacity=1) as c:
            set_router(c)
            reader, writer, _ = await routed(c)  # takes the primary's one place
            # the account's last node is now the secondary: the rule (§7.2) puts the thread there
            c.nodes["P"]["gate"].placement.remember_last("alice", "S")
            started = await call(reader, writer, 2, "thread/start", {"model": None})
            read = await call(reader, writer, 3, "fs/readFile", {"path": "/x"})
            result = (started, read, c.nodes["P"]["app"].methods(), c.nodes["S"]["app"].methods())
            writer.close()
            return result

    started, read, primary, secondary = run(go())
    assert started["result"]["thread"]["id"] == "S-t1"
    assert read["result"] == {"node": "P"}  # no threadId: the home node
    assert "thread/start" in secondary and "thread/start" not in primary


def test_an_attach_the_primary_hands_to_a_secondary_has_that_node_as_home(tmp_path):
    async def go():
        async with cluster(tmp_path, capacity=1) as c:
            set_router(c)
            first = await attach_at(c.nodes["P"], ALICE)  # a plain hold: it fills the primary
            await until(lambda: c.nodes["P"]["gate"].placement.sessions == 1)
            reader, writer, _ = await routed(c, BOB)
            read = await call(reader, writer, 2, "fs/readFile", {"path": "/x"})
            listing = await call(reader, writer, 3, "thread/list", {"limit": 5})
            writer.close()
            first[1].close()
            return read, listing, c.nodes["S"]["app"].heads

    read, listing, heads = run(go())
    assert read["result"] == {"node": "S"}
    assert [t["id"] for t in listing["result"]["data"]] == ["S-old", "P-old"]
    assert len(heads) == 1  # the one placement ticket served the one dial of the home node


def test_a_client_that_closes_leaves_no_session_counted(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            set_router(c)
            _reader, writer, _ = await routed(c)
            held = c.nodes["P"]["gate"].placement.sessions
            writer.write(frame(CLOSE, b"\x03\xe8", masked=True))
            await writer.drain()
            await asyncio.wait_for(c.nodes["P"]["app"].ended.wait(), 5)
            await until(lambda: c.nodes["P"]["gate"].placement.sessions == 0)
            return held, c.nodes["P"]["gate"].placement.sessions

    assert run(go()) == (1, 0)


# -- the handshake and the dialer, unit level ------------------------------------------------


def head_of(key, **more):
    lines = [
        b"HTTP/1.1 101 Switching Protocols",
        b"Upgrade: websocket",
        b"Connection: Upgrade",
        b"Sec-WebSocket-Accept: " + mgr.Handshake.accept(key),
    ]
    lines += [f"{name}: {value}".encode() for name, value in more.items()]
    return b"\r\n".join(lines) + b"\r\n\r\n"


def test_the_handshake_accepts_only_a_clean_version_13_upgrade_with_one_valid_key():
    ok = [(b"sec-websocket-key", KEY), (b"sec-websocket-version", b"13")]
    assert mgr.Handshake.answer(ok).startswith(b"HTTP/1.1 101 ")
    assert b"Sec-WebSocket-Extensions" not in mgr.Handshake.answer(
        [*ok, (b"sec-websocket-extensions", b"permessage-deflate")]
    )
    for bad in (
        [(b"sec-websocket-version", b"13")],
        [(b"sec-websocket-key", KEY)],
        [(b"sec-websocket-key", KEY), (b"sec-websocket-version", b"8")],
        [(b"sec-websocket-key", b"short"), (b"sec-websocket-version", b"13")],
        [*ok, (b"sec-websocket-key", KEY)],
        [*ok, (b"sec-websocket-version", b"13")],
    ):
        assert mgr.Handshake.answer(bad) is None


def test_the_upstream_check_refuses_a_wrong_accept_an_extension_a_subprotocol_and_a_non_101():
    assert mgr.Handshake.verify(head_of(KEY), KEY)
    assert not mgr.Handshake.verify(head_of(b"other-key-xxxxxxx"), KEY)
    assert not mgr.Handshake.verify(head_of(KEY, **{"Sec-WebSocket-Extensions": "x"}), KEY)
    assert not mgr.Handshake.verify(head_of(KEY, **{"Sec-WebSocket-Protocol": "x"}), KEY)
    assert not mgr.Handshake.verify(head_of(KEY).replace(b" 101 ", b" 200 "), KEY)
    assert not mgr.Handshake.verify(head_of(KEY).replace(b"Upgrade: websocket", b"X: y"), KEY)
    good = head_of(KEY)
    assert b"Connection: Upgrade" in good
    assert mgr.Handshake.verify(
        good.replace(b"Connection: Upgrade", b"connection: keep-alive, UPGRADE"), KEY
    )
    for wrong in (
        b"X: y",
        b"Connection: close",
        b"Connection: keep-alive",
        b"Connection: upgraded",
    ):
        assert not mgr.Handshake.verify(good.replace(b"Connection: Upgrade", wrong), KEY), wrong
    assert not mgr.Handshake.verify(good.replace(b"Connection: Upgrade\r\n", b""), KEY)
    assert not mgr.Handshake.verify(good.replace(b"HTTP/1.1 101", b"HTTP/1.0 101"), KEY)
    assert not mgr.Handshake.verify(good.replace(b"HTTP/1.1 101", b"XTTP/1.1 101"), KEY)
    request = mgr.Handshake.request(b"node", KEY, b"tkt")
    assert b"ragon-node-ticket: tkt" in request and b"authorization" not in request.lower()


async def tls_server(tmp_path, script):
    folder = ModelGateTls.ensure(tmp_path / "tls", ["localhost"])
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(folder / "server.pem", folder / "server.key")
    seen: list[bytes] = []

    async def serve(reader, writer):
        head = await reader.readuntil(b"\r\n\r\n")
        seen.append(head)
        key = next(
            line.split(b":", 1)[1].strip()
            for line in head.split(b"\r\n")
            if line.lower().startswith(b"sec-websocket-key:")
        )
        writer.write(script(key))
        await writer.drain()
        writer.close()

    server = await asyncio.start_server(serve, "127.0.0.1", 0, ssl=context)
    target = mgp.Target(
        "S", "127.0.0.1", server.sockets[0].getsockname()[1], str(folder / "ca.pem"), "localhost"
    )
    return server, target, seen


def test_the_dialer_opens_a_node_over_tls_with_the_ticket_and_nothing_else(tmp_path):
    async def go():
        server, target, seen = await tls_server(tmp_path, lambda key: head_of(key))
        try:
            dialer = mgr.Dialer("P", None, {"S": target}, lambda _node: "T1")
            link = await dialer.open("S")
            await link.close()
        finally:
            server.close()
        return seen

    seen = run(go())
    assert b"ragon-node-ticket: T1" in seen[0] and b"Host: localhost" in seen[0]
    assert b"authorization" not in seen[0].lower() and b"cookie" not in seen[0].lower()


@pytest.mark.parametrize(
    "script",
    [
        lambda key: head_of(b"wrong-key-xxxxxxx"),
        lambda key: head_of(key, **{"Sec-WebSocket-Extensions": "permessage-deflate"}),
        lambda key: b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n",
        lambda key: b"garbage",
        lambda key: head_of(key).replace(b"Connection: Upgrade\r\n", b""),
        lambda key: head_of(key).replace(b"Connection: Upgrade", b"Connection: close"),
    ],
)
def test_the_dialer_refuses_a_node_whose_answer_is_not_a_clean_101(tmp_path, script):
    async def go():
        server, target, _ = await tls_server(tmp_path, script)
        try:
            dialer = mgr.Dialer("P", None, {"S": target}, lambda _node: "T1")
            with pytest.raises(ConnectionError):
                await dialer.open("S")
        finally:
            server.close()

    run(go())


def test_the_dialer_refuses_an_untrusted_certificate_a_wrong_name_no_ticket_and_unknown_nodes(
    tmp_path,
):
    async def go():
        server, target, seen = await tls_server(tmp_path, lambda key: head_of(key))
        other = ModelGateTls.ensure(tmp_path / "other-tls", ["localhost"])
        try:
            for shown in (
                mgp.Target("S", target.host, target.port, str(other / "ca.pem"), "localhost"),
                mgp.Target("S", target.host, target.port, target.ca_file, "elsewhere.invalid"),
            ):
                with pytest.raises(ConnectionError):
                    await mgr.Dialer("P", None, {"S": shown}, lambda _n: "T1").open("S")
            with pytest.raises(ConnectionError):  # no ticket can be issued: nothing is dialled
                await mgr.Dialer("P", None, {"S": target}, lambda _n: None).open("S")
            with pytest.raises(ConnectionError):  # a node outside the set
                await mgr.Dialer("P", None, {"S": target}, lambda _n: "T1").open("Z")
            with pytest.raises(ConnectionError):  # the local node without a socket
                await mgr.Dialer("P", None, {"S": target}, lambda _n: "T1").open("P")
        finally:
            server.close()
        return seen

    assert run(go()) == []


def test_a_missing_router_module_refuses_before_the_101_and_the_bare_import_is_the_fallback(
    tmp_path, monkeypatch
):
    def missing(cls):
        raise ImportError("no router")

    async def go():
        async with cluster(tmp_path) as c:
            set_router(c)
            monkeypatch.setattr(ModelGateService, "load_router", classmethod(missing))
            return await refused_at(c.nodes["P"], ALICE), c.nodes["P"]["app"].heads

    answer, heads = run(go())
    assert b" 502 " in answer.split(b"\r\n")[0] and heads == []


def test_the_service_loads_the_router_from_the_package_and_from_beside_itself(monkeypatch):
    import importlib
    import sys

    assert ModelGateService.load_router() is mgr
    real = importlib.import_module
    beside = "model_gate_router"

    def only_bare(name, *args):
        if name.startswith("dreamference."):
            raise ImportError(name)
        return real(name, *args)

    monkeypatch.setitem(sys.modules, beside, mgr)
    monkeypatch.setattr(importlib, "import_module", only_bare)
    assert ModelGateService.load_router() is mgr


def test_the_101_carries_codexs_size_header_for_the_router_frame_limit():
    ok = [(b"sec-websocket-key", KEY), (b"sec-websocket-version", b"13")]
    answer = mgr.Handshake.answer(ok).lower()
    assert b"x-codex-websocket-max-unfragmented-message-bytes: 16777216" in answer


@pytest.mark.parametrize(
    ("valid", "malformed"),
    [
        (b"101 Switching Protocols", b"101"),
        (b"Connection: Upgrade", b" Connection: Upgrade"),
        (b"Connection: Upgrade", b"Connection : Upgrade"),
        (b"Connection: Upgrade", b"bad line\r\nConnection: Upgrade"),
        (b"Connection: Upgrade", b"Connection: Upgrade\x0b"),
    ],
)
def test_a_malformed_upgrade_response_never_completes_the_handshake(valid, malformed):
    assert not mgr.Handshake.verify(head_of(KEY).replace(valid, malformed), KEY)


def test_only_a_complete_upgrade_within_the_header_budget_is_accepted():
    head = head_of(KEY)
    prefix = head[:-2] + b"Field: "
    exact = prefix + b"x" * (mgr.HEAD_MAX - len(prefix) - len(mgr.HEAD_END)) + mgr.HEAD_END
    assert mgr.Handshake.verify(exact, KEY)
    assert not mgr.Handshake.verify(exact.replace(b"Field: ", b"Field:  "), KEY)
    assert not mgr.Handshake.verify(head[:-2], KEY)
