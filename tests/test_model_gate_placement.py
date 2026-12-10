"""Placement and secondaries (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.2, T13).

Two gates run in this process on loopback with test certificates, one as the primary and one as a
secondary, each in front of a stand-in app-server on a socket in the test's folder. The secondary's
accounts service is the real `AccountsSecondary` (its 60 s cache of the live check is the one the
gate relies on) in front of a scripted primary that can go down. No network beyond loopback, no
account, no model.
"""

import asyncio
import contextlib
import json
import os
import pathlib
import stat
import struct
import sys
import time
import types

import pytest
from test_model_gate_session_ws import (
    CLOSE,
    TEXT,
    AppServer,
    body,
    frame,
    read_frame,
    status,
)

from dreamference.accounts.accounts_secondary import AccountsSecondary
from dreamference.vllm_server import model_gate_placement as mgp
from dreamference.vllm_server.model_gate_service import ModelGateService
from dreamference.vllm_server.model_gate_tls import ModelGateTls

ACCT_A, ACCT_B = "sk-ragon-acct-a", "sk-ragon-acct-b"
USERS = {ACCT_A: "acct-a", ACCT_B: "acct-b"}
KEY = bytes(range(32))
KEY_HEX = KEY.hex()
OTHER_KEY = bytes(range(1, 33))


def view(node_id, **kw):
    base = {"primary": False, "up": True, "room": True, "load": 0.0, "models": None}
    return mgp.View(node_id, **{**base, **kw})


# -- the rule (owner Q6) ----------------------------------------------------------------------


def test_the_last_node_wins_when_it_is_up():
    nodes = [view("P", primary=True), view("S1"), view("S2")]
    assert mgp.Rule.choose("S2", nodes).node_id == "S2"


def test_a_last_node_that_is_down_falls_to_the_primary_with_room():
    nodes = [view("P", primary=True), view("S1", up=False)]
    assert mgp.Rule.choose("S1", nodes).node_id == "P"


def test_a_primary_without_room_falls_to_the_least_loaded_secondary():
    nodes = [
        view("P", primary=True, room=False, load=1.0),
        view("S1", load=0.8),
        view("S2", load=0.2),
        view("S3", load=0.1, up=False),
    ]
    assert mgp.Rule.choose(None, nodes).node_id == "S2"


def test_a_secondary_must_serve_the_model_and_no_node_means_none():
    nodes = [
        view("P", primary=True, room=False, models=["a"]),
        view("S1", models=["b"]),
        view("S2", models=["a", "c"], load=0.9),
    ]
    assert mgp.Rule.choose(None, nodes, "a").node_id == "S2"
    assert mgp.Rule.choose(None, nodes, "zzz") is None
    # A last node that does not serve the model is passed over.
    assert mgp.Rule.choose("S1", nodes, "a").node_id == "S2"
    assert mgp.Rule.choose(None, [view("P", primary=True, up=False)]) is None


# -- the ticket ----------------------------------------------------------------------------------


def mint(key=KEY, aud="S", sub="acct-a", now=None, ttl=30.0, **more):
    return mgp.Ticket.mint(key, {"aud": aud, "sub": sub, **more}, now or time.time(), ttl)[0]


def test_a_ticket_is_valid_for_its_audience_and_account_only():
    now = time.time()
    token = mint(now=now)
    assert mgp.Ticket.check(KEY, token, "S", now)["sub"] == "acct-a"
    assert mgp.Ticket.check(OTHER_KEY, token, "S", now) is None  # forged: another key
    assert mgp.Ticket.check(KEY, token, "Q", now) is None  # another node
    assert mgp.Ticket.check(KEY, token, "S", now + 31) is None  # expired
    body_, _, mac = token.partition(".")
    swapped = mgp.b64(
        json.dumps({"aud": "S", "sub": "root", "exp": int(now) + 30, "jti": "x"}).encode()
    )
    assert mgp.Ticket.check(KEY, f"{swapped}.{mac}", "S", now) is None  # the claims were changed
    assert mgp.Ticket.check(KEY, body_ + "." + "0" * 64, "S", now) is None
    assert mgp.Ticket.check(KEY, "garbage", "S", now) is None
    # A ticket's MAC is not a node call's: the keys are derived apart.
    assert mgp.derive(KEY, mgp.TICKET_KEY_LABEL) != mgp.derive(KEY, mgp.CALL_KEY_LABEL)


def secondary_config(tmp_path):
    return mgp.Config(
        "S", mgp.SECONDARY, key=KEY, primary=mgp.Target("P", "127.0.0.1", 1, "ca", "localhost")
    )


def test_a_ticket_works_once_and_a_forged_one_is_refused(tmp_path):
    placement = mgp.GatePlacement(str(tmp_path))
    config = secondary_config(tmp_path)
    token = mint()
    assert placement.verify_ticket(config, token) == ("acct-a", None)
    assert placement.verify_ticket(config, token) is None  # replayed
    assert placement.verify_ticket(config, mint(key=OTHER_KEY)) is None
    assert placement.verify_ticket(None, mint()) is None  # no placement: nothing is accepted
    # A secondary does not hand an attach on, whatever the ticket says.
    assert placement.verify_ticket(config, mint(to="Q")) is None


def test_a_ticket_is_not_accepted_when_the_ledger_cannot_be_written(tmp_path, monkeypatch):
    placement = mgp.GatePlacement(str(tmp_path))
    config = secondary_config(tmp_path)
    token = mint()
    real = os.fsync
    monkeypatch.setattr(os, "fsync", lambda fd: (_ for _ in ()).throw(OSError("disk full")))
    assert placement.verify_ticket(config, token) is None  # no durable spend, no acceptance
    monkeypatch.setattr(os, "fsync", real)
    # Nothing was left half-spent in memory, and a restart sees no spend either way.
    assert placement.verify_ticket(config, token) == ("acct-a", None)
    reborn = mgp.GatePlacement(str(tmp_path))
    assert reborn.verify_ticket(config, token) is None


def test_a_corrupt_ledger_refuses_every_ticket_until_it_reads_again(tmp_path):
    config = secondary_config(tmp_path)
    (tmp_path / mgp.USED_FILE).write_text("{not json")
    placement = mgp.GatePlacement(str(tmp_path))
    assert placement.verify_ticket(config, mint()) is None
    (tmp_path / mgp.USED_FILE).write_text("[]")  # wrong shape is as bad
    assert mgp.GatePlacement(str(tmp_path)).verify_ticket(config, mint()) is None
    (tmp_path / mgp.USED_FILE).write_text("{}")
    assert placement.verify_ticket(config, mint()) == ("acct-a", None)


def test_the_primary_accepts_only_a_ticket_it_issued_for_that_secondary(tmp_path):
    placement = mgp.GatePlacement(str(tmp_path))
    target = mgp.Target("S", "127.0.0.1", 1, "ca", "localhost")
    config = mgp.Config("P", mgp.PRIMARY, peers={"S": mgp.Peer(target, KEY)})
    forged = mint(aud="P", iss="S", to="P")  # valid MAC, but the primary never issued it
    assert placement.verify_ticket(config, forged) is None
    issued = placement.issue(KEY, {"aud": "P", "sub": "acct-a", "iss": "S", "to": "P"})
    assert placement.verify_ticket(config, issued) == ("acct-a", None)
    assert placement.verify_ticket(config, issued) is None
    handed = placement.issue(KEY, {"aud": "P", "sub": "acct-a", "iss": "S", "to": "S"})
    assert placement.verify_ticket(config, handed) == ("acct-a", "S")


def test_the_config_is_unusable_when_anything_is_missing(tmp_path):
    good = {
        "node_id": "S",
        "role": "secondary",
        "key": KEY_HEX,
        "primary": {"node_id": "P", "host": "h", "port": 8000, "ca_file": "/ca"},
    }
    assert mgp.GatePlacement.parse(good) is not None
    for broken in (
        {**good, "key": "abcd"},
        {**good, "key": "zz" * 20},
        {**good, "role": "boss"},
        {**good, "primary": {**good["primary"], "port": 0}},
        {**good, "primary": {**good["primary"], "ca_file": ""}},
        {k: v for k, v in good.items() if k != "primary"},
        {
            "node_id": "P",
            "role": "primary",
            "peers": [{"node_id": "P", "host": "h", "port": 1, "ca_file": "c", "key": KEY_HEX}],
        },
    ):
        assert mgp.GatePlacement.parse(broken) is None


# -- two gates -----------------------------------------------------------------------------------


class Accounts:
    """A scripted primary accounts service (the live check), and a switch that takes it down."""

    def __init__(self):
        self.down = False
        self.calls = 0

    def __call__(self, method, url, headers, body_):
        if self.down:
            raise OSError("down")
        self.calls += 1
        user = USERS.get(headers.get("authorization", "").removeprefix("Bearer "))
        if user is None:
            return 401, {"error": {"message": "no"}}
        return 200, {"user_id": f"id-{user}", "username": user}


async def serve_accounts(handle):
    """A loopback HTTP server over an `AccountsSecondary.handle`-style function."""

    async def one(reader, writer):
        head = await reader.readuntil(b"\r\n\r\n")
        lines = head.decode("latin-1").split("\r\n")
        method, path, _ = lines[0].split(" ", 2)
        headers = {
            k.lower(): v.strip() for k, _, v in (line.partition(":") for line in lines[1:] if line)
        }
        code, _extra, document = handle(method, path, headers)
        payload = json.dumps(document).encode()
        writer.write(
            f"HTTP/1.1 {code} X\r\nContent-Length: {len(payload)}\r\nConnection: close\r\n\r\n".encode()
            + payload
        )
        await writer.drain()
        writer.close()

    server = await asyncio.start_server(one, "127.0.0.1", 0)
    return server, server.sockets[0].getsockname()[1]


class Cluster:
    """A primary `P` and a secondary `S`, each a gate with an app-server and a state folder."""

    def __init__(self, tmp_path):
        self.tmp = tmp_path
        self.accounts = Accounts()
        self.nodes: dict[str, dict] = {}
        self.closers: list = []
        self.cas: dict[str, str] = {}

    async def start(self):
        secondary_accounts = AccountsSecondary(
            "https://primary.invalid:8000", transport=self.accounts
        )

        def primary_users(method, path, headers):
            user = USERS.get(headers.get("authorization", "").removeprefix("Bearer "))
            if user is None:
                return 401, {}, {}
            return 200, {}, {"preferred_username": user}

        def secondary_users(method, path, headers):
            code, extra, document = secondary_accounts.handle(method, path, headers, b"")
            return code, extra, document

        for name, handle in (("P", primary_users), ("S", secondary_users)):
            folder = ModelGateTls.ensure(self.tmp / f"tls-{name}", ["localhost"])
            gate_dir = self.tmp / f"gate-{name}"
            gate_dir.mkdir()
            assert ModelGateTls.stage(folder, gate_dir)
            self.cas[name] = str(folder / "ca.pem")
            state = self.tmp / f"state-{name}"
            state.mkdir()
            if name == "S":
                (state / "node.json").write_text(json.dumps({"secondary": True}))
            accounts, accounts_port = await serve_accounts(
                lambda m, p, h, handle=handle: handle(m, p, h)
            )
            app = AppServer(self.tmp / f"{name}.sock")
            await app.start()
            gate = ModelGateService(
                ("127.0.0.1", 0),
                ("127.0.0.1", 9),
                str(state),
                accounts=("127.0.0.1", accounts_port),
                tls_dir=str(gate_dir / "tls"),
                app_server_socket=str(self.tmp / f"{name}.sock"),
            )
            port = await gate.start()
            self.nodes[name] = {"gate": gate, "app": app, "port": port, "state": state}
            self.closers += [accounts.close, gate.server.close]
        return self

    def write_config(self, capacity=12, **peer_more):
        p, s = self.nodes["P"], self.nodes["S"]
        peer = {
            "node_id": "S",
            "host": "127.0.0.1",
            "port": s["port"],
            "ca_file": self.cas["S"],
            "server_name": "localhost",
            "key": KEY_HEX,
            **peer_more,
        }
        (p["state"] / mgp.PLACEMENT_FILE).write_text(
            json.dumps({"node_id": "P", "role": "primary", "capacity": capacity, "peers": [peer]})
        )
        (s["state"] / mgp.PLACEMENT_FILE).write_text(
            json.dumps(
                {
                    "node_id": "S",
                    "role": "secondary",
                    "key": KEY_HEX,
                    "primary": {
                        "node_id": "P",
                        "host": "127.0.0.1",
                        "port": p["port"],
                        "ca_file": self.cas["P"],
                        "server_name": "localhost",
                    },
                }
            )
        )

    def frames(self, name):
        return [f for f in self.nodes[name]["app"].frames if f[0] == TEXT]

    async def stop(self):
        for close in self.closers:
            close()
        for node in self.nodes.values():
            await node["app"].stop()


@contextlib.asynccontextmanager
async def cluster(tmp_path, **config):
    built = await Cluster(tmp_path).start()
    built.write_config(**config)
    try:
        yield built
    finally:
        await built.stop()


def run(coro):
    return asyncio.run(asyncio.wait_for(coro, 30))


def upgrade_as(token=None, extra=b""):
    auth = b"Authorization: Bearer " + token.encode() + b"\r\n" if token else b""
    return (
        b"GET / HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n"
        b"Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"
        + auth
        + extra
        + b"\r\n"
    )


async def attach_at(node, token, extra=b""):
    reader, writer = await asyncio.open_connection("127.0.0.1", node["port"])
    writer.write(upgrade_as(token, extra))
    await writer.drain()
    head = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), 5)
    return reader, writer, head


async def say(reader, writer, text):
    writer.write(frame(TEXT, text, masked=True))
    await writer.drain()
    return await asyncio.wait_for(read_frame(reader), 5)


async def refused_at(node, token=None, extra=b""):
    reader, writer = await asyncio.open_connection("127.0.0.1", node["port"])
    writer.write(upgrade_as(token, extra))
    await writer.drain()
    answer = await asyncio.wait_for(reader.read(), 5)
    writer.close()
    return answer


@pytest.fixture(autouse=True)
def quiet(monkeypatch):
    lines: list[str] = []
    monkeypatch.setattr(ModelGateService, "log", classmethod(lambda cls, line: lines.append(line)))
    return lines


# -- T13: attach at the primary -----------------------------------------------------------------


def test_an_attach_at_the_primary_is_served_by_the_primary_when_it_has_room(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            reader, writer, head = await attach_at(c.nodes["P"], ACCT_A)
            echoed = await say(reader, writer, b"hello")
            writer.close()
            return head, echoed, c.frames("P"), c.frames("S")

    head, echoed, primary, secondary = run(go())
    assert head.startswith(b"HTTP/1.1 101 ") and echoed == (TEXT, b"hello")
    assert primary == [(TEXT, b"hello")] and secondary == []


def test_a_full_primary_forwards_to_the_secondary_which_gets_no_bearer(tmp_path):
    async def go():
        async with cluster(tmp_path, capacity=1) as c:
            first = await attach_at(c.nodes["P"], ACCT_A)  # takes the primary's one place
            await say(first[0], first[1], b"first")
            reader, writer, head = await attach_at(c.nodes["P"], ACCT_B)
            echoed = await say(reader, writer, b"second")
            last = json.loads((c.nodes["P"]["state"] / mgp.LAST_FILE).read_text())
            result = (head, echoed, c.frames("P"), c.frames("S"), c.nodes["S"]["app"].heads, last)
            writer.close()
            first[1].close()
            return result

    head, echoed, primary, secondary, heads, last = run(go())
    assert head.startswith(b"HTTP/1.1 101 ") and echoed == (TEXT, b"second")
    assert primary == [(TEXT, b"first")] and secondary == [(TEXT, b"second")]
    seen = heads[0].lower()
    assert (
        b"authorization" not in seen
        and b"sk-ragon" not in seen
        and b"ragon-node-ticket" not in seen
    )
    assert last == {"acct-a": "P", "acct-b": "S"}


def test_a_close_code_from_the_secondary_reaches_the_client_through_the_primary(tmp_path):
    async def go():
        async with cluster(tmp_path, capacity=1) as c:
            first = await attach_at(c.nodes["P"], ACCT_A)
            await say(first[0], first[1], b"hold")
            reader, writer, _ = await attach_at(c.nodes["P"], ACCT_B)
            writer.write(frame(TEXT, b"bye", masked=True))
            await writer.drain()
            closed = await asyncio.wait_for(read_frame(reader), 5)
            first[1].close()
            writer.close()
            return closed

    opcode, payload = run(go())
    assert opcode == CLOSE and struct.unpack("!H", payload[:2])[0] == 1011


def test_the_last_node_is_kept_across_attaches(tmp_path):
    async def go():
        async with cluster(tmp_path, capacity=1) as c:
            first = await attach_at(c.nodes["P"], ACCT_A)
            await say(first[0], first[1], b"hold")
            one = await attach_at(c.nodes["P"], ACCT_B)  # to S: the primary is full
            await say(one[0], one[1], b"1")
            one[1].close()
            first[1].close()
            await asyncio.sleep(0.2)
            two = await attach_at(c.nodes["P"], ACCT_B)  # P has room again; acct-b's last node is S
            await say(two[0], two[1], b"2")
            two[1].close()
            return c.frames("P"), c.frames("S")

    primary, secondary = run(go())
    assert primary == [(TEXT, b"hold")] and secondary == [(TEXT, b"1"), (TEXT, b"2")]


def test_a_secondary_that_cannot_be_reached_is_not_chosen(tmp_path):
    async def go():
        async with cluster(tmp_path, capacity=1) as c:
            c.nodes["S"]["gate"].server.close()
            await c.nodes["S"]["gate"].server.wait_closed()
            first = await attach_at(c.nodes["P"], ACCT_A)
            await say(first[0], first[1], b"hold")
            answer = await refused_at(c.nodes["P"], ACCT_B)
            first[1].close()
            return answer

    answer = run(go())
    assert status(answer) == 503 and b"no_node" in body(answer)


def test_a_certificate_the_pinned_ca_did_not_sign_is_never_trusted(tmp_path):
    async def go():
        async with cluster(tmp_path, capacity=1) as c:
            c.write_config(capacity=1, ca_file=c.cas["P"])  # the wrong CA for S
            first = await attach_at(c.nodes["P"], ACCT_A)
            await say(first[0], first[1], b"hold")
            answer = await refused_at(c.nodes["P"], ACCT_B)
            first[1].close()
            return answer, c.frames("S")

    answer, secondary = run(go())
    # S's status call fails under the wrong CA, so S is down for the rule: nothing is forwarded.
    assert status(answer) == 503 and secondary == []


# -- T13: attach at the secondary ---------------------------------------------------------------


def test_an_attach_at_the_secondary_is_forwarded_to_the_primary_when_it_has_room(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            reader, writer, head = await attach_at(c.nodes["S"], ACCT_A)
            echoed = await say(reader, writer, b"via S")
            writer.close()
            return head, echoed, c.frames("P"), c.frames("S"), c.nodes["P"]["app"].heads

    head, echoed, primary, secondary, heads = run(go())
    assert head.startswith(b"HTTP/1.1 101 ") and echoed == (TEXT, b"via S")
    assert primary == [(TEXT, b"via S")] and secondary == []
    assert b"authorization" not in heads[0].lower() and b"ragon-node-ticket" not in heads[0].lower()


def test_an_attach_at_the_secondary_stays_when_the_primary_places_it_there(tmp_path):
    async def go():
        async with cluster(tmp_path, capacity=1) as c:
            first = await attach_at(c.nodes["P"], ACCT_A)
            await say(first[0], first[1], b"hold")  # the primary is full
            reader, writer, head = await attach_at(c.nodes["S"], ACCT_B)
            echoed = await say(reader, writer, b"stay")
            writer.close()
            first[1].close()
            return head, echoed, c.frames("P"), c.frames("S")

    head, echoed, primary, secondary = run(go())
    assert head.startswith(b"HTTP/1.1 101 ") and echoed == (TEXT, b"stay")
    assert primary == [(TEXT, b"hold")] and secondary == [(TEXT, b"stay")]


def test_an_attach_at_the_secondary_whose_last_node_is_the_primary_goes_to_the_primary(tmp_path):

    async def go():
        async with cluster(tmp_path, capacity=1) as c:
            first = await attach_at(c.nodes["P"], ACCT_A)
            await say(first[0], first[1], b"hold")
            # The asker is S, but acct-b's last node is P: the primary places him on itself.
            (c.nodes["P"]["state"] / mgp.LAST_FILE).write_text(json.dumps({"acct-b": "P"}))
            c.nodes["P"]["gate"].placement.last = None
            reader, writer, head = await attach_at(c.nodes["S"], ACCT_B)
            echoed = await say(reader, writer, b"relay")
            writer.close()
            first[1].close()
            return head, echoed, c.frames("P")

    head, echoed, primary = run(go())
    assert head.startswith(b"HTTP/1.1 101 ") and echoed == (TEXT, b"relay")
    assert primary == [(TEXT, b"hold"), (TEXT, b"relay")]


def test_the_primary_hands_a_ticketed_attach_on_to_the_secondary_the_ticket_names(tmp_path):
    """The relay: a secondary that cannot reach another node itself asks the primary to."""

    async def go():
        async with cluster(tmp_path) as c:
            placement = c.nodes["P"]["gate"].placement
            token = placement.issue(KEY, {"aud": "P", "sub": "acct-c", "iss": "S", "to": "S"})
            reader, writer, head = await attach_at(c.nodes["P"], None, ticket_header(token))
            echoed = await say(reader, writer, b"handed on")
            writer.close()
            again = await refused_at(c.nodes["P"], None, ticket_header(token))
            return head, echoed, again, c.frames("P"), c.frames("S"), c.nodes["S"]["app"].heads

    head, echoed, again, primary, secondary, heads = run(go())
    assert head.startswith(b"HTTP/1.1 101 ") and echoed == (TEXT, b"handed on")
    assert primary == [] and secondary == [(TEXT, b"handed on")]
    assert status(again) == 401
    assert b"authorization" not in heads[0].lower() and b"ragon-node-ticket" not in heads[0].lower()


def test_a_ticket_that_names_a_node_the_primary_does_not_know_is_refused(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            token = c.nodes["P"]["gate"].placement.issue(
                KEY, {"aud": "P", "sub": "acct-c", "iss": "S", "to": "Z"}
            )
            return await refused_at(c.nodes["P"], None, ticket_header(token)), c.frames("S")

    answer, secondary = run(go())
    assert status(answer) == 502 and secondary == []


# -- T13: the primary is down --------------------------------------------------------------------


def test_the_primary_down_with_a_cached_bearer_the_secondary_serves_the_attach_itself(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            warm = await attach_at(c.nodes["S"], ACCT_A)  # the live check is cached now
            await say(warm[0], warm[1], b"warm")
            warm[1].close()
            c.accounts.down = True
            c.nodes["P"]["gate"].server.close()
            await c.nodes["P"]["gate"].server.wait_closed()
            reader, writer, head = await attach_at(c.nodes["S"], ACCT_A)
            echoed = await say(reader, writer, b"alone")
            writer.close()
            return head, echoed, c.frames("S")

    head, echoed, secondary = run(go())
    assert head.startswith(b"HTTP/1.1 101 ") and echoed == (TEXT, b"alone")
    assert secondary == [(TEXT, b"alone")]


def test_the_primary_down_with_nothing_cached_is_401_authentication_server_unreachable(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            c.accounts.down = True
            c.nodes["P"]["gate"].server.close()
            await c.nodes["P"]["gate"].server.wait_closed()
            answer = await refused_at(c.nodes["S"], ACCT_A)
            return answer, c.frames("S")

    answer, secondary = run(go())
    assert status(answer) == 401 and b"authentication server unreachable" in body(answer)
    assert secondary == []


def test_a_primary_that_answers_a_refusal_is_not_a_primary_that_is_down(tmp_path):
    async def go():
        async with cluster(tmp_path, capacity=1) as c:
            c.nodes["P"]["gate"].placement.reports["S"] = (time.time() + 1e6, None)  # S looks down
            c.nodes["P"]["gate"].placement.sessions = 5  # and the primary is full
            answer = await refused_at(c.nodes["S"], ACCT_A)
            return answer, c.frames("S")

    answer, secondary = run(go())
    assert status(answer) == 503 and b"placement_refused" in body(answer)
    assert secondary == []  # refused, not served here


# -- tickets at the front door --------------------------------------------------------------------


def ticket_header(token):
    return b"Ragon-Node-Ticket: " + token.encode() + b"\r\n"


def test_a_valid_ticket_attaches_without_a_bearer_and_works_once(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            token = mint(aud="S")
            reader, writer, head = await attach_at(c.nodes["S"], None, ticket_header(token))
            echoed = await say(reader, writer, b"ticketed")
            writer.close()
            again = await refused_at(c.nodes["S"], None, ticket_header(token))
            return head, echoed, again, c.frames("S")

    head, echoed, again, secondary = run(go())
    assert head.startswith(b"HTTP/1.1 101 ") and echoed == (TEXT, b"ticketed")
    assert status(again) == 401
    assert secondary == [(TEXT, b"ticketed")]


@pytest.mark.parametrize(
    "case",
    ["forged", "expired", "wrong_audience", "garbage", "valid_bearer_bad_ticket", "empty"],
)
def test_a_ticket_that_is_not_valid_is_refused_with_no_fallback_to_the_bearer(tmp_path, case):
    now = time.time()
    tokens = {
        "forged": mint(key=OTHER_KEY, aud="S"),
        "expired": mint(aud="S", now=now - 100),
        "wrong_audience": mint(aud="P"),
        "garbage": "not-a-ticket",
        "valid_bearer_bad_ticket": mint(key=OTHER_KEY, aud="S"),
        "empty": "",
    }

    async def go():
        async with cluster(tmp_path) as c:
            bearer = ACCT_A if case == "valid_bearer_bad_ticket" else None
            answer = await refused_at(c.nodes["S"], bearer, ticket_header(tokens[case]))
            return answer, c.frames("S"), c.frames("P")

    answer, secondary, primary = run(go())
    assert status(answer) == 401 and secondary == [] and primary == []
    assert not tokens[case] or tokens[case].encode() not in answer


def test_a_ticket_is_refused_on_a_node_with_no_placement_and_with_an_origin_header(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            origin = await refused_at(
                c.nodes["S"], None, ticket_header(mint(aud="S")) + b"Origin: https://evil\r\n"
            )
            (c.nodes["S"]["state"] / mgp.PLACEMENT_FILE).unlink()
            bare = await refused_at(c.nodes["S"], None, ticket_header(mint(aud="S")))
            return origin, bare, c.frames("S")

    origin, bare, secondary = run(go())
    assert status(origin) == 403 and status(bare) == 401 and secondary == []


def test_the_ticket_never_reaches_the_log(tmp_path, quiet):
    token = mint(aud="S")

    async def go():
        async with cluster(tmp_path) as c:
            await refused_at(c.nodes["S"], None, ticket_header(token + "x"))
            _, writer, _ = await attach_at(c.nodes["S"], None, ticket_header(token))
            writer.close()

    run(go())
    assert quiet and not any(token in line or "ragon-node-ticket" in line.lower() for line in quiet)


def test_without_a_placement_file_every_attach_is_served_here_as_before(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            (c.nodes["P"]["state"] / mgp.PLACEMENT_FILE).unlink()
            (c.nodes["S"]["state"] / mgp.PLACEMENT_FILE).unlink()
            one = await attach_at(c.nodes["P"], ACCT_A)
            await say(one[0], one[1], b"p")
            two = await attach_at(c.nodes["S"], ACCT_A)
            await say(two[0], two[1], b"s")
            return c.frames("P"), c.frames("S")

    assert run(go()) == ([(TEXT, b"p")], [(TEXT, b"s")])


# -- the place and status routes ---------------------------------------------------------------------


async def node_call(c, to, method, path, doc=None, bearer=None, **how):
    key, caller, stamp = how.get("key", KEY), how.get("caller", "S"), how.get("stamp")
    sign = how.get("sign", True)
    node = c.nodes[to]
    data = json.dumps(doc).encode() if doc is not None else b""
    lines = [f"{method} {path} HTTP/1.1", "Host: localhost"]
    if sign:
        headers = mgp.NodeCall.headers(key, caller, method, path, data, stamp or time.time())
        lines += [f"{n}: {v}" for n, v in headers]
    if bearer:
        lines.append(f"Authorization: Bearer {bearer}")
    lines += [f"Content-Length: {len(data)}", "Connection: close"]
    target = mgp.Target(to, "127.0.0.1", node["port"], c.cas[to], "localhost")
    reader, writer = await asyncio.open_connection(
        "127.0.0.1", node["port"], ssl=target.context(), server_hostname="localhost"
    )
    writer.write(("\r\n".join(lines) + "\r\n\r\n").encode() + data)
    await writer.drain()
    answer = await asyncio.wait_for(reader.read(), 5)
    writer.close()
    return answer


def test_the_place_call_names_a_node_from_the_registry_and_a_ticket_for_the_asker(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            hint = {"hint": {"node": "evil", "host": "10.0.0.9", "port": 1}, "account": "acct-a"}
            return await node_call(c, "P", "POST", mgp.PLACE_PATH, hint, ACCT_A)

    answer = run(go())
    document = json.loads(body(answer))
    assert status(answer) == 200 and document["node"] == "P"
    claims = mgp.Ticket.claims_of(document["ticket"])
    assert claims["aud"] == "P" and claims["iss"] == "S" and claims["sub"] == "acct-a"
    assert "host" not in document and "evil" not in json.dumps(document)


@pytest.mark.parametrize(
    "case", ["unsigned", "wrong_key", "stale", "unknown_caller", "no_bearer", "bad_bearer"]
)
def test_the_place_call_is_refused_without_a_node_signature_and_a_valid_bearer(tmp_path, case):
    async def go():
        async with cluster(tmp_path) as c:
            args = {"doc": {"hint": {}}, "bearer": ACCT_A}
            if case == "unsigned":
                args["sign"] = False
            elif case == "wrong_key":
                args["key"] = OTHER_KEY
            elif case == "stale":
                args["stamp"] = time.time() - 120
            elif case == "unknown_caller":
                args["caller"] = "Z"
            elif case == "no_bearer":
                args["bearer"] = None
            else:
                args["bearer"] = "sk-ragon-nobody"
            return await node_call(c, "P", "POST", mgp.PLACE_PATH, **args)

    answer = run(go())
    assert status(answer) == 401
    assert b"ticket" not in body(answer)


def test_the_place_call_refuses_an_account_that_is_not_the_bearers_and_an_oversized_body(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            other = await node_call(c, "P", "POST", mgp.PLACE_PATH, {"account": "acct-b"}, ACCT_A)
            big = await node_call(
                c, "P", "POST", mgp.PLACE_PATH, {"hint": {"x": "y" * 9000}}, ACCT_A
            )
            nothing = await node_call(
                c, "P", "POST", mgp.PLACE_PATH, {"hint": {"model": "zzz"}, "x": 1}, ACCT_A
            )
            return other, big, nothing

    other, big, nothing = run(go())
    assert status(other) == 403 and status(big) == 401 and status(nothing) == 200


def test_the_place_call_is_served_on_a_primary_only_and_status_only_to_a_signed_primary(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            on_secondary = await node_call(c, "S", "POST", mgp.PLACE_PATH, {"hint": {}}, ACCT_A)
            wrong_method = await node_call(c, "P", "GET", mgp.PLACE_PATH)
            unsigned = await node_call(c, "S", "GET", mgp.STATUS_PATH, sign=False)
            as_stranger = await node_call(c, "S", "GET", mgp.STATUS_PATH, caller="Z")
            signed = await node_call(c, "S", "GET", mgp.STATUS_PATH, caller="P")
            return on_secondary, wrong_method, unsigned, as_stranger, signed

    on_secondary, wrong_method, unsigned, as_stranger, signed = run(go())
    assert status(on_secondary) == 404 and status(wrong_method) == 405
    assert status(unsigned) == 401 and status(as_stranger) == 401
    assert status(signed) == 200 and json.loads(body(signed))["capacity"] == 12


def test_a_node_call_over_plain_http_from_another_machine_is_refused(tmp_path, monkeypatch):
    async def go():
        async with cluster(tmp_path) as c:
            monkeypatch.setattr(
                ModelGateService, "is_loopback", classmethod(lambda cls, peer: False)
            )
            reader, writer = await asyncio.open_connection("127.0.0.1", c.nodes["S"]["port"])
            headers = mgp.NodeCall.headers(KEY, "P", "GET", mgp.STATUS_PATH, b"", time.time())
            lines = [f"GET {mgp.STATUS_PATH} HTTP/1.1", "Host: x"]
            lines += [f"{n}: {v}" for n, v in headers] + ["Connection: close"]
            writer.write(("\r\n".join(lines) + "\r\n\r\n").encode())
            await writer.drain()
            return await asyncio.wait_for(reader.read(), 5)

    assert status(run(go())) in (401, 403)


def test_a_primary_whose_certificate_does_not_verify_is_a_refusal_not_a_node_that_is_down(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            path = c.nodes["S"]["state"] / mgp.PLACEMENT_FILE
            record = json.loads(path.read_text())
            record["primary"]["ca_file"] = c.cas["S"]  # not the CA that signed the primary
            path.write_text(json.dumps(record))
            answer = await refused_at(c.nodes["S"], ACCT_A)
            return answer, c.frames("S"), c.frames("P")

    answer, secondary, primary = run(go())
    assert status(answer) == 502 and secondary == [] and primary == []


def test_a_node_call_answer_that_arrives_in_pieces_is_read_whole(tmp_path):
    """A status answer written head first and body later must not read as a node that is down."""
    from dreamference.vllm_server.model_gate_tls import ModelGateTls as Tls

    folder = Tls.ensure(tmp_path / "tls", ["localhost"])

    async def go():
        async def one(reader, writer):
            await reader.readuntil(b"\r\n\r\n")
            payload = json.dumps({"sessions": 2, "capacity": 4}).encode()
            writer.write(f"HTTP/1.1 200 OK\r\nContent-Length: {len(payload)}\r\n\r\n".encode())
            await writer.drain()
            await asyncio.sleep(0.2)
            writer.write(payload[:5])
            await writer.drain()
            await asyncio.sleep(0.2)
            writer.write(payload[5:])
            await writer.drain()
            writer.close()

        context = Tls.server_context(str(folder))
        server = await asyncio.start_server(one, "127.0.0.1", 0, ssl=context)
        port = server.sockets[0].getsockname()[1]
        target = mgp.Target("S", "127.0.0.1", port, str(folder / "ca.pem"), "localhost")
        placement = mgp.GatePlacement(str(tmp_path))
        try:
            return await placement.call(target, "GET", mgp.STATUS_PATH, b"", (KEY, "P"), None)
        finally:
            server.close()

    assert run(go()) == (200, {"sessions": 2, "capacity": 4})


def test_a_place_call_carries_no_client_headers_so_the_header_match_passes():
    from dreamference.vllm_server.model_gate_auth import ModelGateAuth

    claims = {"https://api.openai.com/auth": {"chatgpt_account_id": "a"}}
    assert ModelGateAuth.headers_match(claims, [(b"ragon-node", b"S")])
    assert not ModelGateAuth.headers_match(claims, [(b"chatgpt-account-id", b"other")])


def forge(key, claims):
    """What a secondary can do with its own key: a valid MAC over any payload it likes."""
    body = mgp.b64(json.dumps(claims, sort_keys=True).encode())
    import hashlib
    import hmac

    mac = hmac.new(mgp.derive(key, mgp.TICKET_KEY_LABEL), body.encode(), hashlib.sha256).hexdigest()
    return f"{body}.{mac}"


@pytest.mark.parametrize(
    "change", [{"sub": "acct-b"}, {"to": "C"}, {"to": None}, {"exp_more": 600}]
)
def test_a_secondary_cannot_rebind_a_nonce_the_primary_issued_to_another_account_or_node(
    tmp_path, change
):
    placement = mgp.GatePlacement(str(tmp_path))
    target = mgp.Target("S", "127.0.0.1", 1, "ca", "localhost")
    peers = {
        "S": mgp.Peer(target, KEY),
        "C": mgp.Peer(mgp.Target("C", "h", 2, "ca", "h"), OTHER_KEY),
    }
    config = mgp.Config("P", mgp.PRIMARY, peers=peers)
    real = placement.issue(KEY, {"aud": "P", "sub": "acct-a", "iss": "S", "to": "S"})
    claims = mgp.Ticket.claims_of(real)
    assert claims is not None
    extra = change.pop("exp_more", 0)
    claims.update(change)
    claims["exp"] += extra
    forged = forge(KEY, claims)
    assert placement.verify_ticket(config, forged) is None
    # The nonce is not burned by the forgery: the genuine ticket still works, once.
    assert placement.verify_ticket(config, real) == ("acct-a", "S")


@pytest.mark.parametrize(
    "content", ["{not json", "[]", '{"node_id": "S", "role": "secondary"}', ""]
)
def test_a_placement_file_that_is_there_but_unusable_refuses_every_attach(tmp_path, content):
    async def go():
        async with cluster(tmp_path) as c:
            (c.nodes["S"]["state"] / mgp.PLACEMENT_FILE).write_text(content)
            bearer = await refused_at(c.nodes["S"], ACCT_A)
            ticketed = await refused_at(c.nodes["S"], None, ticket_header(mint(aud="S")))
            return bearer, ticketed, c.frames("S")

    bearer, ticketed, secondary = run(go())
    assert status(bearer) == 503 and b"no_placement" in body(bearer)
    assert status(ticketed) == 503 and secondary == []


# -- review of #310: the ledger is validated whole, synced, and a ticket is spent only when durable --


def primary_config():
    peer = mgp.Peer(mgp.Target("S", "127.0.0.1", 2, "ca", "localhost"), KEY)
    return mgp.Config("P", mgp.PRIMARY, key=b"", peers={"S": peer})


@pytest.mark.parametrize(
    "text",
    [
        '{"a": "soon", "n": 9999999999}',  # a damaged expiry next to a live one
        '{"a": NaN, "n": 9999999999}',  # not finite
        '{"a": Infinity}',
        '{"a": true, "n": 9999999999}',
        '{"a": null}',
        '{"a": 1, "n": [9999999999]}',
        '{"a": ' + "9" * 400 + "}",  # an integer outside float range
        '{"a": 9999999999, "a": 1}',  # a repeated nonce key would lose a record
    ],
)
def test_a_ledger_with_any_damaged_entry_refuses_every_ticket_across_a_restart(tmp_path, text):
    (tmp_path / mgp.USED_FILE).write_text(text)
    reborn = mgp.GatePlacement(str(tmp_path))
    assert reborn.ledger_bad
    assert reborn.verify_ticket(secondary_config(tmp_path), mint()) is None


def test_a_ledger_beyond_the_json_decoders_nesting_limit_refuses_tickets(tmp_path, monkeypatch):
    ledger = '{"entry": [[]]}'
    (tmp_path / mgp.USED_FILE).write_text(ledger)
    loads = json.loads

    def limited_decoder(text, **kwargs):
        if text == ledger:
            raise RecursionError("decoder nesting limit")
        return loads(text, **kwargs)

    monkeypatch.setattr(json, "loads", limited_decoder)
    placement = mgp.GatePlacement(str(tmp_path))
    assert placement.ledger_bad
    assert placement.verify_ticket(secondary_config(tmp_path), mint()) is None


def test_a_ledger_with_more_live_entries_than_the_table_holds_is_refused(tmp_path):
    future = time.time() + 600
    full = {f"n{i}": future for i in range(mgp.TABLE_LIMIT + 1)}
    (tmp_path / mgp.USED_FILE).write_text(json.dumps(full))
    assert mgp.GatePlacement(str(tmp_path)).ledger_bad
    ok = {f"n{i}": future for i in range(mgp.TABLE_LIMIT)}
    (tmp_path / mgp.USED_FILE).write_text(json.dumps(ok))
    assert not mgp.GatePlacement(str(tmp_path)).ledger_bad


def test_expired_entries_are_dropped_only_after_the_whole_ledger_validated(tmp_path):
    now = time.time()
    (tmp_path / mgp.USED_FILE).write_text(json.dumps({"old": now - 5, "live": now + 60}))
    assert mgp.GatePlacement(str(tmp_path)).used == {"live": now + 60}


@pytest.mark.skipif(os.name != "posix", reason="POSIX persists a rename by syncing its directory")
def test_the_ledger_folder_is_synced_after_the_rename(tmp_path, monkeypatch):
    target = tmp_path / mgp.USED_FILE
    events = []
    real_fsync = os.fsync

    def fsync(fd):
        if stat.S_ISDIR(os.fstat(fd).st_mode):
            assert os.path.samestat(os.fstat(fd), tmp_path.stat())
            assert target.is_file()
            events.append("directory")
        else:
            assert not target.exists()
            events.append("file")
        real_fsync(fd)

    monkeypatch.setattr(os, "fsync", fsync)
    placement = mgp.GatePlacement(str(tmp_path))
    assert placement.verify_ticket(secondary_config(tmp_path), mint()) == ("acct-a", None)
    assert events == ["file", "directory"]


@pytest.mark.parametrize("role", ["primary", "secondary"])
def test_an_indeterminate_replacement_refuses_and_keeps_the_ticket_spent(
    tmp_path, monkeypatch, role
):
    placement = mgp.GatePlacement(str(tmp_path))
    if role == "primary":
        config = primary_config()
        token = placement.issue(KEY, {"aud": "P", "sub": "acct-c", "iss": "S", "to": "S"})
    else:
        config = secondary_config(tmp_path)
        token = mint()

    def indeterminate(staging, target):
        staging.replace(target)
        return mgp.REPLACE_UNKNOWN

    with monkeypatch.context() as patch:
        patch.setattr(mgp, "replace_durably", indeterminate)
        assert placement.verify_ticket(config, token) is None
    assert placement.issued == {}
    assert placement.verify_ticket(config, token) is None
    assert mgp.GatePlacement(str(tmp_path)).verify_ticket(config, token) is None


def test_a_transient_write_failure_leaves_the_primary_issued_ticket_for_a_retry(
    tmp_path, monkeypatch
):
    placement = mgp.GatePlacement(str(tmp_path))
    config = primary_config()
    token = placement.issue(KEY, {"aud": "P", "sub": "acct-c", "iss": "S", "to": "S"})
    real_fsync = os.fsync
    monkeypatch.setattr(os, "fsync", lambda fd: (_ for _ in ()).throw(OSError("disk full")))
    assert placement.verify_ticket(config, token) is None
    assert len(placement.issued) == 1  # not consumed by the failed write
    monkeypatch.setattr(os, "fsync", real_fsync)
    assert placement.verify_ticket(config, token) == ("acct-c", "S")
    assert placement.issued == {}
    assert placement.verify_ticket(config, token) is None  # and only once


def test_windows_replaces_with_write_through_and_never_opens_the_folder(tmp_path, monkeypatch):
    calls = []

    class Kernel:
        @staticmethod
        def MoveFileExW(src, dst, flags):  # noqa: N802
            calls.append(flags)
            pathlib.Path(src).replace(dst)
            return 1

    fake = types.SimpleNamespace(windll=types.SimpleNamespace(kernel32=Kernel))
    monkeypatch.setitem(sys.modules, "ctypes", fake)
    monkeypatch.setattr(mgp, "on_windows", lambda: True)

    real_open = os.open

    def files_only(path, *args, **kwargs):
        assert path != tmp_path, "a folder handle is a POSIX-only path"
        return real_open(path, *args, **kwargs)

    monkeypatch.setattr(os, "open", files_only)
    placement = mgp.GatePlacement(str(tmp_path))
    assert placement.verify_ticket(secondary_config(tmp_path), mint()) == ("acct-a", None)
    assert calls == [0x1 | 0x8]


def test_windows_refuses_when_the_write_through_rename_fails(tmp_path, monkeypatch):
    class Kernel:
        @staticmethod
        def MoveFileExW(src, dst, flags):  # noqa: N802
            return 0

    fake = types.SimpleNamespace(windll=types.SimpleNamespace(kernel32=Kernel))
    monkeypatch.setitem(sys.modules, "ctypes", fake)
    monkeypatch.setattr(mgp, "on_windows", lambda: True)
    placement = mgp.GatePlacement(str(tmp_path))
    assert placement.verify_ticket(secondary_config(tmp_path), mint()) is None
    assert not (tmp_path / mgp.USED_FILE).exists()


def test_windows_without_the_win_api_fails_closed(tmp_path, monkeypatch):
    monkeypatch.setitem(sys.modules, "ctypes", types.SimpleNamespace())
    monkeypatch.setattr(mgp, "on_windows", lambda: True)
    assert mgp.replace_durably(tmp_path / "a", tmp_path / "b") == mgp.REPLACE_FAILED


@pytest.mark.skipif(os.name != "posix", reason="directory fsync requires a POSIX host")
def test_posix_reports_unknown_when_only_the_folder_sync_fails(tmp_path, monkeypatch):
    src, dst = tmp_path / "a", tmp_path / "b"
    src.write_text("x")
    monkeypatch.setattr(os, "fsync", lambda fd: (_ for _ in ()).throw(OSError("io")))
    assert mgp.replace_durably(src, dst) == mgp.REPLACE_UNKNOWN
    assert dst.exists()


@pytest.mark.parametrize("kind", ["regular", "symlink"])
def test_a_stale_staging_entry_is_removed_before_a_private_ledger_is_created(tmp_path, kind):
    ledger = tmp_path / mgp.USED_FILE
    stale = ledger.with_name(f".{ledger.name}.{os.getpid()}.tmp")
    sentinel = tmp_path / "sentinel"
    sentinel.write_bytes(b"preserve")
    if kind == "regular":
        stale.write_bytes(b"stale")
    else:
        try:
            stale.symlink_to(sentinel)
        except OSError:
            pytest.skip("symlink creation unavailable")

    placement = mgp.GatePlacement(str(tmp_path))
    token = mint()
    config = secondary_config(tmp_path)
    assert placement.verify_ticket(config, token) == ("acct-a", None)
    assert sentinel.read_bytes() == b"preserve"
    assert not os.path.lexists(stale)
    assert stat.S_ISREG(ledger.lstat().st_mode)
    if os.name == "posix":
        assert ledger.stat().st_mode & 0o077 == 0
    assert mgp.GatePlacement(str(tmp_path)).verify_ticket(config, token) is None


def test_a_staging_create_collision_refuses_the_ticket_and_preserves_both_files(
    tmp_path, monkeypatch
):
    ledger = tmp_path / mgp.USED_FILE
    ledger.write_bytes(b"{}")
    placement = mgp.GatePlacement(str(tmp_path))
    collisions = []

    def collision(path, flags, mode):
        required = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0)
        assert flags & required == required
        assert mode == 0o600
        path.write_bytes(b"occupied")
        collisions.append(path)
        raise FileExistsError

    monkeypatch.setattr(os, "open", collision)
    assert placement.verify_ticket(secondary_config(tmp_path), mint()) is None
    assert placement.used == {}
    assert ledger.read_bytes() == b"{}"
    assert len(collisions) == 1 and collisions[0].read_bytes() == b"occupied"


@pytest.mark.parametrize("extra_byte", [False, True])
def test_ledger_reads_one_byte_past_the_limit_and_refuses_overflow(
    tmp_path, monkeypatch, extra_byte
):
    limit = 128
    monkeypatch.setattr(mgp, "LEDGER_BYTE_LIMIT", limit)
    ledger = tmp_path / mgp.USED_FILE
    ledger.write_bytes(b"{}".ljust(limit + extra_byte))
    real_open = pathlib.Path.open
    reads = []

    def bounded_open(path, mode):
        handle = real_open(path, mode)
        raw_read = handle.read

        def read(size=-1):
            reads.append(size)
            assert mode == "rb" and 0 < size <= limit + 1
            return raw_read(size)

        handle.read = read
        return handle

    monkeypatch.setattr(pathlib.Path, "open", bounded_open)
    placement = mgp.GatePlacement(str(tmp_path))
    assert reads == [limit + 1]
    assert placement.ledger_bad is extra_byte
    if extra_byte:
        assert placement.verify_ticket(secondary_config(tmp_path), mint()) is None
        assert placement.used == {}


def test_a_spend_cannot_write_a_ledger_too_large_to_reload(tmp_path, monkeypatch):
    monkeypatch.setattr(mgp, "LEDGER_BYTE_LIMIT", 2)
    ledger = tmp_path / mgp.USED_FILE
    ledger.write_bytes(b"{}")
    placement = mgp.GatePlacement(str(tmp_path))
    assert placement.verify_ticket(secondary_config(tmp_path), mint()) is None
    assert placement.used == {} and ledger.read_bytes() == b"{}"
