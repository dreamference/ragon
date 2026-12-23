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
import shutil
import socket
import struct
import tempfile
import time
from pathlib import Path

import pytest
from test_model_gate_control import Host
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
from dreamference.vllm_server import model_gate_relay as relay
from dreamference.vllm_server.model_gate_service import ModelGateService
from dreamference.vllm_server.model_gate_tls import ModelGateTls

ALICE, BOB = "sk-ragon-alice", "sk-ragon-bob"
USERS = {ALICE: "alice", BOB: "bob"}
KEY = bytes(range(32))
KEY_HEX = KEY.hex()
OTHER_KEY = bytes(range(1, 33))


def view(node_id, **kw):
    base = {"primary": False, "up": True, "room": True, "load": 0.0, "models": None}
    return mgp.View(node_id, **{**base, **kw})


def pick(last, nodes, model=None):
    chosen = mgp.Rule.choose(last, nodes, model)
    return None if chosen is None else (chosen[0].node_id, chosen[1])


# -- the rule (owner ruling S22: the last node used, else the least loaded) ----------------------


def test_the_last_node_wins_when_it_can_take_the_session():
    nodes = [view("P", primary=True), view("S1"), view("S2", load=0.9)]
    assert pick("S2", nodes) == ("S2", mgp.LAST)


def test_the_primary_is_not_preferred_the_least_loaded_node_is():
    nodes = [view("P", primary=True, load=0.5), view("S1", load=0.25), view("S2", load=0.75)]
    assert pick(None, nodes) == ("S1", mgp.LEAST_LOADED)
    # A last node that is down falls to the least loaded, the primary only by load.
    nodes = [view("P", primary=True, load=0.5), view("S1", up=False), view("S2", load=0.1)]
    assert pick("S1", nodes) == ("S2", mgp.LEAST_LOADED)


def test_a_full_node_is_never_the_least_loaded_pick_but_a_full_last_node_still_wins():
    nodes = [
        view("P", primary=True, room=False, load=1.0),
        view("S1", room=False, load=1.0),
        view("S2", load=0.8),
        view("S3", load=0.1, up=False),
    ]
    assert pick(None, nodes) == ("S2", mgp.LEAST_LOADED)
    assert pick("S1", nodes) == ("S1", mgp.LAST)  # the account's threads are there
    assert mgp.Rule.choose(None, [view("P", primary=True, room=False)]) is None


def test_a_node_must_serve_the_model_and_no_node_means_none():
    nodes = [
        view("P", primary=True, models=["a"], load=0.5),
        view("S1", models=["b"]),
        view("S2", models=["a", "c"], load=0.9),
    ]
    assert pick(None, nodes, "a") == ("P", mgp.LEAST_LOADED)
    assert mgp.Rule.choose(None, nodes, "zzz") is None
    # A last node that does not serve the model is passed over.
    assert pick("S1", nodes, "a") == ("P", mgp.LEAST_LOADED)
    assert mgp.Rule.choose(None, [view("P", primary=True, up=False)]) is None


def test_a_node_that_does_not_admit_sessions_is_passed_over_also_as_the_last_node():
    nodes = [view("P", primary=True, load=0.5), view("S1", admitting=False), view("S2", load=0.9)]
    assert pick("S1", nodes) == ("P", mgp.LEAST_LOADED)


def test_when_no_node_admits_the_same_order_runs_and_the_reason_says_busy():
    nodes = [view("P", primary=True, admitting=False), view("S1", admitting=False, load=0.5)]
    assert pick("S1", nodes) == ("S1", mgp.LAST + mgp.BUSY)
    assert pick(None, nodes) == ("P", mgp.LEAST_LOADED + mgp.BUSY)


def test_a_node_below_the_memory_floor_sorts_after_one_above_it_and_unknown_is_not_tight():
    floor = mgp.MEMORY_FLOOR_MB
    nodes = [
        view("A", memory_mb=floor - 1),
        view("B", memory_mb=floor, load=0.5),
        view("C", memory_mb=None, load=0.75),
    ]
    assert pick(None, nodes) == ("B", mgp.LEAST_LOADED)
    # Above the floor, memory does not order nodes: load and then the id do.
    nodes = [view("A", memory_mb=floor * 9, load=0.5), view("B", memory_mb=floor, load=0.25)]
    assert pick(None, nodes) == ("B", mgp.LEAST_LOADED)
    nodes = [view("B", memory_mb=floor * 9), view("A", memory_mb=None)]
    assert pick(None, nodes) == ("A", mgp.LEAST_LOADED)


def test_a_status_report_carries_admitting_and_memory_and_an_older_one_admits_with_unknown_memory():
    read = mgp.GatePlacement.read_report
    old = read({"sessions": 1, "capacity": 4})
    assert old["admitting"] is True and old["memory_available_mb"] is None
    new = read({"sessions": 1, "capacity": 4, "admitting": False, "memory_available_mb": 8000})
    assert new["admitting"] is False and new["memory_available_mb"] == 8000
    assert old["model_up"] is True and new["model_up"] is True
    assert read({"sessions": 0, "capacity": 1, "model_up": False})["model_up"] is False
    for memory in (-1, True, "8000", 1.5):
        report = read({"sessions": 0, "capacity": 1, "memory_available_mb": memory})
        assert report["memory_available_mb"] is None


def test_free_memory_is_read_from_meminfo_and_is_unknown_where_it_cannot_be(tmp_path):
    meminfo = tmp_path / "meminfo"
    meminfo.write_text("MemTotal:  131072000 kB\nMemAvailable:   8388608 kB\n")
    assert mgp.GatePlacement.memory_available_mb(str(meminfo)) == 8192
    meminfo.write_text("MemTotal:  131072000 kB\n")
    assert mgp.GatePlacement.memory_available_mb(str(meminfo)) is None
    assert mgp.GatePlacement.memory_available_mb(str(tmp_path / "absent")) is None


def test_the_status_document_says_whether_the_node_admits_sessions(tmp_path):
    config = mgp.Config("S", mgp.SECONDARY, capacity=3)
    held = {"open": True}
    placement = mgp.GatePlacement(str(tmp_path), admitting=lambda: held["open"])
    assert placement.status_document(config)["admitting"] is True
    held["open"] = False
    assert placement.status_document(config)["admitting"] is False
    held["open"] = True
    (tmp_path / mgp.MAINTENANCE_FILE).write_text(json.dumps({"active": True}))
    assert placement.status_document(config)["admitting"] is False


def test_the_status_document_says_whether_the_model_is_up_and_a_down_model_does_not_admit(tmp_path):
    config = mgp.Config("S", mgp.SECONDARY, capacity=3)
    placement = mgp.GatePlacement(str(tmp_path))
    assert placement.status_document(config)["model_up"] is True
    down = placement.status_document(config, model_up=False)
    assert down["model_up"] is False and down["admitting"] is False


def test_the_model_probe_counts_a_silent_engine_as_down_and_a_broken_probe_as_up(
    tmp_path, monkeypatch
):
    monkeypatch.setattr(mgp, "MODEL_PROBE_TIMEOUT_S", 0.05)
    config = mgp.Config("S", mgp.SECONDARY)

    async def up():
        return True

    async def down():
        return False

    async def silent():
        await asyncio.sleep(5)
        return True

    async def broken():
        raise RuntimeError("probe bug")

    def status(probe):
        placement = mgp.GatePlacement(str(tmp_path), model_up=probe)
        return asyncio.run(placement.status_now(config))

    assert status(None)["model_up"] is True
    assert status(up)["model_up"] is True
    assert status(down)["model_up"] is False and status(down)["admitting"] is False
    assert status(silent)["model_up"] is False
    assert status(broken)["model_up"] is True


def test_the_gate_counts_its_model_up_only_while_its_engine_lists_one(tmp_path):
    service = ModelGateService(("127.0.0.1", 0), ("127.0.0.1", 9), str(tmp_path))
    assert asyncio.run(service.placement.model_is_up()) is False  # nothing listens on port 9

    async def listed():
        return ["qwen"]

    service.served_ids = listed
    assert asyncio.run(service.placement.model_is_up()) is True


def test_a_closed_gate_does_not_admit_sessions_and_a_paused_one_does(tmp_path):
    service = ModelGateService(("127.0.0.1", 0), ("127.0.0.1", 1), str(tmp_path))
    assert service.placement.admits_now() is True
    run_record = {"run": "r", "heartbeat": time.time(), "networks": ["10.0.0.0/8"]}
    (tmp_path / "run.json").write_text(json.dumps(run_record))
    assert service.placement.admits_now() is False
    (tmp_path / "pause.json").write_text(json.dumps({"until": time.time() + 600}))
    assert service.placement.admits_now() is True


# -- the ticket ----------------------------------------------------------------------------------


def mint(key=KEY, aud="S", sub="alice", now=None, ttl=30.0, **more):
    return mgp.Ticket.mint(key, {"aud": aud, "sub": sub, **more}, now or time.time(), ttl)[0]


def test_a_ticket_is_valid_for_its_audience_and_account_only():
    now = time.time()
    token = mint(now=now)
    assert mgp.Ticket.check(KEY, token, "S", now)["sub"] == "alice"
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
    assert placement.verify_ticket(config, token) == ("alice", None)
    assert placement.verify_ticket(config, token) is None  # replayed
    assert placement.verify_ticket(config, mint(key=OTHER_KEY)) is None
    assert placement.verify_ticket(None, mint()) is None  # no placement: nothing is accepted
    # A secondary does not hand an attach on, whatever the ticket says.
    assert placement.verify_ticket(config, mint(to="Q")) is None


def test_the_primary_accepts_only_a_ticket_it_issued_for_that_secondary(tmp_path):
    placement = mgp.GatePlacement(str(tmp_path))
    target = mgp.Target("S", "127.0.0.1", 1, "ca", "localhost")
    config = mgp.Config("P", mgp.PRIMARY, peers={"S": mgp.Peer(target, KEY)})
    forged = mint(aud="P", iss="S", to="P")  # valid MAC, but the primary never issued it
    assert placement.verify_ticket(config, forged) is None
    issued = placement.issue(KEY, {"aud": "P", "sub": "alice", "iss": "S", "to": "P"})
    assert placement.verify_ticket(config, issued) == ("alice", None)
    assert placement.verify_ticket(config, issued) is None
    handed = placement.issue(KEY, {"aud": "P", "sub": "alice", "iss": "S", "to": "S"})
    assert placement.verify_ticket(config, handed) == ("alice", "S")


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
        # AF_UNIX paths are capped at 104 bytes on Darwin; per-user TMPDIR is longer.
        self.sock_dir = Path(
            tempfile.mkdtemp(prefix="mg", dir="/tmp" if Path("/tmp").is_dir() else None)
        )
        self.nodes: dict[str, dict] = {}
        self.closers: list = []
        self.cas: dict[str, str] = {}
        # Whether each node's stand-in engine lists its model (row 5: a node whose model is down
        # does not admit sessions).
        self.model_up = {"P": True, "S": True}

    def engine(self, name):
        """A stand-in engine for node `name`: its model list, empty while its model is down."""

        def answer(method, path, headers):
            if path != "/v1/models":
                return 404, {}, {}
            data = [{"id": "qwen", "object": "model"}] if self.model_up[name] else []
            return 200, {}, {"object": "list", "data": data}

        return answer

    async def start(self):
        secondary_accounts = AccountsSecondary(
            "https://primary.invalid:8000", transport=self.accounts
        )

        def primary_users(method, path, headers):
            user = USERS.get(headers.get("authorization", "").removeprefix("Bearer "))
            if user is None:
                return 401, {}, {}
            return 200, {}, {"preferred_username": user, "sub": f"id-{user}"}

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
                (state / "node.json").write_text(json.dumps({"secondary": True}), encoding="utf-8")
            accounts, accounts_port = await serve_accounts(
                lambda m, p, h, handle=handle: handle(m, p, h)
            )
            app = AppServer(self.sock_dir / f"{name}.sock")
            await app.start()
            engine, engine_port = await serve_accounts(self.engine(name))
            self.closers.append(engine.close)
            gate = ModelGateService(
                ("127.0.0.1", 0),
                ("127.0.0.1", engine_port),
                str(state),
                accounts=("127.0.0.1", accounts_port),
                tls_dir=str(gate_dir / "tls"),
                app_server_socket=str(self.sock_dir / f"{name}.sock"),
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
            # Placement alone, the router's off-switch: the router tests turn it on (set_router).
            json.dumps(
                {
                    "node_id": "P",
                    "role": "primary",
                    "capacity": capacity,
                    "peers": [peer],
                    "router": False,
                }
            )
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
            ),
            encoding="utf-8",
        )

    def frames(self, name):
        return [f for f in self.nodes[name]["app"].frames if f[0] == TEXT]

    async def stop(self):
        try:
            for close in self.closers:
                close()
            for node in self.nodes.values():
                await node["app"].stop()
        finally:
            shutil.rmtree(self.sock_dir, ignore_errors=True)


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
def fixed_memory(tmp_path_factory, monkeypatch):
    """Every gate here reads the same free memory, above the floor, not the host's."""
    meminfo = tmp_path_factory.mktemp("meminfo") / "meminfo"
    meminfo.write_text(f"MemAvailable: {64 * 1024 * 1024} kB\n")
    monkeypatch.setattr(mgp, "MEMINFO", str(meminfo))


@pytest.fixture(autouse=True)
def fresh_stamps(monkeypatch):
    """NodeCall remembers the stamps it gave out for the whole process; each test starts with none."""
    monkeypatch.setattr(mgp.NodeCall, "stamped", set())


@pytest.fixture(autouse=True)
def quiet(monkeypatch):
    lines: list[str] = []
    monkeypatch.setattr(ModelGateService, "log", classmethod(lambda cls, line: lines.append(line)))
    return lines


# -- T13: attach at the primary -----------------------------------------------------------------


def test_an_attach_at_the_primary_is_served_by_the_primary_when_it_has_room(tmp_path, quiet):
    async def go():
        async with cluster(tmp_path) as c:
            reader, writer, head = await attach_at(c.nodes["P"], ALICE)
            echoed = await say(reader, writer, b"hello")
            writer.close()
            return head, echoed, c.frames("P"), c.frames("S")

    head, echoed, primary, secondary = run(go())
    assert head.startswith(b"HTTP/1.1 101 ") and echoed == (TEXT, b"hello")
    assert primary == [(TEXT, b"hello")] and secondary == []
    # Both nodes are empty: the least loaded by id, and the log says where and why.
    assert "session placed user=alice node=P reason=least_loaded" in quiet


def test_a_primary_whose_gate_a_run_holds_closed_places_on_the_secondary(tmp_path, quiet):
    async def go():
        async with cluster(tmp_path) as c:
            run_record = {"run": "night", "heartbeat": time.time(), "networks": ["10.9.0.0/16"]}
            (c.nodes["P"]["state"] / "run.json").write_text(json.dumps(run_record))
            reader, writer, head = await attach_at(c.nodes["P"], ALICE)
            echoed = await say(reader, writer, b"to S")
            writer.close()
            return head, echoed, c.frames("P"), c.frames("S")

    head, echoed, primary, secondary = run(go())
    assert head.startswith(b"HTTP/1.1 101 ") and echoed == (TEXT, b"to S")
    assert primary == [] and secondary == [(TEXT, b"to S")]
    assert "session placed user=alice node=S reason=least_loaded" in quiet


def test_a_node_whose_model_is_down_is_not_chosen_even_as_the_last_node(tmp_path, quiet):
    async def go():
        async with cluster(tmp_path) as c:
            (c.nodes["P"]["state"] / mgp.LAST_FILE).write_text(json.dumps({"alice": "S"}))
            c.nodes["P"]["gate"].placement.last = None
            c.model_up["S"] = False
            reader, writer, head = await attach_at(c.nodes["P"], ALICE)
            echoed = await say(reader, writer, b"to P")
            writer.close()
            status = await c.nodes["S"]["gate"].placement.status_now(mgp.Config("S", mgp.SECONDARY))
            return head, echoed, c.frames("P"), c.frames("S"), status

    head, echoed, primary, secondary, status = run(go())
    assert head.startswith(b"HTTP/1.1 101 ") and echoed == (TEXT, b"to P")
    assert primary == [(TEXT, b"to P")] and secondary == []
    assert f"session placed user=alice node=P reason={mgp.LEAST_LOADED}" in quiet
    assert status["model_up"] is False and status["admitting"] is False


def test_when_no_model_is_up_the_last_node_still_takes_the_session_as_busy(tmp_path, quiet):
    async def go():
        async with cluster(tmp_path) as c:
            (c.nodes["P"]["state"] / mgp.LAST_FILE).write_text(json.dumps({"alice": "S"}))
            c.nodes["P"]["gate"].placement.last = None
            c.model_up["P"] = c.model_up["S"] = False
            reader, writer, head = await attach_at(c.nodes["P"], ALICE)
            echoed = await say(reader, writer, b"to S")
            writer.close()
            return head, echoed, c.frames("S")

    head, echoed, secondary = run(go())
    assert head.startswith(b"HTTP/1.1 101 ") and echoed == (TEXT, b"to S")
    assert secondary == [(TEXT, b"to S")]
    assert f"session placed user=alice node=S reason={mgp.LAST}{mgp.BUSY}" in quiet


def test_an_attach_at_the_secondary_logs_where_the_primary_placed_it_and_why(tmp_path, quiet):
    async def go():
        async with cluster(tmp_path) as c:
            (c.nodes["P"]["state"] / mgp.LAST_FILE).write_text(json.dumps({"alice": "S"}))
            c.nodes["P"]["gate"].placement.last = None
            reader, writer, head = await attach_at(c.nodes["S"], ALICE)
            echoed = await say(reader, writer, b"stay")
            writer.close()
            return head, echoed, c.frames("S")

    head, echoed, secondary = run(go())
    assert head.startswith(b"HTTP/1.1 101 ") and echoed == (TEXT, b"stay")
    assert secondary == [(TEXT, b"stay")]
    assert "session placed user=alice node=S reason=last via=S" in quiet  # the primary's line
    assert "session placed user=alice node=S reason=last" in quiet  # the secondary's line


def test_a_full_primary_forwards_to_the_secondary_which_gets_no_bearer(tmp_path):
    async def go():
        async with cluster(tmp_path, capacity=1) as c:
            first = await attach_at(c.nodes["P"], ALICE)  # takes the primary's one place
            await say(first[0], first[1], b"first")
            reader, writer, head = await attach_at(c.nodes["P"], BOB)
            echoed = await say(reader, writer, b"second")
            last = json.loads((c.nodes["P"]["state"] / mgp.LAST_FILE).read_text(encoding="utf-8"))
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
    assert last == {"alice": "P", "bob": "S"}


def test_a_close_code_from_the_secondary_reaches_the_client_through_the_primary(tmp_path):
    async def go():
        async with cluster(tmp_path, capacity=1) as c:
            first = await attach_at(c.nodes["P"], ALICE)
            await say(first[0], first[1], b"hold")
            reader, writer, _ = await attach_at(c.nodes["P"], BOB)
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
            first = await attach_at(c.nodes["P"], ALICE)
            await say(first[0], first[1], b"hold")
            one = await attach_at(c.nodes["P"], BOB)  # to S: the primary is full
            await say(one[0], one[1], b"1")
            one[1].close()
            first[1].close()
            await asyncio.sleep(0.2)
            two = await attach_at(c.nodes["P"], BOB)  # P has room again; bob's last node is S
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
            first = await attach_at(c.nodes["P"], ALICE)
            await say(first[0], first[1], b"hold")
            answer = await refused_at(c.nodes["P"], BOB)
            first[1].close()
            return answer

    answer = run(go())
    assert status(answer) == 503 and b"no_node" in body(answer)


def test_a_certificate_the_pinned_ca_did_not_sign_is_never_trusted(tmp_path):
    async def go():
        async with cluster(tmp_path, capacity=1) as c:
            c.write_config(capacity=1, ca_file=c.cas["P"])  # the wrong CA for S
            first = await attach_at(c.nodes["P"], ALICE)
            await say(first[0], first[1], b"hold")
            answer = await refused_at(c.nodes["P"], BOB)
            first[1].close()
            return answer, c.frames("S")

    answer, secondary = run(go())
    # S's status call fails under the wrong CA, so S is down for the rule: nothing is forwarded.
    assert status(answer) == 503 and secondary == []


# -- T13: attach at the secondary ---------------------------------------------------------------


def test_an_attach_at_the_secondary_is_forwarded_to_the_primary_when_it_has_room(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            reader, writer, head = await attach_at(c.nodes["S"], ALICE)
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
            first = await attach_at(c.nodes["P"], ALICE)
            await say(first[0], first[1], b"hold")  # the primary is full
            reader, writer, head = await attach_at(c.nodes["S"], BOB)
            echoed = await say(reader, writer, b"stay")
            writer.close()
            first[1].close()
            return head, echoed, c.frames("P"), c.frames("S")

    head, echoed, primary, secondary = run(go())
    assert head.startswith(b"HTTP/1.1 101 ") and echoed == (TEXT, b"stay")
    assert primary == [(TEXT, b"hold")] and secondary == [(TEXT, b"stay")]


def test_an_attach_at_the_secondary_whose_last_node_is_the_primary_goes_to_the_primary(tmp_path):

    async def go():
        async with cluster(tmp_path, capacity=2) as c:  # P keeps room: the last node needs it
            first = await attach_at(c.nodes["P"], ALICE)
            await say(first[0], first[1], b"hold")
            # The asker is S, but bob's last node is P: the primary places him on itself.
            (c.nodes["P"]["state"] / mgp.LAST_FILE).write_text(
                json.dumps({"bob": "P"}), encoding="utf-8"
            )
            c.nodes["P"]["gate"].placement.last = None
            reader, writer, head = await attach_at(c.nodes["S"], BOB)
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
            token = placement.issue(KEY, {"aud": "P", "sub": "carol", "iss": "S", "to": "S"})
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
                KEY, {"aud": "P", "sub": "carol", "iss": "S", "to": "Z"}
            )
            return await refused_at(c.nodes["P"], None, ticket_header(token)), c.frames("S")

    answer, secondary = run(go())
    assert status(answer) == 502 and secondary == []


# -- T13: the primary is down --------------------------------------------------------------------


def test_the_primary_down_with_a_cached_bearer_the_secondary_serves_the_attach_itself(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            warm = await attach_at(c.nodes["S"], ALICE)  # the live check is cached now
            await say(warm[0], warm[1], b"warm")
            warm[1].close()
            c.accounts.down = True
            c.nodes["P"]["gate"].server.close()
            await c.nodes["P"]["gate"].server.wait_closed()
            reader, writer, head = await attach_at(c.nodes["S"], ALICE)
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
            answer = await refused_at(c.nodes["S"], ALICE)
            return answer, c.frames("S")

    answer, secondary = run(go())
    assert status(answer) == 401 and b"authentication server unreachable" in body(answer)
    assert secondary == []


def test_a_primary_that_answers_a_refusal_is_not_a_primary_that_is_down(tmp_path):
    async def go():
        async with cluster(tmp_path, capacity=1) as c:
            c.nodes["P"]["gate"].placement.reports["S"] = (time.time() + 1e6, None)  # S looks down
            c.nodes["P"]["gate"].placement.sessions = 5  # and the primary is full
            answer = await refused_at(c.nodes["S"], ALICE)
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
            bearer = ALICE if case == "valid_bearer_bad_ticket" else None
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
            one = await attach_at(c.nodes["P"], ALICE)
            await say(one[0], one[1], b"p")
            two = await attach_at(c.nodes["S"], ALICE)
            await say(two[0], two[1], b"s")
            return c.frames("P"), c.frames("S")

    assert run(go()) == ([(TEXT, b"p")], [(TEXT, b"s")])


# -- the place and status routes ---------------------------------------------------------------------


async def node_call(c, to, method, path, doc=None, bearer=None, **how):
    key, caller, stamp = how.get("key", KEY), how.get("caller", "S"), how.get("stamp")
    sign = how.get("sign", True)
    node = c.nodes[to]
    data = json.dumps(doc).encode() if doc is not None else how.get("raw", b"")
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
            hint = {"hint": {"node": "evil", "host": "10.0.0.9", "port": 1}, "account": "alice"}
            return await node_call(c, "P", "POST", mgp.PLACE_PATH, hint, ALICE)

    answer = run(go())
    document = json.loads(body(answer))
    assert status(answer) == 200 and document["node"] == "P"
    assert document["placed"] == "P" and document["reason"] == mgp.LEAST_LOADED
    claims = mgp.Ticket.claims_of(document["ticket"])
    assert claims["aud"] == "P" and claims["iss"] == "S" and claims["sub"] == "alice"
    assert "host" not in document and "evil" not in json.dumps(document)


@pytest.mark.parametrize(
    "case", ["unsigned", "wrong_key", "stale", "unknown_caller", "no_bearer", "bad_bearer"]
)
def test_the_place_call_is_refused_without_a_node_signature_and_a_valid_bearer(tmp_path, case):
    async def go():
        async with cluster(tmp_path) as c:
            args = {"doc": {"hint": {}}, "bearer": ALICE}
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
            other = await node_call(c, "P", "POST", mgp.PLACE_PATH, {"account": "bob"}, ALICE)
            big = await node_call(
                c, "P", "POST", mgp.PLACE_PATH, {"hint": {"x": "y" * 9000}}, ALICE
            )
            nothing = await node_call(
                c, "P", "POST", mgp.PLACE_PATH, {"hint": {"model": "zzz"}, "x": 1}, ALICE
            )
            return other, big, nothing

    other, big, nothing = run(go())
    assert status(other) == 403 and status(big) == 401 and status(nothing) == 200


def test_the_place_call_is_served_on_a_primary_only_and_status_only_to_a_signed_primary(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            on_secondary = await node_call(c, "S", "POST", mgp.PLACE_PATH, {"hint": {}}, ALICE)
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
            record = json.loads(path.read_text(encoding="utf-8"))
            record["primary"]["ca_file"] = c.cas["S"]  # not the CA that signed the primary
            path.write_text(json.dumps(record), encoding="utf-8")
            answer = await refused_at(c.nodes["S"], ALICE)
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


@pytest.mark.parametrize("change", [{"sub": "bob"}, {"to": "C"}, {"to": None}, {"exp_more": 600}])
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
    real = placement.issue(KEY, {"aud": "P", "sub": "alice", "iss": "S", "to": "S"})
    claims = mgp.Ticket.claims_of(real)
    assert claims is not None
    extra = change.pop("exp_more", 0)
    claims.update(change)
    claims["exp"] += extra
    forged = forge(KEY, claims)
    assert placement.verify_ticket(config, forged) is None
    # The nonce is not burned by the forgery: the genuine ticket still works, once.
    assert placement.verify_ticket(config, real) == ("alice", "S")


@pytest.mark.parametrize(
    "content", ["{not json", "[]", '{"node_id": "S", "role": "secondary"}', ""]
)
def test_a_placement_file_that_is_there_but_unusable_refuses_every_attach(tmp_path, content):
    async def go():
        async with cluster(tmp_path) as c:
            (c.nodes["S"]["state"] / mgp.PLACEMENT_FILE).write_text(content, encoding="utf-8")
            bearer = await refused_at(c.nodes["S"], ALICE)
            ticketed = await refused_at(c.nodes["S"], None, ticket_header(mint(aud="S")))
            return bearer, ticketed, c.frames("S")

    bearer, ticketed, secondary = run(go())
    assert status(bearer) == 503 and b"no_placement" in body(bearer)
    assert status(ticketed) == 503 and secondary == []


@pytest.mark.parametrize("failure", ["missing-ca", "bad-status", "oversize"])
def test_cached_attach_refuses_unusable_primary_answer(tmp_path, monkeypatch, failure):
    async def go():
        async with cluster(tmp_path) as c:
            warm = await attach_at(c.nodes["S"], ALICE)
            await say(warm[0], warm[1], b"warm")
            warm[1].close()
            c.accounts.down = True
            if failure == "missing-ca":
                config = c.nodes["S"]["state"] / mgp.PLACEMENT_FILE
                data = json.loads(config.read_bytes())
                data["primary"]["ca_file"] = str(tmp_path / "absent")
                config.write_text(json.dumps(data), encoding="utf-8")
            else:

                async def answer(writer, *args):
                    raw = b'HTTP/1.1 200 OK\r\n\r\n{"node":"S"}'
                    raw = (
                        b"invalid\r\n\r\n"
                        if failure == "bad-status"
                        else raw.ljust(mgp.ANSWER_LIMIT + 1)
                    )
                    writer.write(raw)
                    await writer.drain()

                monkeypatch.setattr(c.nodes["P"]["gate"], "answer_place", answer)
            _, writer, head = await attach_at(c.nodes["S"], ALICE)
            writer.close()
            assert status(head) == 502
            assert not c.nodes["S"]["app"].heads

    run(go())


@pytest.mark.parametrize("entry", ["P", "S"])
def test_account_model_skips_incompatible_secondary(tmp_path, entry):
    async def go():
        async with cluster(tmp_path, capacity=1, models=["compatible"]) as c:
            path = c.nodes["P"]["state"] / mgp.PLACEMENT_FILE
            data = json.loads(path.read_bytes())
            # Both peers have the same measured load. The first by ID is incompatible.
            data["peers"].append(
                {**data["peers"][0], "node_id": "A", "models": ["other"], "key": OTHER_KEY.hex()}
            )
            # alice too: under S22 the primary is not preferred, so A ("A" < "P") would win her.
            models = {"alice": "compatible", "bob": "compatible"}
            (path.parent / mgp.MODELS_FILE).write_text(json.dumps(models))
            path.write_text(json.dumps(data))
            held = await attach_at(c.nodes["P"], ALICE)
            await say(held[0], held[1], b"hold")
            reader, writer, head = await attach_at(c.nodes[entry], BOB)
            try:
                assert status(head) == 101
                assert await say(reader, writer, b"placed") == (TEXT, b"placed")
                assert c.nodes["P"]["gate"].placement.last_table()["bob"] == "S"
            finally:
                writer.close()
                held[1].close()

    run(go())


@pytest.mark.parametrize("entry", ["P", "S"])
def test_failed_upgrade_preserves_previous_placement(tmp_path, entry):
    async def go():
        async with cluster(tmp_path) as c:
            placement = c.nodes["P"]["gate"].placement
            placement.remember_last("bob", "previous")
            c.nodes["P"]["app"].status = b"503 Unavailable"
            _, writer, head = await attach_at(c.nodes[entry], BOB)
            writer.close()
            assert status(head) == 503
            assert json.loads((c.nodes["P"]["state"] / mgp.LAST_FILE).read_bytes()) == {
                "bob": "previous"
            }

    run(go())


def test_a_secondary_whose_own_upgrade_fails_leaves_the_last_node_table_unchanged(tmp_path):
    """The receipt (a reservation) records nothing: only a confirmed 101 at the secondary does."""

    async def go():
        async with cluster(tmp_path, capacity=1) as c:
            primary = c.nodes["P"]["gate"].placement
            primary.remember_last("bob", "previous")
            held = await attach_at(c.nodes["P"], ALICE)  # the primary is now full
            await say(held[0], held[1], b"hold")
            before = (c.nodes["P"]["state"] / mgp.LAST_FILE).read_bytes()
            c.nodes["S"]["app"].status = b"503 Unavailable"
            _, writer, head = await attach_at(c.nodes["S"], BOB)  # placed on S, S's upgrade fails
            writer.close()
            held[1].close()
            assert status(head) == 503
            assert len(primary.pending) == 1  # the reservation was issued and never confirmed
            assert (c.nodes["P"]["state"] / mgp.LAST_FILE).read_bytes() == before
            assert json.loads(before)["bob"] == "previous"

    run(go())


def test_local_upgrade_receipt_is_bound_to_account_and_peer_and_expires(tmp_path):
    now = [100.0]
    placement = mgp.GatePlacement(str(tmp_path), lambda: now[0])
    placement.pending["receipt"] = (101, "S", "bob")
    assert not placement.confirm("receipt", "other", "bob")
    assert not placement.confirm("receipt", "S", "other")
    now[0] = 102
    assert not placement.confirm("receipt", "S", "bob")
    assert not (tmp_path / mgp.LAST_FILE).exists()


@pytest.mark.parametrize("kind", ["oversize", "link", "peer-limit"])
def test_invalid_placement_inputs_refuse_configuration(tmp_path, kind):
    path = tmp_path / mgp.PLACEMENT_FILE
    value = {"role": "primary", "node_id": "P"}
    if kind == "peer-limit":
        value["peers"] = [
            {"node_id": str(i), "host": "peer", "port": 1, "key": KEY_HEX, "ca_file": "ca"}
            for i in range(mgp.PEER_LIMIT + 1)
        ]
    raw = json.dumps(value).encode()
    if kind == "link":
        target = tmp_path / "elsewhere"
        target.write_bytes(raw)
        path.symlink_to(target)
    else:
        path.write_bytes(raw.ljust(mgp.STATE_LIMIT + 1) if kind == "oversize" else raw)
    placement = mgp.GatePlacement(str(tmp_path))
    assert placement.config() is None and placement.unusable


@pytest.mark.parametrize("header", [b"Content-Length: 9", b"Transfer-Encoding: chunked", b"broken"])
def test_unusable_response_framing_is_refused(header):
    with pytest.raises(OSError):
        mgp.GatePlacement.parse_answer(b"HTTP/1.1 200 OK\r\n" + header + b"\r\n\r\n{}")


def test_invalid_account_model_refuses_before_upgrade(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            (c.nodes["P"]["state"] / mgp.MODELS_FILE).write_text('{"bob":[]}', encoding="utf-8")
            _, writer, head = await attach_at(c.nodes["P"], BOB)
            writer.close()
            assert status(head) == 503
            assert not c.nodes["P"]["app"].heads and not c.nodes["S"]["app"].heads

    run(go())


# -- red-team fixes (D3 D4 D5 D6) -------------------------------------------------------------


def peers_config(**peers):
    table = {
        n: mgp.Peer(mgp.Target(n, "127.0.0.1", 1, "ca", "localhost"), k) for n, k in peers.items()
    }
    return mgp.Config("P", mgp.PRIMARY, peers=table)


def test_one_account_cannot_exhaust_the_primarys_ticket_table_for_everybody(tmp_path):
    placement = mgp.GatePlacement(str(tmp_path), clock=lambda: 5000.0)
    config = peers_config(S1=KEY)

    async def views(_config):
        return [view("P", primary=True), view("S1")]

    placement.views = views

    async def go():
        for _ in range(mgp.TABLE_LIMIT):
            assert (await placement.place(config, "mallory", {}, "S1")).kind == mgp.FORWARD
        assert len(placement.issued) <= mgp.ACCOUNT_TICKET_LIMIT
        return await placement.place(config, "bob", {}, "S1")

    assert run(go()).kind != mgp.REFUSE


def test_an_evicted_ticket_of_the_flooding_account_no_longer_validates(tmp_path):
    placement = mgp.GatePlacement(str(tmp_path), clock=lambda: 5000.0)
    first = placement.issue(KEY, {"aud": "P", "sub": "mallory", "iss": "S1", "to": "S1"})
    for _ in range(mgp.ACCOUNT_TICKET_LIMIT):
        placement.issue(KEY, {"aud": "P", "sub": "mallory", "iss": "S1", "to": "S1"})
    keep = placement.issue(KEY, {"aud": "P", "sub": "bob", "iss": "S1", "to": "S1"})
    assert first and keep
    assert (
        sum(1 for _, c in placement.issued.values() if c["sub"] == "mallory")
        == mgp.ACCOUNT_TICKET_LIMIT
    )
    assert sum(1 for _, c in placement.issued.values() if c["sub"] == "bob") == 1


def signed(body=b'{"hint":{}}', now=10_000.0, caller="S1"):
    headers = mgp.NodeCall.headers(KEY, caller, "POST", mgp.PLACE_PATH, body, now)
    return ("POST", mgp.PLACE_PATH, body), {n.encode().lower(): v.encode() for n, v in headers}


def test_a_node_call_time_of_hundreds_of_digits_is_refused_not_raised():
    for digits in (13, 309, 400, 4000, 5000):
        values = {mgp.NODE_HEADER: b"S1", mgp.TIME_HEADER: b"9" * digits, mgp.MAC_HEADER: b"00"}
        assert not mgp.NodeCall.verify(KEY, ("POST", "/a", b""), values, 10_000.0)
    for stamp in (
        b"+10000",
        b" 10000",
        b"1_0000",
        b"-1",
        b"10000.0",
        (chr(0x661) + chr(0x660)).encode(),
    ):
        values = {mgp.NODE_HEADER: b"S1", mgp.TIME_HEADER: stamp, mgp.MAC_HEADER: b"00"}
        assert not mgp.NodeCall.verify(KEY, ("POST", "/a", b""), values, 10_000.0)


def test_a_captured_node_call_does_not_verify_twice_inside_the_skew(tmp_path):
    now = [10_000.0]
    placement = mgp.GatePlacement(str(tmp_path), clock=lambda: now[0])
    config = peers_config(S1=KEY)
    request, values = signed(now=now[0])
    assert placement.verify_call(config, request, values) == "S1"
    now[0] += 1
    assert placement.verify_call(config, request, values) is None
    # the same body signed again (an honest second attach in the same second) still passes
    again, fresh = signed(now=10_000.0)
    assert placement.verify_call(config, again, fresh) == "S1"


def test_the_seen_call_table_is_bounded_and_forgets_after_the_skew(tmp_path):
    now = [10_000.0]
    placement = mgp.GatePlacement(str(tmp_path), clock=lambda: now[0])
    config = peers_config(S1=KEY)
    request, values = signed(now=now[0])
    assert placement.verify_call(config, request, values) == "S1"
    now[0] += 2 * mgp.CALL_SKEW_S + 1
    assert len(placement.seen) == 1
    placement.sweep(placement.seen, now[0])
    assert not placement.seen
    # an old call is refused by the skew itself, not by the table
    assert placement.verify_call(config, request, values) is None


def test_the_parser_refuses_duplicate_peer_ids_shared_keys_and_odd_node_ids():
    def rec(i, k):
        return {"node_id": i, "host": "h", "port": 1, "ca_file": "c", "key": k.hex()}

    def parse(peers, node_id="P"):
        return mgp.GatePlacement.parse({"node_id": node_id, "role": "primary", "peers": peers})

    assert parse([rec("a", KEY), rec("b", OTHER_KEY)]) is not None
    assert parse([rec("a", KEY), rec("b", KEY)]) is None
    assert parse([rec("a", KEY), rec("a", OTHER_KEY)]) is None
    for bad in ("s1\n", "s\r\nx: y", "", "-a", "a b", "a" * 65, "a/b"):
        assert parse([rec(bad, KEY)]) is None
        assert parse([rec("a", KEY)], node_id=bad) is None


def test_a_ticket_of_deeply_nested_json_is_refused_not_raised():
    deep = mgp.b64(b"[" * 100_000) + ".x"
    assert mgp.Ticket.claims_of(deep) is None


def test_a_burst_of_honest_calls_with_one_body_all_verify_once(tmp_path):
    # Stamps are in seconds (0.9.10 nodes accept no other form): identical calls in one second
    # take the next free seconds, so a burst of identical calls inside the skew all verify. Status
    # reads are kept 5 s and place bodies differ per attach, so real repeats are far fewer.
    now = 10_000.0
    placement = mgp.GatePlacement(str(tmp_path), clock=lambda: now)
    config = peers_config(S1=KEY)
    burst = int(mgp.CALL_SKEW_S) - 1
    for _ in range(burst):
        request, values = signed(now=now)
        assert placement.verify_call(config, request, values) == "S1"
    later = now + 2 * mgp.CALL_SKEW_S
    for _ in range(burst):
        request, values = signed(now=later)
        assert mgp.NodeCall.verify(KEY, request, values, later)


def test_one_caller_cannot_fill_the_seen_table_for_the_others(tmp_path):
    now = 10_000.0
    placement = mgp.GatePlacement(str(tmp_path), clock=lambda: now)
    config = peers_config(S1=KEY, S2=OTHER_KEY)
    taken = 0
    for n in range(mgp.SEEN_PER_CALLER + 50):
        request, values = signed(body=b'{"hint":{"n":%d}}' % n, now=now)
        taken += placement.verify_call(config, request, values) == "S1"
    assert taken == mgp.SEEN_PER_CALLER
    headers = mgp.NodeCall.headers(OTHER_KEY, "S2", "POST", mgp.PLACE_PATH, b"{}", now)
    values = {n.encode().lower(): v.encode() for n, v in headers}
    assert placement.verify_call(config, ("POST", mgp.PLACE_PATH, b"{}"), values) == "S2"


# -- cross-family review fixes (#247) ------------------------------------------------------------

PEER = {"node_id": "S", "host": "h", "port": 1, "ca_file": "c", "key": KEY_HEX}


@pytest.mark.parametrize("peers", [5, 1, True, False, 0, None, "S", {"S": PEER}, {}])
def test_a_peers_value_that_is_not_a_list_makes_the_config_unusable(tmp_path, peers):
    document = {"node_id": "P", "role": "primary", "peers": peers}
    assert mgp.GatePlacement.parse(document) is None
    placement = mgp.GatePlacement(str(tmp_path))
    (tmp_path / mgp.PLACEMENT_FILE).write_text(json.dumps(document))
    assert placement.config() is None and placement.unusable is True


def test_a_primary_with_no_peers_field_or_a_list_of_peers_is_usable():
    assert mgp.GatePlacement.parse({"node_id": "P", "role": "primary"}) is not None
    assert mgp.GatePlacement.parse({"node_id": "P", "role": "primary", "peers": []}) is not None
    assert mgp.GatePlacement.parse({"node_id": "P", "role": "primary", "peers": [PEER]}) is not None


def test_a_secondary_whose_primary_has_its_own_node_id_is_unusable(tmp_path):
    document = {
        "node_id": "S",
        "role": "secondary",
        "key": KEY_HEX,
        "primary": {"node_id": "S", "host": "h", "port": 8000, "ca_file": "/ca"},
    }
    assert mgp.GatePlacement.parse(document) is None
    placement = mgp.GatePlacement(str(tmp_path))
    (tmp_path / mgp.PLACEMENT_FILE).write_text(json.dumps(document))
    assert placement.config() is None and placement.unusable is True
    document["primary"]["node_id"] = "P"
    assert mgp.GatePlacement.parse(document) is not None


def old_verify(key, request, values, now):
    """`NodeCall.verify` as a node of 0.9.10 runs it: a stamp in seconds, no replay table."""
    method, path, body = request
    stamp = values[mgp.TIME_HEADER].decode("ascii")
    if abs(now - int(stamp)) > mgp.CALL_SKEW_S:
        return False
    want = mgp.NodeCall.mac(key, (method, path, stamp, values[mgp.NODE_HEADER].decode()), body)
    return want == values[mgp.MAC_HEADER].decode()


def test_a_call_from_this_version_verifies_at_a_node_of_0_9_10_too(tmp_path):
    now = 10_000.4
    request = ("GET", mgp.STATUS_PATH, b"")
    values = {
        n.encode(): v.encode()
        for n, v in mgp.NodeCall.headers(KEY, "P", "GET", mgp.STATUS_PATH, b"", now)
    }
    assert old_verify(KEY, request, values, now)  # an older secondary reads the primary's call
    assert mgp.NodeCall.verify(KEY, request, values, now)


def test_identical_calls_get_distinct_stamps_inside_the_skew_and_each_verifies_once(tmp_path):
    now = 20_000.0
    placement = mgp.GatePlacement(str(tmp_path), clock=lambda: now)
    config = peers_config(S1=KEY)
    body = b'{"hint":{}}'
    request = ("POST", mgp.PLACE_PATH, body)
    calls = [
        {
            n.encode(): v.encode()
            for n, v in mgp.NodeCall.headers(KEY, "S1", *request[:2], body, now)
        }
        for _ in range(5)
    ]
    stamps = [int(c[mgp.TIME_HEADER]) for c in calls]
    assert len(set(stamps)) == 5 and max(stamps) - now < 5
    assert len({c[mgp.MAC_HEADER] for c in calls}) == 5
    for call in calls:
        assert old_verify(KEY, request, call, now)
        assert placement.verify_call(config, request, call) == "S1"
        assert placement.verify_call(config, request, call) is None  # a replay
    # Another body at the same moment needs no shift.
    other = mgp.NodeCall.headers(KEY, "S1", "POST", mgp.PLACE_PATH, b"{}", now)
    assert dict(other)[mgp.TIME_HEADER.decode()] == str(int(now))


def test_a_status_read_fanned_out_to_many_peers_keeps_every_stamp_at_now():
    now = 30_000.0
    keys = [bytes([n]) * 32 for n in range(1, 13)]
    stamps = [
        dict(mgp.NodeCall.headers(key, "P", "GET", mgp.STATUS_PATH, b"", now))[
            mgp.TIME_HEADER.decode()
        ]
        for key in keys
    ]
    assert stamps == [str(int(now))] * len(keys)


def test_place_calls_carry_a_nonce_so_identical_hints_never_share_a_mac():
    bodies = [mgp.GatePlacement.place_body({}) for _ in range(300)]
    assert len(set(bodies)) == 300
    assert all(json.loads(b)["hint"] == {} for b in bodies)  # what a 0.9.10 node reads
    now = 40_000.0
    stamps = {
        dict(mgp.NodeCall.headers(KEY, "S1", "POST", mgp.PLACE_PATH, b, now))[
            mgp.TIME_HEADER.decode()
        ]
        for b in bodies
    }
    assert stamps == {str(int(now))}


def test_a_call_stamped_in_seconds_by_an_older_node_verifies_once(tmp_path):
    now = 10_000.0
    placement = mgp.GatePlacement(str(tmp_path), clock=lambda: now)
    config = peers_config(S1=KEY)
    body = b'{"hint":{}}'
    stamp = str(int(now))
    mac = mgp.NodeCall.mac(KEY, ("POST", mgp.PLACE_PATH, stamp, "S1"), body)
    values = {mgp.NODE_HEADER: b"S1", mgp.TIME_HEADER: stamp.encode(), mgp.MAC_HEADER: mac.encode()}
    request = ("POST", mgp.PLACE_PATH, body)
    assert placement.verify_call(config, request, values) == "S1"
    assert placement.verify_call(config, request, values) is None
    late = {**values, mgp.TIME_HEADER: str(int(now) - 31).encode()}
    assert not mgp.NodeCall.verify(KEY, request, late, now)


# -- Account-side relay placement and ticket redemption ---------------------------------------------

CONTROLLER = "test-controller-bearer"
OTHER_CONTROLLER = "test-other-controller-bearer"
OWNER = relay.RelayAccount("stable-owner", "alice")
RELAY_CLAIM_PATH = "/ragon/v1/relay/claim"
RELAY_HOSTS_PATH = "/ragon/v1/relay/hosts"
RELAY_REVOKE_PATH = "/ragon/v1/relay/revoke"
DEEP = "[" * 200_000  # nested past what the JSON decoder follows: RecursionError, not ValueError


@contextlib.asynccontextmanager
async def linked_relay(c, monkeypatch):
    control = c.nodes["P"]["gate"].control

    async def identify(bearer):
        return {CONTROLLER: OWNER, OTHER_CONTROLLER: relay.RelayAccount("other-owner", "bob")}.get(
            bearer
        )

    for node in c.nodes.values():
        auth = node["gate"].auth
        check = auth.check_credential

        async def admitted(bearer, headers, check=check):
            if bearer == CONTROLLER:
                return {"verdict": "serve", "user": OWNER.name, "credentialed": True}
            return await check(bearer, headers)

        monkeypatch.setattr(auth, "check_credential", admitted)
    monkeypatch.setattr(control, "identify", identify)
    monkeypatch.setattr(control.hosts, "identify", identify)

    enrolled = control.hosts.enroll(
        OWNER,
        "test-installation",
        {
            "installation_id": "test-installation",
            "name": "laptop",
            "os": "linux",
            "arch": "test",
            "app_server_version": "test",
        },
    )
    record = control.hosts.hosts[enrolled["server_id"]]
    linked = Host(control)
    tasks = [
        asyncio.create_task(control.hub.serve_host(record, linked, [])),
        asyncio.create_task(linked.script()),
    ]
    try:
        # serve_host registers the socket before its first read.
        await asyncio.sleep(0)
        assert record.connected
        yield control, record, linked
    finally:
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)


def relay_switch(node, enabled):
    (node["state"] / "config.toml").write_text(f"[features]\nremote_sessions = {enabled}\n")


async def relay_account(c, method, path, document=None, bearer=CONTROLLER, dest="P"):
    raw = await node_call(c, dest, method, path, document, bearer, sign=False)
    return status(raw), json.loads(body(raw))


@pytest.mark.parametrize("switch", ["true", "false", None, '"true"'])
def test_relay_claim_list_revoke_respect_the_primarys_switch(tmp_path, monkeypatch, switch):
    async def go():
        async with cluster(tmp_path) as c, linked_relay(c, monkeypatch) as (control, record, _):
            if switch is not None:
                relay_switch(c.nodes["P"], switch)
            relay_switch(c.nodes["S"], "true")
            with monkeypatch.context() as pairing:
                code = "ab_CD" * 6 + "_z"
                pairing.setattr(relay.secrets, "token_urlsafe", lambda _size: code)
                assert control.hosts.pair(record, {})["pairing_code"] == code
            claim = RELAY_CLAIM_PATH
            listing = RELAY_HOSTS_PATH
            revoke = RELAY_REVOKE_PATH
            server = {"server_id": record.server_id}

            assert (await relay_account(c, "GET", listing, dest="S"))[0] == 404
            claimed = await relay_account(c, "POST", claim, {"code": code})
            listed = await relay_account(c, "GET", listing)
            if switch != "true":
                assert claimed[0] == listed[0] == 404
                assert (await relay_account(c, "POST", revoke, server))[0] == 404
                assert control.hosts.hosts[record.server_id] is record
                assert not control.hosts.clients.get(record.environment_id)
                return
            assert claimed[0] == 200 and claimed[1]["name"] == record.name
            assert listed == (
                200,
                {
                    "hosts": [
                        {
                            **server,
                            "name": record.name,
                            "linked": True,
                            "paired": True,
                            "device_only": False,
                        }
                    ]
                },
            )
            assert await relay_account(c, "GET", listing, bearer=OTHER_CONTROLLER) == (
                200,
                {"hosts": []},
            )
            assert (await relay_account(c, "POST", revoke, server, bearer=OTHER_CONTROLLER))[
                0
            ] == 404
            assert (await relay_account(c, "GET", listing, bearer=BOB)) == (
                401,
                {"detail": "Sign in with an account; API keys cannot link hosts"},
            )
            assert (await relay_account(c, "POST", revoke, server, bearer="not-signed-in"))[
                0
            ] == 401
            assert (await relay_account(c, "POST", revoke, server)) == (
                200,
                {"revoked": record.server_id},
            )
            assert (await relay_account(c, "GET", listing)) == (200, {"hosts": []})
            assert record.server_id not in control.hub.sockets

    run(go())


@pytest.mark.parametrize("form", ["pairing_code", "manual_pairing_code"])
def test_an_account_claim_of_a_paired_only_desktop_leaves_its_code_to_the_device(
    tmp_path, monkeypatch, form
):
    async def go():
        async with cluster(tmp_path) as c, linked_relay(c, monkeypatch) as (control, record, _):
            relay_switch(c.nodes["P"], "true")
            record.paired_only = True
            issued = control.hosts.pair(record, {"manual_code": True})
            code = issued[form]

            async def listed():
                answer = await relay_account(c, "GET", RELAY_HOSTS_PATH)
                assert answer[0] == 200
                (row,) = answer[1]["hosts"]
                return row["paired"], row["device_only"]

            for _attempt in range(relay.MAX_CLAIM_FAILURES + 1):  # and it is no wrong guess
                refused = await relay_account(c, "POST", RELAY_CLAIM_PATH, {"code": code})
                assert refused == (409, {"detail": relay.DEVICE_ONLY})
            assert not control.hosts.clients[record.environment_id]
            assert not any(kept.claimed for kept in control.hosts.codes.values())
            assert await listed() == (False, True)
            # Another account learns nothing about the code.
            other = await relay_account(
                c, "POST", RELAY_CLAIM_PATH, {"code": code}, bearer=OTHER_CONTROLLER
            )
            assert other == (404, {"detail": "Pairing code not found"})

            paired = await relay_account(c, "POST", relay.CLAIM_PATH, {form: code})
            assert paired[0] == 200 and paired[1]["client_token"]
            assert list(control.hosts.clients[record.environment_id]) == [paired[1]["client_id"]]
            assert await listed() == (True, True)
            spent = await relay_account(c, "POST", RELAY_CLAIM_PATH, {"code": code})
            assert spent == (404, {"detail": "Pairing code not found"})

    run(go())


@pytest.mark.parametrize("switch", ["true", "false"])
@pytest.mark.parametrize(
    ("record", "primary"),
    [
        ({"node_id": "P", "primary_id": "P", "secondary": False}, True),
        ({"node_id": "S", "primary_id": None, "secondary": True}, False),
        ({"node_id": "S", "primary_id": None, "secondary": False}, False),
        ({"node_id": "S", "primary_id": "P", "secondary": False}, False),
        ({"node_id": None, "primary_id": None, "secondary": False}, False),
        ({"node_id": "", "primary_id": "", "secondary": False}, False),
        (None, False),
        ("{", False),
        ("[]", False),
        pytest.param('{"node_id": "P", "primary_id": "P", "x": ' + DEEP, False, id="too-deep"),
    ],
)
def test_without_placement_data_only_a_proven_primary_serves_the_relay_routes(
    tmp_path, monkeypatch, record, primary, switch
):
    async def go():
        async with cluster(tmp_path) as c, linked_relay(c, monkeypatch) as (control, linked, host):
            node = c.nodes["P"]
            (node["state"] / mgp.PLACEMENT_FILE).unlink()
            if record is not None:
                text = record if isinstance(record, str) else json.dumps(record)
                (node["state"] / "node.json").write_text(text, encoding="utf-8")
            relay_switch(node, switch)
            assert node["gate"].placement.config() is None
            listed = await relay_account(c, "GET", RELAY_HOSTS_PATH)
            assert listed[0] == (200 if primary and switch == "true" else 404)

            # The owner drives a linked host by attaching directly, whatever the node is.
            pairing = control.hosts.pair(linked, {})
            control.hosts.claim(OWNER, {"pairing_code": pairing["pairing_code"]})
            reader, writer, head = await attach_at(node, CONTROLLER)
            try:
                assert status(head) == 101
                request = {"id": 8, "method": "thread/list"}
                _, reply = await say(reader, writer, json.dumps(request).encode())
                assert json.loads(reply) == {"id": 8, "result": {"m": "thread/list"}}
                assert host.seen == [request]
            finally:
                writer.close()
                await writer.wait_closed()

    run(go())


@pytest.mark.parametrize("origin", ["P", "S"])
@pytest.mark.parametrize("switch", ["true", "false"])
def test_paired_controller_placement_uses_the_switch(tmp_path, monkeypatch, origin, switch):
    async def go():
        async with cluster(tmp_path) as c, linked_relay(c, monkeypatch) as (control, record, host):
            relay_switch(c.nodes["P"], switch)
            pairing = control.hosts.pair(record, {"manual_code": True})
            if switch == "true":
                claimed = await relay_account(
                    c,
                    "POST",
                    RELAY_CLAIM_PATH,
                    {"code": pairing["manual_pairing_code"]},
                )
                assert claimed[0] == 200
            else:
                control.hosts.claim(OWNER, {"pairing_code": pairing["pairing_code"]})

            request = {"id": 8, "method": "thread/list"}
            reader, writer, head = await attach_at(c.nodes[origin], CONTROLLER)
            try:
                assert status(head) == 101
                payload = json.dumps(request).encode()
                kind, reply = await say(reader, writer, payload)
                assert kind == TEXT
                if switch == "true" or origin == "P":
                    # The directly attached owner could already drive under the legacy policy.
                    assert json.loads(reply) == {"id": 8, "result": {"m": "thread/list"}}
                    assert host.seen == [request]
                    assert c.frames("P") == c.frames("S") == []
                else:
                    assert reply == payload
                    assert host.seen == []
            finally:
                writer.close()
                await writer.wait_closed()

    run(go())


@pytest.mark.parametrize("change", ["switch", "unlink", "revoke"])
def test_the_primary_rechecks_relay_ticket_eligibility_at_attach(tmp_path, monkeypatch, change):
    async def go():
        async with cluster(tmp_path) as c, linked_relay(c, monkeypatch) as (control, record, host):
            primary = c.nodes["P"]
            relay_switch(primary, "true")
            pairing = control.hosts.pair(record, {})
            client = control.hosts.claim(OWNER, {"pairing_code": pairing["pairing_code"]})
            raw = await node_call(c, "P", "POST", mgp.PLACE_PATH, {}, CONTROLLER)
            answer = json.loads(body(raw))
            assert status(raw) == 200
            assert answer["node"] == "P" and answer["placed"] == f"relay:{record.server_id}"
            token = answer["ticket"]
            assert mgp.Ticket.claims_of(token)["sub"] == OWNER.sub
            assert status(await refused_at(c.nodes["S"], None, ticket_header(token))) == 401

            if change == "switch":
                relay_switch(primary, "false")
            elif change == "unlink":
                control.hosts.touch(record.server_id, connected=False)
            else:
                control.hosts.revoke(OWNER, record.environment_id, client["client_id"])
            assert status(await refused_at(primary, None, ticket_header(token))) == 503
            assert host.seen == [] and c.frames("P") == c.frames("S") == []

    run(go())


@pytest.mark.parametrize("switch", ["true", "false"])
def test_a_paired_only_desktop_is_reached_by_its_device_and_never_by_placement(
    tmp_path, monkeypatch, switch
):
    async def go():
        async with cluster(tmp_path) as c, linked_relay(c, monkeypatch) as (control, record, host):
            relay_switch(c.nodes["P"], switch)
            record.paired_only = True
            code = control.hosts.pair(record, {})["pairing_code"]
            device = control.hosts.claim(OWNER, {"pairing_code": code})["client_token"]
            request = {"id": 8, "method": "thread/list"}
            payload = json.dumps(request).encode()
            reply = json.dumps({"id": 8, "result": {"m": "thread/list"}}).encode()
            header = f"Ragon-Paired-Client: {device}\r\n".encode()
            for extra, answer, seen in ((b"", payload, []), (header, reply, [request])):
                reader, writer, head = await attach_at(c.nodes["P"], CONTROLLER, extra)
                try:
                    assert status(head) == 101
                    _, said = await say(reader, writer, payload)
                    assert json.loads(said) == json.loads(answer)
                    assert host.seen == seen
                finally:
                    writer.close()
                    await writer.wait_closed()

    run(go())


def test_unpaired_live_host_is_not_chosen_for_a_new_controller(tmp_path, monkeypatch):
    async def go():
        async with cluster(tmp_path) as c, linked_relay(c, monkeypatch) as (_, _, host):
            relay_switch(c.nodes["P"], "true")
            for origin in ("P", "S"):
                reader, writer, head = await attach_at(c.nodes[origin], CONTROLLER)
                try:
                    assert status(head) == 101
                    assert await say(reader, writer, b"local echo") == (TEXT, b"local echo")
                finally:
                    writer.close()
                    await writer.wait_closed()
            assert host.seen == []

    run(go())


# -- nodes are dialled on the local network or the overlay only -----------------------------------


def resolve_to(monkeypatch, *addresses):
    """Makes the name `node.example` resolve to these addresses; every other name is unchanged."""
    real = socket.getaddrinfo

    def answer(host, port, *args, **kwargs):
        if host != "node.example":
            return real(host, port, *args, **kwargs)
        return [
            entry
            for address in addresses
            for entry in real(address, port, type=socket.SOCK_STREAM, flags=socket.AI_NUMERICHOST)
        ]

    monkeypatch.setattr(socket, "getaddrinfo", answer)


def rename_host(node, field):
    """The node's placement file names the other node by `node.example`, not by its address."""
    path = node["state"] / mgp.PLACEMENT_FILE
    data = json.loads(path.read_bytes())
    record = data[field][0] if field == "peers" else data[field]
    record["host"] = "node.example"
    path.write_text(json.dumps(data), encoding="utf-8")


@pytest.mark.parametrize(
    ("address", "local"),
    [
        ("127.0.0.1", True),
        ("192.168.1.20", True),
        ("169.254.3.4", True),
        ("100.64.0.1", True),
        ("100.127.255.254", True),
        ("::1", True),
        ("fe80::1%2", True),
        ("fd00::7", True),
        ("::ffff:10.0.0.4", True),
        ("100.128.0.1", False),
        ("8.8.8.8", False),
        ("::ffff:8.8.8.8", False),
        ("2606:4700::1", False),
        ("node.example", False),
    ],
)
def test_a_local_address_is_loopback_private_link_local_or_overlay(address, local):
    assert mgp.is_local_address(address) is local


def test_a_secondary_never_dials_a_primary_that_resolves_off_the_local_network(
    tmp_path, monkeypatch
):
    async def go():
        async with cluster(tmp_path) as c:
            rename_host(c.nodes["S"], "primary")
            # One answer is the real primary: a dialler that tried the list in order would reach it.
            resolve_to(monkeypatch, "127.0.0.1", "8.8.8.8")
            answer = await refused_at(c.nodes["S"], BOB)
            assert answer.startswith(b"HTTP/1.1 502")
            assert b"placement_refused" in answer
            assert not c.nodes["P"]["app"].heads and not c.nodes["S"]["app"].heads
            resolve_to(monkeypatch, "127.0.0.1")
            _, writer, head = await attach_at(c.nodes["S"], BOB)
            writer.close()
            assert status(head) == 101

    run(go())


def test_a_placed_session_is_not_carried_to_a_node_that_moved_off_the_local_network(
    tmp_path, monkeypatch
):
    async def go():
        async with cluster(tmp_path) as c:
            rename_host(c.nodes["P"], "peers")
            resolve_to(monkeypatch, "127.0.0.1")
            placement = c.nodes["P"]["gate"].placement
            placement.remember_last("bob", "S")
            config = placement.config()
            assert await placement.report(config, config.peers["S"]) is not None  # kept 5 s
            resolve_to(monkeypatch, "127.0.0.1", "8.8.8.8")
            answer = await refused_at(c.nodes["P"], BOB)
            assert answer.startswith(b"HTTP/1.1 502")
            assert not c.nodes["S"]["app"].heads

    run(go())


def test_a_node_is_dialled_at_its_next_local_address_when_the_first_does_not_answer(
    tmp_path, monkeypatch
):
    async def go():
        async with cluster(tmp_path) as c:
            rename_host(c.nodes["P"], "peers")
            resolve_to(monkeypatch, "127.0.0.9", "127.0.0.1")
            c.nodes["P"]["gate"].placement.remember_last("bob", "S")
            _, writer, head = await attach_at(c.nodes["P"], BOB)
            writer.close()
            assert status(head) == 101
            assert len(c.nodes["S"]["app"].heads) == 1

    run(go())


# -- counts and model lists from another node or the file -----------------------------------------


@pytest.mark.parametrize("models", ["qwen", {"qwen": True}, ["qwen", 7]])
def test_a_malformed_model_list_serves_no_model(models):
    report = mgp.GatePlacement.read_report({"sessions": 0, "capacity": 4, "models": models})
    assert report is not None
    assert not view("S", models=report["models"]).serves("qwen")
    assert view("S", models=None).serves("qwen")


@pytest.mark.parametrize("field", ["sessions", "capacity"])
def test_a_count_no_node_can_have_makes_the_report_unusable(field):
    counts = {"sessions": 0, "capacity": 4, field: 10**400}
    assert mgp.GatePlacement.read_report(counts) is None


def test_a_capacity_no_node_can_have_makes_the_file_unusable():
    base = {"node_id": "P", "role": "primary"}
    assert mgp.GatePlacement.parse({**base, "capacity": mgp.MAX_COUNT}) is not None
    assert mgp.GatePlacement.parse({**base, "capacity": mgp.MAX_COUNT + 1}) is None
    # The file Admin writes for a rule names no capacity: no session limit, and still usable.
    rules_only = mgp.GatePlacement.parse({**base, mgp.GENERATED_KEY: mgp.GENERATED_BY})
    assert rules_only is not None and rules_only.capacity == mgp.MAX_COUNT
