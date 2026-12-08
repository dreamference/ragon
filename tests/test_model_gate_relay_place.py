"""A relayed host as a place target, and ticketed attaches to it (REMOTE_SESSIONS spec §7.2, §7.4).

The rule's unit tests need nothing. The cluster tests run a primary and a secondary gate on loopback
(as `test_model_gate_placement.py` does) with the relay on at the primary and a stand-in for Codex's
host (as `test_model_gate_relay.py` does) linked to the primary. No network beyond loopback, no
account service, no model, no real Codex.
"""

import asyncio
import contextlib
import json
import time

import pytest
from test_model_gate_placement import (
    ALICE,
    BOB,
    KEY,
    Cluster,
    attach_at,
    refused_at,
    run,
    ticket_header,
)
from test_model_gate_relay import INIT, Controller, Host, paired_host, until
from test_model_gate_session_ws import status

from dreamference.vllm_server import model_gate_placement as mgp
from dreamference.vllm_server import model_gate_relay as mgr
from dreamference.vllm_server.model_gate_service import ModelGateService


@pytest.fixture(autouse=True)
def quiet(monkeypatch):
    lines: list[str] = []
    monkeypatch.setattr(ModelGateService, "log", classmethod(lambda cls, line: lines.append(line)))
    return lines


def view(node_id, **kw):
    base = {"primary": False, "up": True, "room": True, "load": 0.0, "models": None}
    return mgp.View(node_id, **{**base, **kw})


def relay_view(server_id, **kw):
    return view(mgp.RELAY_PREFIX + server_id, relay=True, **kw)


# -- the rule: a relayed host is one more target ----------------------------------------------------


def test_a_linked_relayed_host_is_the_first_choice_before_every_node():
    nodes = [view("P", primary=True), view("S"), relay_view("h1")]
    assert mgp.Rule.choose("S", nodes).node_id == "relay:h1"  # even over the last node
    assert mgp.Rule.choose(None, nodes).node_id == "relay:h1"


def test_the_least_loaded_relayed_host_wins_and_ties_keep_the_given_order():
    nodes = [relay_view("a", load=0.5), relay_view("b", load=0.125), relay_view("c", load=0.125)]
    assert mgp.Rule.choose(None, nodes).node_id == "relay:b"


def test_a_relayed_host_that_is_down_or_not_serving_the_model_is_not_chosen():
    primary = view("P", primary=True)
    assert mgp.Rule.choose(None, [relay_view("h", up=False), primary]).node_id == "P"
    assert mgp.Rule.choose(None, [relay_view("h", models=["other"]), primary], "m").node_id == "P"
    assert mgp.Rule.choose(None, [relay_view("h", models=["m"]), primary], "m").node_id == "relay:h"


def test_a_relayed_host_is_never_the_last_node_and_the_ordinary_steps_are_unchanged():
    nodes = [view("P", primary=True, room=False), view("S", load=0.5), relay_view("h", up=False)]
    assert mgp.Rule.choose("relay:h", nodes).node_id == "S"  # not "previous", and not primary
    assert mgp.Rule.choose(None, [relay_view("h", up=False)]) is None


# -- two gates and a host -----------------------------------------------------------------------------


@contextlib.asynccontextmanager
async def relayed(tmp_path, relay_on=True):
    cluster = await Cluster(tmp_path).start()
    cluster.write_config()
    if relay_on:
        (cluster.nodes["P"]["state"] / mgr.RELAY_FILE).write_text(json.dumps({"enabled": True}))
    try:
        yield cluster
    finally:
        await cluster.stop()


def expect_refusal(answer, code, reason):
    assert answer.startswith(b"HTTP/1.1 503 "), answer[:60]
    assert reason.encode() in answer and code.encode() in answer


def test_an_attach_at_the_secondary_reaches_the_relayed_host_through_the_primary(tmp_path):
    async def go():
        async with relayed(tmp_path) as c:
            host = await paired_host(c.nodes["P"]["port"])
            controller = await Controller.attach(c.nodes["S"]["port"])
            reply = await controller.initialize()
            await controller.send({"id": 7, "method": "thread/list", "params": {"limit": 3}})
            answer = await controller.recv()
            return controller.head, reply, answer, host, c.frames("P"), c.frames("S")

    head, reply, answer, host, primary_app, secondary_app = run(go())
    assert head.startswith(b"HTTP/1.1 101 ")
    assert reply["id"] == 1 and answer["id"] == 7
    assert [m.get("method") for m in host.messages()] == [
        "initialize",
        "initialized",
        "thread/list",
    ]
    assert primary_app == [] and secondary_app == []  # no app-server served it


def test_an_account_without_a_paired_host_is_placed_as_before(tmp_path):
    async def go():
        async with relayed(tmp_path) as c:
            host = await paired_host(c.nodes["P"]["port"])  # alice's
            _reader, writer, head = await attach_at(c.nodes["S"], BOB)
            writer.close()
            return head, host.received, c.frames("P")

    head, received, _ = run(go())
    assert head.startswith(b"HTTP/1.1 101 ") and received == []


def test_the_relay_off_at_the_primary_places_a_secondary_attach_as_before(tmp_path):
    async def go():
        async with relayed(tmp_path, relay_on=False) as c:
            _reader, writer, head = await attach_at(c.nodes["S"], ALICE)
            writer.write(b"")
            writer.close()
            return head

    assert run(go()).startswith(b"HTTP/1.1 101 ")


def test_a_ticketed_relay_attach_works_once_and_needs_no_bearer(tmp_path):
    async def go():
        async with relayed(tmp_path) as c:
            host = await paired_host(c.nodes["P"]["port"])
            placement = c.nodes["P"]["gate"].placement
            token = placement.issue(
                KEY,
                {"aud": "P", "sub": "alice", "iss": "S", "to": mgp.RELAY_PREFIX + host.server_id},
            )
            controller = Controller(*await attach_at(c.nodes["P"], None, ticket_header(token)))
            reply = await controller.initialize()
            await until(lambda: len(host.of_type("client_message")) >= 2)
            again = await refused_at(c.nodes["P"], None, ticket_header(token))
            return controller.head, reply, again, host

    head, reply, again, host = run(go())
    assert head.startswith(b"HTTP/1.1 101 ") and reply["id"] == 1
    assert status(again) == 401
    assert len(host.of_type("client_message")) == 2


def ticket_for(c, account, server_id, via="S"):
    return c.nodes["P"]["gate"].placement.issue(
        KEY, {"aud": "P", "sub": account, "iss": via, "to": mgp.RELAY_PREFIX + server_id}
    )


def test_a_ticket_never_bridges_to_a_host_of_another_account(tmp_path):
    async def go():
        async with relayed(tmp_path) as c:
            host = await paired_host(c.nodes["P"]["port"])  # alice's
            token = ticket_for(c, "bob", host.server_id)
            answer = await refused_at(c.nodes["P"], None, ticket_header(token))
            return answer, host.received

    answer, received = run(go())
    expect_refusal(answer, "host_unavailable", "not linked")
    assert received == []


def test_a_ticket_for_an_unknown_unpaired_or_unlinked_host_is_refused(tmp_path):
    async def go():
        async with relayed(tmp_path) as c:
            port = c.nodes["P"]["port"]
            unpaired = Host(port)
            await unpaired.enroll()
            await unpaired.link()
            down = await paired_host(port, installation="inst-2")
            await down.drop()
            answers = []
            for server_id in ("nobody", unpaired.server_id, down.server_id):
                token = ticket_for(c, "alice", server_id)
                answers.append(await refused_at(c.nodes["P"], None, ticket_header(token)))
            return answers

    for answer in run(go()):
        expect_refusal(answer, "host_unavailable", "not linked")


def test_a_ticket_after_a_revoke_is_refused(tmp_path):
    async def go():
        async with relayed(tmp_path) as c:
            host = await paired_host(c.nodes["P"]["port"])
            code, _ = await relay_call(c, mgr.REVOKE_PATH, {"server_id": host.server_id})
            token = ticket_for(c, "alice", host.server_id)
            return code, await refused_at(c.nodes["P"], None, ticket_header(token))

    code, answer = run(go())
    assert code == 200
    expect_refusal(answer, "host_unavailable", "not linked")


async def relay_call(c, path, body):
    from test_model_gate_relay import http

    return await http(c.nodes["P"]["port"], "POST", path, ALICE, body)


def test_a_ticket_for_a_relayed_host_is_refused_when_the_relay_is_off_or_unusable(tmp_path):
    async def go():
        async with relayed(tmp_path) as c:
            host = await paired_host(c.nodes["P"]["port"])
            state = c.nodes["P"]["state"]
            (state / mgr.RELAY_FILE).write_text(json.dumps({"enabled": False}))
            off = await refused_at(
                c.nodes["P"], None, ticket_header(ticket_for(c, "alice", host.server_id))
            )
            (state / mgr.RELAY_FILE).write_text("{broken")
            bad = await refused_at(
                c.nodes["P"], None, ticket_header(ticket_for(c, "alice", host.server_id))
            )
            return off, bad

    off, bad = run(go())
    expect_refusal(off, "host_unavailable", "not linked")
    assert bad.startswith(b"HTTP/1.1 503 ") and b"relay_unusable" in bad


def test_a_secondary_never_accepts_a_ticket_that_names_a_relayed_host(tmp_path):
    async def go():
        async with relayed(tmp_path) as c:
            token = mgp.Ticket.mint(
                KEY, {"aud": "S", "sub": "alice", "to": "relay:abc"}, time.time(), 30.0
            )[0]
            return await refused_at(c.nodes["S"], None, ticket_header(token))

    assert status(run(go())) == 401


def test_a_dropped_stream_with_its_host_down_is_refused_at_the_secondary_not_served_elsewhere(
    tmp_path,
):
    async def go():
        async with relayed(tmp_path) as c:
            host = await paired_host(c.nodes["P"]["port"])
            controller = await Controller.attach(c.nodes["S"]["port"])
            await controller.initialize()
            controller.drop()
            await asyncio.sleep(0.1)
            await host.drop()
            await asyncio.sleep(0.1)
            answer = await refused_at(c.nodes["S"], ALICE)
            return answer, c.frames("P"), c.frames("S")

    answer, primary_app, secondary_app = run(go())
    # the primary says host_unavailable; the secondary relays any refusal as placement_refused
    assert answer.startswith(b"HTTP/1.1 503 ") and b"placement_refused" in answer
    assert primary_app == [] and secondary_app == []


def test_a_controller_that_returns_through_the_secondary_keeps_its_stream(tmp_path):
    async def go():
        async with relayed(tmp_path) as c:
            host = await paired_host(c.nodes["P"]["port"])
            first = await Controller.attach(c.nodes["S"]["port"])
            await first.initialize()
            first.drop()
            await asyncio.sleep(0.1)
            back = await Controller.attach(c.nodes["S"]["port"])
            await back.send({"id": 21, "method": "thread/list"})
            answer = await back.recv()
            streams = {(m["client_id"], m["stream_id"]) for m in host.of_type("client_message")}
            return answer, streams

    answer, streams = run(go())
    assert answer["id"] == 21 and len(streams) == 1


def test_the_primary_picks_the_least_loaded_of_an_accounts_hosts(tmp_path):
    async def go():
        async with relayed(tmp_path) as c:
            port = c.nodes["P"]["port"]
            one = await paired_host(port, installation="inst-1")
            two = await paired_host(port, installation="inst-2")
            first = await Controller.attach(port)
            await first.initialize()
            await until(lambda: one.messages() or two.messages())
            busy = one if one.messages() else two
            idle = two if busy is one else one
            second = await Controller.attach(c.nodes["S"]["port"])
            await second.send(INIT)
            await second.recv()
            return busy, idle

    busy, idle = run(go())
    assert [m.get("method") for m in idle.messages()] == ["initialize"]
    assert [m.get("method") for m in busy.messages()] == ["initialize", "initialized"]


def test_the_place_call_for_a_relayed_host_names_the_primary_and_a_ticket(tmp_path):
    async def go():
        async with relayed(tmp_path) as c:
            await paired_host(c.nodes["P"]["port"])
            placement = c.nodes["P"]["gate"].placement
            config = placement.config()
            views = [relay_view("h1")]
            ticketed = await placement.place(config, "alice", {}, "S", views)
            direct = await placement.place(config, "alice", {}, None, views)
            unknown = await placement.place(config, "alice", {}, "Z", views)
            return ticketed, direct, unknown

    ticketed, direct, unknown = run(go())
    assert ticketed.kind == mgp.FORWARD and ticketed.ticket
    assert direct.kind == mgp.RELAY and direct.host == "h1"
    assert unknown.kind == mgp.REFUSE and unknown.status == 503


# -- an attach at the primary goes through the rule too ----------------------------------------------


def test_an_attach_at_the_primary_with_placement_is_placed_by_the_rule(tmp_path, monkeypatch):
    seen: list[list[str]] = []
    real = mgp.Rule.choose.__func__

    def spy(cls, last, nodes, model=None):
        seen.append([n.node_id for n in nodes if n.relay])
        return real(cls, last, nodes, model)

    monkeypatch.setattr(mgp.Rule, "choose", classmethod(spy))

    async def go():
        async with relayed(tmp_path) as c:
            host = await paired_host(c.nodes["P"]["port"])
            controller = await Controller.attach(c.nodes["P"]["port"])
            reply = await controller.initialize()
            await until(lambda: len(host.messages()) >= 2)
            return host, reply, c.frames("P")

    host, reply, primary_app = run(go())
    assert seen and seen[-1] == [mgp.RELAY_PREFIX + host.server_id]
    assert reply["id"] == 1 and primary_app == []
    assert [m.get("method") for m in host.messages()] == ["initialize", "initialized"]


def test_an_attach_at_the_primary_with_placement_refuses_as_the_direct_bridge_does(tmp_path):
    async def go():
        async with relayed(tmp_path) as c:
            port = c.nodes["P"]["port"]
            host = await paired_host(port)
            first = await Controller.attach(port)
            await first.initialize()
            first.drop()
            await asyncio.sleep(0.1)
            await host.drop()
            await asyncio.sleep(0.1)
            down = await refused_at(c.nodes["P"], ALICE)
            (c.nodes["P"]["state"] / mgr.RELAY_FILE).write_text("{broken")
            unusable = await refused_at(c.nodes["P"], ALICE)
            return down, unusable, c.frames("P")

    down, unusable, primary_app = run(go())
    expect_refusal(down, "host_unavailable", "not linked")
    assert unusable.startswith(b"HTTP/1.1 503 ") and b"relay_unusable" in unusable
    assert primary_app == []


@pytest.mark.parametrize("node_id", ["relay:x", "relay:"])
def test_a_node_whose_id_looks_like_a_relayed_host_is_not_configured(node_id):
    peer = {"node_id": node_id, "host": "h", "port": 1, "ca_file": "c", "key": KEY.hex()}
    assert mgp.GatePlacement.parse({"node_id": "P", "role": "primary", "peers": [peer]}) is None
    assert mgp.GatePlacement.parse({"node_id": node_id, "role": "primary"}) is None
