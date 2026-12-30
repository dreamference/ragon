"""Who a primary's ticket for a paired host lets in, and where an attach goes without that host.

specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.2 and §7.4. A primary and a secondary gate run on
loopback with a stand-in host linked to the primary, as in `test_model_gate_placement.py`.
"""

import json

import pytest
from test_model_gate_placement import (
    CONTROLLER,
    OWNER,
    attach_at,
    cluster,
    linked_relay,
    refused_at,
    relay_switch,
    run,
    say,
    status,
    ticket_header,
)

from dreamference.vllm_server import model_gate_placement as mgp

KEY = "ab" * 32
REQUEST = {"id": 8, "method": "thread/list"}
ANSWER = {"id": 8, "result": {"m": "thread/list"}}


def pair(control, record):
    """Pairs the linked host with its owner's account."""
    code = control.hosts.pair(record, {})["pairing_code"]
    control.hosts.claim(OWNER, {"pairing_code": code})


def ticket(c, owner, server_id):
    """The header of a ticket the primary issued to its secondary for one host."""
    placement = c.nodes["P"]["gate"].placement
    decision = placement.relay_ticket(placement.config(), "S", owner, server_id)
    return ticket_header(decision.ticket)


async def answer_at(node, bearer, extra=b""):
    """What a session attached at this node answers to one request."""
    reader, writer, head = await attach_at(node, bearer, extra)
    try:
        assert status(head) == 101
        return json.loads((await say(reader, writer, json.dumps(REQUEST).encode()))[1])
    finally:
        writer.close()
        await writer.wait_closed()


@pytest.mark.parametrize("case", ["other-account", "unknown", "unpaired"])
def test_a_ticket_reaches_only_a_paired_host_of_its_own_account(tmp_path, monkeypatch, case):
    async def go():
        async with cluster(tmp_path) as c, linked_relay(c, monkeypatch) as (control, record, host):
            relay_switch(c.nodes["P"], "true")
            if case != "unpaired":
                pair(control, record)
            header = ticket(
                c,
                "other-owner" if case == "other-account" else OWNER.sub,
                "nobody" if case == "unknown" else record.server_id,
            )
            assert status(await refused_at(c.nodes["P"], None, header)) == 503
            assert host.seen == [] and c.frames("P") == c.frames("S") == []

    run(go())


def test_a_ticket_for_a_paired_host_works_once_and_needs_no_bearer(tmp_path, monkeypatch):
    async def go():
        async with cluster(tmp_path) as c, linked_relay(c, monkeypatch) as (control, record, host):
            relay_switch(c.nodes["P"], "true")
            pair(control, record)
            header = ticket(c, OWNER.sub, record.server_id)
            assert await answer_at(c.nodes["P"], None, header) == ANSWER
            assert status(await refused_at(c.nodes["P"], None, header)) == 401
            assert host.seen == [REQUEST]

    run(go())


@pytest.mark.parametrize("origin", ["P", "S"])
def test_a_paired_host_is_the_place_only_while_it_is_linked(tmp_path, monkeypatch, origin):
    async def go():
        async with cluster(tmp_path) as c, linked_relay(c, monkeypatch) as (control, record, host):
            relay_switch(c.nodes["P"], "true")
            pair(control, record)
            assert await answer_at(c.nodes[origin], CONTROLLER) == ANSWER
            control.hosts.touch(record.server_id, connected=False)
            assert await answer_at(c.nodes[origin], CONTROLLER) == REQUEST  # a node's own echo
            control.hosts.touch(record.server_id, connected=True)
            assert await answer_at(c.nodes[origin], CONTROLLER) == ANSWER
            assert host.seen == [REQUEST, REQUEST]

    run(go())


def accounts_lookup_fails(c, control, monkeypatch):
    """The admission still knows the owner's account; the relay's own lookup gets no answer."""

    async def unanswered(_bearer):
        raise OSError("accounts service timed out")

    for node in c.nodes.values():
        auth = node["gate"].auth
        check = auth.check_credential

        async def admitted(bearer, headers, check=check):
            return {**await check(bearer, headers), "sub": OWNER.sub}

        monkeypatch.setattr(auth, "check_credential", admitted)
    monkeypatch.setattr(control, "identify", unanswered)
    monkeypatch.setattr(control.hosts, "identify", unanswered)


@pytest.mark.parametrize(("origin", "switch"), [("P", "true"), ("S", "true"), ("P", "false")])
def test_a_linked_host_stays_first_when_controller_identity_lookup_fails(
    tmp_path, monkeypatch, origin, switch
):
    async def go():
        async with cluster(tmp_path) as c, linked_relay(c, monkeypatch) as (control, record, host):
            relay_switch(c.nodes["P"], switch)
            if switch == "true":  # Without the switch a linked host needs no pairing.
                pair(control, record)
            accounts_lookup_fails(c, control, monkeypatch)
            assert await answer_at(c.nodes[origin], CONTROLLER) == ANSWER
            assert host.seen == [REQUEST]

    run(go())


@pytest.mark.parametrize("header", ["Ragon-Watch", "Ragon-Paired-Client"])
def test_a_watch_and_a_devices_grant_still_need_the_relays_own_lookup(
    tmp_path, monkeypatch, header
):
    async def go():
        async with cluster(tmp_path) as c, linked_relay(c, monkeypatch) as (control, record, host):
            relay_switch(c.nodes["P"], "true")
            code = control.hosts.pair(record, {})["pairing_code"]
            device = control.hosts.claim(OWNER, {"pairing_code": code}).get("client_token", "none")
            accounts_lookup_fails(c, control, monkeypatch)
            value = record.server_id if header == "Ragon-Watch" else device
            extra = f"{header}: {value}\r\n".encode()
            assert status(await refused_at(c.nodes["P"], CONTROLLER, extra)) == 403
            assert host.seen == []

    run(go())


@pytest.mark.parametrize("switch", ["true", "false"])
def test_a_credential_that_the_relays_lookup_refuses_reaches_no_linked_host(
    tmp_path, monkeypatch, switch
):
    async def go():
        async with cluster(tmp_path) as c, linked_relay(c, monkeypatch) as (control, record, host):
            relay_switch(c.nodes["P"], switch)
            pair(control, record)
            accounts_lookup_fails(c, control, monkeypatch)

            async def refused(_bearer):
                return None

            monkeypatch.setattr(control, "identify", refused)
            monkeypatch.setattr(control.hosts, "identify", refused)
            assert await answer_at(c.nodes["P"], CONTROLLER) == REQUEST  # the node's own echo
            assert host.seen == []

    run(go())


@pytest.mark.parametrize("node_id", ["relay:x", "relay:"])
def test_no_node_can_carry_a_name_that_reads_as_a_paired_host(node_id):
    def parsed(own, peer):
        record = {"node_id": peer, "host": "h", "port": 1, "ca_file": "c", "key": KEY}
        return mgp.GatePlacement.parse({"node_id": own, "role": "primary", "peers": [record]})

    assert parsed("P", "S") is not None
    assert parsed("P", node_id) is None
    assert parsed(node_id, "S") is None
