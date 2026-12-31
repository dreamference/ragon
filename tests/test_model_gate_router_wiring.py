"""The router wired into the gate (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.3, row RS2, T17).

Two gates run in this process on loopback with test certificates (the placement test's cluster),
each in front of a stand-in app-server that speaks JSON-RPC over WebSocket. The primary's
`placement.json` turns the router on (it is on by default with peers; the placement tests' cluster
says `"router": false`); a client attaches with a bearer and talks JSON-RPC. No
network beyond loopback, no account, no model. The unit tests of the handshake and of the dialer
use a scripted TLS server. Without the wiring none of this exists.
"""

import asyncio
import base64
import json
import ssl
from pathlib import Path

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
        self.name = Path(path).name.removesuffix(".sock")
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
        if method == "turn/start":
            return {"turn": {"id": f"{self.name}-turn", "status": "inProgress", "items": []}}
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


def test_with_the_router_off_the_attach_is_carried_byte_for_byte_as_before(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:  # the cluster's primary says "router": false
            _reader, writer, head = await attach_at(c.nodes["P"], ALICE)
            writer.write(frame(TEXT, b"not json at all", masked=True))
            await writer.drain()
            await until(lambda: c.frames("P"))
            writer.close()
            return head, c.frames("P"), None

    head, frames, _ = run(go())
    assert head.startswith(b"HTTP/1.1 101 ")
    assert frames == [(TEXT, b"not json at all")]  # a router would have refused it


def test_a_primary_with_peers_routes_when_the_file_does_not_say(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            path = c.nodes["P"]["state"] / mgp.PLACEMENT_FILE
            document = json.loads(path.read_text())
            del document["router"]
            path.write_text(json.dumps(document))
            reader, writer, head = await attach_at(c.nodes["P"], ALICE)
            info = {"clientInfo": {"name": "t", "version": "1"}}
            answer = await call(reader, writer, 1, "initialize", info)
            writer.close()
            return head, answer

    head, answer = run(go())
    assert head.startswith(b"HTTP/1.1 101 ")
    assert answer["result"]["codexHome"] == "/ragon"  # the router's answer, not the node's own


def test_the_router_switch_defaults_on_for_a_primary_with_peers_only():
    peer = {"node_id": "S", "host": "h", "port": 1, "ca_file": "c", "key": tgp.KEY_HEX}
    primary = {"node_id": "P", "role": "primary", "peers": [peer]}
    assert mgp.GatePlacement.parse(primary).router is True
    assert mgp.GatePlacement.parse({**primary, "router": False}).router is False
    assert mgp.GatePlacement.parse({"node_id": "P", "role": "primary"}).router is False
    assert mgp.GatePlacement.parse({"node_id": "P", "role": "primary", "peers": []}).router is False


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


@pytest.mark.parametrize("state", ["last", "full", "maintenance"])
def test_a_new_thread_starts_on_the_primary_whatever_the_last_node_was(tmp_path, state):
    async def go():
        async with cluster(tmp_path, capacity=1) as c:
            set_router(c)
            reader, writer, _ = await routed(c)
            c.nodes["P"]["gate"].placement.remember_last("alice", "S")
            if state == "full":
                c.nodes["P"]["gate"].placement.sessions = 5
            elif state == "maintenance":
                path = c.nodes["P"]["state"] / mgp.MAINTENANCE_FILE
                path.write_text(json.dumps({"active": True}))
            started = await call(reader, writer, 2, "thread/start", {"model": None})
            writer.close()
            return started, c.nodes["S"]["app"].methods()

    started, secondary = run(go())
    assert started["result"]["thread"]["id"] == "P-t1"
    assert "thread/start" not in secondary


def test_a_node_keeps_its_older_threads_and_a_fork_of_one_is_refused_with_the_reason(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            set_router(c)
            reader, writer, _ = await routed(c)
            await call(reader, writer, 2, "thread/list", {"limit": 10})
            read = await call(reader, writer, 3, "thread/read", {"threadId": "S-old"})
            forked = await call(reader, writer, 4, "thread/fork", {"threadId": "S-old"})
            # The connection goes on, and the refused id is free again.
            again = await call(reader, writer, 4, "thread/start", {"model": None})
            writer.close()
            return read, forked, again, c.nodes["S"]["app"].methods()

    read, forked, again, secondary = run(go())
    assert "error" not in read and "thread/read" in secondary
    assert forked["error"]["message"] == mgr.FORK_REFUSED and "thread/fork" not in secondary
    assert again["result"]["thread"]["id"] == "P-t1"


def set_rules(c, rules, node="P"):
    path = c.nodes[node]["state"] / mgp.PLACEMENT_FILE
    document = json.loads(path.read_text())
    document["rules"] = rules
    path.write_text(json.dumps(document))


@pytest.mark.parametrize(
    "rule", [{"reservedUser": "bob"}, {"reservedGroup": "staff"}, {"accepts": False}]
)
def test_a_node_the_rules_keep_from_the_account_is_never_listed_placed_or_dialled(tmp_path, rule):
    async def go():
        async with cluster(tmp_path) as c:
            set_router(c)
            set_rules(c, {"S": rule})
            reader, writer, _ = await routed(c)
            c.nodes["P"]["gate"].placement.remember_last("alice", "S")  # the rule would pick S
            started = await call(reader, writer, 2, "thread/start", {"model": None})
            listing = await call(reader, writer, 3, "thread/list", {"limit": 10})
            read = await call(reader, writer, 4, "thread/read", {"threadId": "S-old"})
            result = (started, listing, read, c.nodes["S"]["app"].heads)
            writer.close()
            return result

    started, listing, _read, heads = run(go())
    assert started["result"]["thread"]["id"] == "P-t1"
    assert [t["id"] for t in listing["result"]["data"]] == ["P-old"]
    assert heads == []  # no ticket was minted for S and no dial reached it


def test_the_routed_ticket_source_refuses_a_node_the_account_may_not_use(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            set_rules(c, {"S": {"reservedUser": "bob"}})
            gate = c.nodes["P"]["gate"]
            config = gate.placement.config()
            only_home = gate.routed_tickets(config, "alice", ({}, frozenset({"P"})))
            with_s = gate.routed_tickets(config, "bob", ({}, frozenset({"P", "S"})))
            return only_home("S"), with_s("S")

    refused, minted = run(go())
    assert refused is None and isinstance(minted, str) and minted


def test_a_turn_begun_over_a_router_attach_is_known_as_its_accounts(tmp_path):
    async def body():
        async with cluster(tmp_path) as c:
            set_router(c)
            reader, writer, _ = await routed(c)
            made = await call(reader, writer, 2, "thread/start", {})
            thread = made["result"]["thread"]["id"]
            await call(reader, writer, 3, "turn/start", {"threadId": thread, "input": []})
            writer.close()
            told = json.dumps({"turn_id": "P-turn"}).encode()
            return await c.nodes["P"]["gate"].turns.account([(b"x-codex-turn-metadata", told)])

    account = run(body())
    assert account is not None and account[0] == "alice", account


def test_a_router_attach_is_remembered_as_the_accounts_last_node(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            set_router(c)
            gate = c.nodes["P"]["gate"]
            before = gate.placement.last_table().get("alice")
            _reader, writer, _ = await routed(c)
            after = gate.placement.last_table().get("alice")
            writer.close()
            return before, after

    assert run(go()) == (None, "P")


def test_a_routed_attach_on_a_full_primary_is_taken_for_an_account_that_was_last_there(tmp_path):
    """A full primary refuses other accounts: test_model_gate_placement_choice.py."""

    async def go():
        async with cluster(tmp_path, capacity=1) as c:
            set_router(c)
            last = c.nodes["P"]["state"] / mgp.LAST_FILE
            last.write_text(json.dumps({"bob": "P"}))
            c.nodes["P"]["gate"].placement.last = None
            first = await attach_at(c.nodes["P"], ALICE)
            await until(lambda: c.nodes["P"]["gate"].placement.sessions == 1)
            reader, writer, _ = await routed(c, BOB)
            read = await call(reader, writer, 2, "fs/readFile", {"path": "/x"})
            listing = await call(reader, writer, 3, "thread/list", {"limit": 5})
            writer.close()
            first[1].close()
            return read, listing, c.nodes["S"]["app"].heads

    read, listing, heads = run(go())
    assert read["result"] == {"node": "P"}
    assert [t["id"] for t in listing["result"]["data"]] == ["S-old", "P-old"]
    assert len(heads) == 1  # one ticket, one dial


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


def test_the_dialer_never_reaches_a_node_that_resolves_off_the_local_network(tmp_path, monkeypatch):
    async def go():
        server, target, seen = await tls_server(tmp_path, lambda key: head_of(key))
        target.host = "node.example"
        tgp.resolve_to(monkeypatch, "127.0.0.1", "8.8.8.8")
        try:
            with pytest.raises(ConnectionError):
                await mgr.Dialer("P", None, {"S": target}, lambda _node: "T1").open("S")
        finally:
            server.close()
        assert seen == []

    run(go())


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


def test_the_dialer_reaches_a_windows_app_server_on_the_port_its_endpoint_file_names(
    tmp_path, monkeypatch
):
    async def go():
        heads = []

        async def serve(reader, writer):
            head = await reader.readuntil(b"\r\n\r\n")
            heads.append(head)
            key = [v for v in head.split(b"\r\n") if v.lower().startswith(b"sec-websocket-key:")]
            accept = accept_key(key[0].split(b":", 1)[1].strip())
            writer.write(
                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n"
                b"Connection: Upgrade\r\nSec-WebSocket-Accept: " + accept + b"\r\n\r\n"
            )
            await writer.drain()

        server = await asyncio.start_server(serve, "127.0.0.1", 0)
        port = server.sockets[0].getsockname()[1]
        endpoint = tmp_path / "app-server.port"
        endpoint.write_text(f"{port}\n")
        monkeypatch.delattr(asyncio, "open_unix_connection", raising=False)
        dialer = mgr.Dialer("P", str(endpoint), {}, lambda node: None)
        link = await dialer.open("P")
        await link.close()
        endpoint.write_text("not a port")
        with pytest.raises(ConnectionError):
            await dialer.open("P")
        server.close()
        return heads

    heads = run(go())
    assert len(heads) == 1 and b"Host: localhost" in heads[0]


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


# -- row 4b: input left before a restart goes out on its own user's next attach ----------------


def test_input_left_for_a_node_goes_out_on_the_users_next_attach_and_never_for_another_user(
    tmp_path,
):
    async def go():
        async with cluster(tmp_path) as c:
            set_router(c)
            steer = {"threadId": "S-old", "input": "kept across the restart"}
            left = {
                "version": 1,
                "nodes": {},
                "rows": [],
                "held": [
                    {
                        "token": "t1",
                        "account": "alice",
                        "conn": "gone",
                        "node": "S",
                        "method": "turn/steer",
                        "params": steer,
                        "size": 10,
                    }
                ],
                "clients": {"gone": {"clientInfo": {"name": "old", "version": "1"}}},
            }
            path = c.nodes["P"]["state"] / "paused.json"
            path.write_text(json.dumps(left))
            _, bob, _ = await routed(c, BOB)
            await asyncio.sleep(0.3)
            after_bob = list(c.nodes["S"]["app"].methods())
            _, alice, _ = await routed(c)
            app = c.nodes["S"]["app"]
            await until(lambda: "turn/steer" in app.methods())
            await until(lambda: json.loads(path.read_text())["held"] == [])
            heads = list(app.heads)
            bob.close()
            alice.close()
            return after_bob, app.methods(), heads

    after_bob, methods, heads = run(go())
    assert "turn/steer" not in after_bob
    assert methods == ["initialize", "initialized", "thread/resume", "turn/steer"]
    assert all(b"authorization" not in head.lower() for head in heads)  # a ticket, no bearer


def test_input_left_for_a_node_the_rules_now_keep_from_its_user_is_not_delivered(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            set_router(c)
            set_rules(c, {"S": {"reservedUser": "bob"}})
            left = {
                "version": 1,
                "nodes": {},
                "rows": [],
                "held": [
                    {
                        "token": "t1",
                        "account": "alice",
                        "conn": "gone",
                        "node": "S",
                        "method": "turn/steer",
                        "params": {"threadId": "S-old", "input": "left"},
                        "size": 10,
                    }
                ],
                "clients": {"gone": {"clientInfo": {"name": "old", "version": "1"}}},
            }
            path = c.nodes["P"]["state"] / "paused.json"
            path.write_text(json.dumps(left))
            _, alice, _ = await routed(c)
            await asyncio.sleep(0.3)
            result = (c.nodes["S"]["app"].heads, json.loads(path.read_text())["held"])
            alice.close()
            return result

    heads, held = run(go())
    assert heads == []  # no courier, no ticket for the node reserved for another account
    assert [entry["token"] for entry in held] == ["t1"]  # kept, not dropped


# -- a node whose primary cannot be reached -----------------------------------------------------


async def attach_with_the_primary_down(c, extra=b""):
    """An attach at S with a cached sign-in while P and the account service are both gone."""
    warm = await attach_at(c.nodes["S"], ALICE)
    warm[1].close()
    c.accounts.down = True
    c.nodes["P"]["gate"].server.close()
    await c.nodes["P"]["gate"].server.wait_closed()
    reader, writer, head = await attach_at(c.nodes["S"], ALICE, extra)
    assert head.startswith(b"HTTP/1.1 101 "), head
    return reader, writer, head


@pytest.mark.parametrize("managed", [False, True])
@pytest.mark.parametrize(
    ("method", "params"),
    [
        ("thread/start", {"model": None}),
        ("thread/start", None),
        ("thread/fork", {"threadId": "S-old"}),
        ("thread/resume", {"threadId": "S-old", "history": [{"type": "message"}]}),
        ("review/start", {"threadId": "S-old", "delivery": "detached"}),
    ],
)
def test_a_node_starts_no_session_while_its_primary_is_down_and_names_the_primary(
    tmp_path, monkeypatch, method, params, managed
):
    if managed:
        monkeypatch.setattr(ModelGateService, "managed_settings", lambda *_: {"model": "m"})

    async def go():
        async with cluster(tmp_path) as c:
            reader, writer, _ = await attach_with_the_primary_down(c)
            await call(reader, writer, 1, "initialize", {"clientInfo": {"name": "t"}})
            refused = await call(reader, writer, 2, method, params)
            listed = await call(reader, writer, 3, "thread/list", {})
            writer.close()
            return refused, listed, c.nodes["S"]["app"].methods()

    refused, listed, methods = run(go())
    assert "the primary, P," in refused["error"]["message"], refused
    assert listed["result"]["data"][0]["id"] == "S-old"  # the connection goes on
    assert methods == ["initialize", "thread/list"]


def test_a_session_the_node_holds_is_read_and_resumed_while_its_primary_is_down(tmp_path):
    asked = [
        ("thread/read", {"threadId": "S-old"}),
        ("thread/resume", {"threadId": "S-old", "history": None}),
        ("turn/start", {"threadId": "S-old", "input": []}),
        ("review/start", {"threadId": "S-old", "delivery": "inline"}),
    ]

    async def go():
        async with cluster(tmp_path) as c:
            extra = b"Sec-WebSocket-Extensions: permessage-deflate\r\n"
            reader, writer, _ = await attach_with_the_primary_down(c, extra)
            answers = [
                await call(reader, writer, ident, method, params)
                for ident, (method, params) in enumerate(asked)
            ]
            writer.write(frame(CLOSE, b"\x03\xe8", masked=True))
            await writer.drain()
            closed = await asyncio.wait_for(read_frame(reader), 5)
            app = c.nodes["S"]["app"]
            sent = [json.loads(p) for op, p in app.frames if op == TEXT]
            return answers, sent, closed, app.heads[-1]

    answers, sent, closed, head = run(go())
    assert all("result" in answer for answer in answers), answers
    assert [(message["method"], message["params"]) for message in sent] == asked
    assert closed == (CLOSE, b"\x03\xe8")
    assert b"extensions" not in head.lower()  # the gate reads the messages


def test_a_refusal_never_lands_inside_a_message_the_app_server_sends_in_parts():
    """`HeldSessions` writes to the client beside the app-server's own frames."""

    class Sink:
        def __init__(self):
            self.sent = b""

        def write(self, data):
            self.sent += data

        async def drain(self):
            await asyncio.sleep(0)

    async def go():
        source, sink = asyncio.StreamReader(), Sink()
        held = mgr.HeldSessions(mgr.WsLink(source, sink, server_side=True), "no")
        relay = asyncio.ensure_future(held.relay(mgr.WsLink(source, sink, server_side=False)))
        source.feed_data(b"\x01\x02ab")  # the first part of a text message
        await asyncio.sleep(0.01)
        refusal = asyncio.ensure_future(held.refused(b'{"id":7,"method":"thread/start"}'))
        await asyncio.sleep(0.01)
        source.feed_data(b"\x80\x02cd")  # its last part
        assert await refusal
        source.feed_eof()
        with pytest.raises(asyncio.IncompleteReadError):
            await relay
        return sink.sent

    sent = run(go())
    assert sent.startswith(b"\x01\x02ab\x80\x02cd\x81") and b'"id":7' in sent


async def read_reply(reader, ident, timeout=8.0):
    while True:
        _opcode, payload = await asyncio.wait_for(read_frame(reader), timeout)
        message = json.loads(payload)
        if message.get("id") == ident and "method" not in message:
            return message


def test_new_thread_waits_for_primary_during_app_server_restart(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            set_router(c)
            reader, writer, _ = await routed(c)
            old_primary = c.nodes["P"]["app"]
            sock_path = old_primary.path
            await old_primary.stop()
            Path(sock_path).unlink(missing_ok=True)
            registry = c.nodes["P"]["gate"].pause_registry
            assert registry is not None
            await until(lambda: "P" in registry.paused())
            body = {"id": 2, "method": "thread/start", "params": {"model": None}}
            writer.write(frame(TEXT, json.dumps(body).encode(), masked=True))
            await writer.drain()
            await asyncio.sleep(0.1)
            restarted = RpcAppServer(sock_path)
            c.nodes["P"]["app"] = restarted
            await restarted.start()
            started = await read_reply(reader, 2)
            writer.close()
            return started, restarted.methods(), c.nodes["S"]["app"].methods()

    started, primary_methods, secondary_methods = run(go())
    assert "thread/start" not in secondary_methods, (started, secondary_methods)
    if "result" in started:
        assert started["result"]["thread"]["id"] == "P-t1"
        assert "thread/start" in primary_methods
    else:
        error = started["error"]
        assert error["code"] == mgr.INTERNAL_ERROR
        message = error["message"]
        assert "unreachable" in message or "not reachable" in message


class OwnedThreadsAppServer(RpcAppServer):
    def __init__(self, path, status=b"101 Switching Protocols"):
        super().__init__(path, status)
        stamp = 100 if self.name == "P" else 200
        old = f"{self.name}-old"
        self.owned = {old: {"id": old, "createdAt": stamp, "updatedAt": stamp}}

    def resumed_ids(self):
        messages = [json.loads(p) for op, p in self.frames if op == TEXT]
        return [
            (m.get("params") or {}).get("threadId")
            for m in messages
            if m.get("method") == "thread/resume"
        ]

    def thread_reply(self, ident, params):
        thread_id = params.get("threadId") or params.get("conversationId")
        if thread_id in self.owned:
            return {"id": ident, "result": {"thread": dict(self.owned[thread_id])}}
        err = {"code": mgr.INVALID_REQUEST, "message": f"thread not found: {thread_id}"}
        return {"id": ident, "error": err}

    def list_result(self, method, params):
        if method == "thread/loaded/list":
            return {"data": list(self.owned), "nextCursor": None}
        data = list(self.owned.values())
        if method == "thread/search":
            query = params.get("query") or ""
            data = [{"thread": t, "snippet": t["id"]} for t in data if query in t["id"]]
        return {"data": data, "nextCursor": None, "backwardsCursor": None}

    def reply_for(self, message):
        ident = message["id"]
        method = message["method"]
        params = message.get("params") or {}
        if method in {"thread/resume", "thread/read"}:
            return self.thread_reply(ident, params)
        if method in mgr.LIST_METHODS:
            return {"id": ident, "result": self.list_result(method, params)}
        result = self.answer(method, params)
        if method == "thread/start":
            self.owned[result["thread"]["id"]] = result["thread"]
        return {"id": ident, "result": result}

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
                reply = self.reply_for(message)
                writer.write(frame(TEXT, json.dumps(reply).encode(), masked=False))
                await writer.drain()


def test_fresh_connection_resumes_secondary_thread_without_listing(tmp_path, monkeypatch):
    monkeypatch.setattr(tgp, "AppServer", OwnedThreadsAppServer)

    async def go():
        async with cluster(tmp_path) as c:
            set_router(c)
            reader, writer, _ = await routed(c)
            resumed = await call(reader, writer, 2, "thread/resume", {"threadId": "S-old"})
            read = await call(reader, writer, 3, "thread/read", {"threadId": "S-old"})
            primary_resumes = c.nodes["P"]["app"].resumed_ids()
            secondary_resumes = c.nodes["S"]["app"].resumed_ids()
            writer.close()
            return resumed, read, primary_resumes, secondary_resumes

    resumed, read, primary_resumes, secondary_resumes = run(go())
    assert "error" not in resumed, resumed
    assert resumed["result"]["thread"]["id"] == "S-old"
    assert primary_resumes == []
    assert secondary_resumes == ["S-old"]
    assert "error" not in read and read["result"]["thread"]["id"] == "S-old"
