"""AX1 follow-up: the gate routes for placed automation runs (review N1), against stand-ins.

Part one drives the route logic directly with two stand-in nodes whose calls reach each other's
handlers in process. Part two goes through two real gates (self-made CAs on localhost, no outside
network, no account service beyond a stand-in) and a stand-in scheduler that records what it is
given.
"""

import asyncio
import json

import pytest
from test_automation_placement import KEYS, ONE, PRIMARY, REPO, TWO, Cluster
from test_model_gate_placement import ALICE, BOB, KEY, cluster, node_call, run
from test_model_gate_session_ws import body, status

from dreamference.vllm_server import model_gate_placement as mgp

OTHER = "git@example.invalid:team/other.git"


def payload(origin=ONE, run_id="run-1"):
    return {
        "from": origin,
        "run_id": run_id,
        "id": "daily",
        "cwds": [REPO],
        "model": None,
        "create": {"id": "daily", "prompt": "p"},
    }


def request(origin=ONE, **more):
    return {
        "automation": "daily",
        "run": "run-1",
        "repos": [REPO],
        "payload": payload(origin),
        **more,
    }


class Nodes(Cluster):
    """The stand-in cluster with the routes' logic behind every node call."""

    def __init__(self, tmp_path, repos, accounts=("alice",), allow=True, **more):
        super().__init__(tmp_path, repos, **more)
        for config in self.configs.values():
            config.allow_placed_runs = allow
        self.configs[PRIMARY].peers[ONE].accounts = list(accounts)
        self.configs[PRIMARY].peers[TWO].accounts = None
        self.scheduler = {ONE: [], TWO: []}

    def make_call(self, caller):
        async def call(tgt, method, path, body, signer, bearer):
            node = tgt.node_id
            if node in self.down:
                raise OSError("down")
            if path == mgp.STATUS_PATH:
                return 200, {"sessions": 0, "capacity": 12}
            doc = json.loads(body)
            auto = mgp.AutomationPlacement(self.gates[node], self.deliver_to(node))
            if path == mgp.RUN_PATH:
                return await auto.answer_run(self.configs[node], caller, doc)
            return await auto.answer_place(self.configs[node], caller, None, doc)

        return call

    def deliver_to(self, node):
        async def deliver(doc):
            self.scheduler.setdefault(node, []).append(doc)
            return True

        return deliver

    def auto(self, node):
        return mgp.AutomationPlacement(self.gates[node], self.deliver_to(node))


def asked(nodes, node=ONE, **more):
    doc = {**request(node), "account": "alice", **more}
    return asyncio.run(nodes.auto(node).answer_ask(nodes.configs[node], doc))


def test_the_ticket_binds_the_owner_and_the_payload_hash(tmp_path):
    nodes = Nodes(tmp_path, {PRIMARY: [OTHER], ONE: [OTHER], TWO: [REPO]})
    status_, answer = asked(nodes)
    assert (status_, answer) == (200, {"outcome": "placed", "node": TWO})
    [got] = nodes.scheduler[TWO]
    assert got == payload()


def test_a_ticket_does_not_carry_a_changed_payload(tmp_path):
    nodes = Nodes(tmp_path, {PRIMARY: [OTHER], ONE: [OTHER], TWO: [REPO]})
    primary = nodes.auto(PRIMARY)
    config = nodes.configs[PRIMARY]
    ticket = nodes.gates[PRIMARY].issue(
        KEYS[TWO],
        {
            "aud": TWO,
            "sub": "alice",
            "aut": "daily",
            "run": "run-1",
            "own": ONE,
            "ph": primary.payload_hash(payload()),
        },
    )
    swapped = {**payload(), "create": {"id": "daily", "prompt": "rm -rf"}}
    secondary = nodes.auto(TWO)
    doc = {"ticket": ticket, "automation": "daily", "run": "run-1", "payload": swapped}
    assert secondary.accept(nodes.configs[TWO], doc) is None
    doc["payload"] = payload()
    assert secondary.accept(nodes.configs[TWO], doc)["owner"] == ONE
    assert config.role == mgp.PRIMARY


@pytest.mark.parametrize("claims", [{}, {"own": ONE}, {"ph": "x"}])
def test_a_ticket_without_an_owner_and_a_hash_is_refused(tmp_path, claims):
    nodes = Nodes(tmp_path, {PRIMARY: [OTHER], ONE: [OTHER], TWO: [REPO]})
    ticket = nodes.gates[PRIMARY].issue(
        KEYS[TWO], {"aud": TWO, "sub": "alice", "aut": "daily", "run": "run-1", **claims}
    )
    doc = {"ticket": ticket, "automation": "daily", "run": "run-1", "payload": payload()}
    assert nodes.auto(TWO).accept(nodes.configs[TWO], doc) is None


def place(nodes, caller=ONE, asker=None, **more):
    doc = {**request(caller), **more}
    return asyncio.run(nodes.auto(PRIMARY).answer_place(nodes.configs[PRIMARY], caller, asker, doc))


def test_the_user_is_the_authenticated_asker_not_the_body(tmp_path):
    nodes = Nodes(tmp_path, {PRIMARY: [OTHER], ONE: [OTHER], TWO: [REPO]})
    assert place(nodes, asker="bob", account="alice")[0] == 403
    assert place(nodes, asker="bob")[0] == 200
    assert place(nodes, asker="alice", account="alice")[0] == 200


def test_without_a_bearer_the_account_must_be_one_the_node_may_place_for(tmp_path):
    nodes = Nodes(tmp_path, {PRIMARY: [OTHER], ONE: [OTHER], TWO: [REPO]})
    assert place(nodes, account="alice")[0] == 200
    assert place(nodes, account="bob")[0] == 403
    assert place(nodes)[0] == 403
    nodes.configs[PRIMARY].peers[ONE].accounts = None
    assert place(nodes, account="alice")[0] == 403


def test_the_owner_is_the_node_whose_key_signed_not_the_one_the_body_names(tmp_path):
    nodes = Nodes(tmp_path, {PRIMARY: [OTHER], ONE: [OTHER], TWO: [REPO]})
    doc = {**request(TWO), "account": "alice"}  # the body claims the run is S2's
    got = asyncio.run(nodes.auto(PRIMARY).answer_place(nodes.configs[PRIMARY], ONE, None, doc))
    assert got[0] == 403
    other = {**request(ONE), "payload": {**payload(ONE), "run_id": "other"}, "account": "alice"}
    got = asyncio.run(nodes.auto(PRIMARY).answer_place(nodes.configs[PRIMARY], ONE, None, other))
    assert got[0] == 403
    assert nodes.scheduler[TWO] == []


def test_placed_runs_are_off_unless_the_file_says_true(tmp_path):
    nodes = Nodes(tmp_path, {PRIMARY: [OTHER], ONE: [OTHER], TWO: [REPO]}, allow=False)
    assert place(nodes, asker="alice")[0] == 403
    assert asked(nodes) == (200, {"outcome": "unreachable"})
    assert mgp.GatePlacement.parse({"node_id": "x", "role": "primary"}).allow_placed_runs is False
    for value in ("true", 1, None):
        doc = {"node_id": "x", "role": "primary", "allow_placed_runs": value}
        assert mgp.GatePlacement.parse(doc).allow_placed_runs is False
    doc = {"node_id": "x", "role": "primary", "allow_placed_runs": True}
    assert mgp.GatePlacement.parse(doc).allow_placed_runs is True


def run_at(nodes, caller, doc, node=TWO):
    return asyncio.run(nodes.auto(node).answer_run(nodes.configs[node], caller, doc))


def test_a_run_is_taken_from_the_primary_only_and_only_for_its_owner(tmp_path):
    nodes = Nodes(tmp_path, {PRIMARY: [OTHER], ONE: [OTHER], TWO: [REPO]})
    ticket = nodes.gates[PRIMARY].issue(
        KEYS[TWO],
        {
            "aud": TWO,
            "sub": "alice",
            "aut": "daily",
            "run": "run-1",
            "own": ONE,
            "ph": mgp.AutomationPlacement.payload_hash(payload(TWO)),
        },
    )
    doc = {"ticket": ticket, "automation": "daily", "run": "run-1", "payload": payload(TWO)}
    assert run_at(nodes, PRIMARY, doc)[0] == 403  # payload origin is not the owner
    assert nodes.scheduler[TWO] == []
    assert run_at(nodes, ONE, doc)[0] == 403  # only the primary hands a run on


def test_a_secondary_with_placed_runs_off_takes_nothing(tmp_path):
    nodes = Nodes(tmp_path, {PRIMARY: [OTHER], ONE: [OTHER], TWO: [REPO]})
    nodes.configs[TWO].allow_placed_runs = False
    assert run_at(nodes, PRIMARY, {"ticket": "x"})[0] == 403


def test_the_ask_maps_every_answer_and_never_says_local_by_doubt(tmp_path):
    nodes = Nodes(tmp_path, {PRIMARY: [OTHER], ONE: [REPO], TWO: [OTHER]})
    assert asked(nodes)[1] == {"outcome": "local"}
    nodes = Nodes(_sub(tmp_path, "c"), {PRIMARY: None, ONE: None, TWO: None})
    assert asked(nodes)[1] == {
        "outcome": "refused",
        "reason": "no node holds the repository",
    }
    down = Nodes(
        _sub(tmp_path, "d"), {PRIMARY: [REPO], ONE: [OTHER], TWO: [OTHER]}, down=(PRIMARY,)
    )
    assert asked(down)[1] == {"outcome": "unreachable"}
    bad = Nodes(_sub(tmp_path, "e"), {PRIMARY: [REPO], ONE: [OTHER], TWO: [OTHER]})
    assert asked(bad, account="a/b")[0] == 400
    unknown = Nodes(_sub(tmp_path, "f"), {PRIMARY: [REPO], ONE: [OTHER], TWO: [OTHER]}, accounts=())
    assert asked(unknown)[1]["outcome"] == "refused"


def _sub(tmp_path, name):
    path = tmp_path / name
    path.mkdir()
    return path


def test_the_inventory_is_written_into_placement_json_and_the_primary_reads_it(tmp_path):
    state = tmp_path / "s"
    state.mkdir()
    doc = {
        "node_id": "S1",
        "role": "secondary",
        "key": KEYS[ONE].hex(),
        "primary": {"node_id": "P", "host": "h", "port": 9, "ca_file": "/x"},
    }
    (state / "placement.json").write_text(json.dumps(doc))
    gate = mgp.GatePlacement(str(state))
    assert gate.record_inventory([REPO, REPO, OTHER]) is True
    saved = json.loads((state / "placement.json").read_text())
    assert saved["repos"] == sorted([REPO, OTHER]) and saved["key"] == doc["key"]
    assert (state / "placement.json").stat().st_mode & 0o077 == 0
    assert gate.config().repos == sorted([REPO, OTHER])
    assert gate.status_document(gate.config())["repos"] == sorted([REPO, OTHER])
    for bad in ("x", [1], [""], ["a\nb"], ["x"] * 300, None):
        assert gate.record_inventory(bad) is False
    assert json.loads((state / "placement.json").read_text())["repos"] == sorted([REPO, OTHER])
    assert mgp.GatePlacement(str(tmp_path / "none")).record_inventory([REPO]) is False
    # the primary takes a reported inventory; a configured one wins; a bad one holds nothing
    assert mgp.GatePlacement.read_report({"sessions": 0, "capacity": 1, "repos": [REPO]})[
        "repos"
    ] == [REPO]
    assert (
        mgp.GatePlacement.read_report({"sessions": 0, "capacity": 1, "repos": [3]})["repos"] is None
    )


def test_the_primary_places_by_the_inventory_a_node_reported(tmp_path):
    class Reporting(Nodes):
        def make_call(self, caller):
            inner = super().make_call(caller)

            async def call(tgt, method, path, body, signer, bearer):
                if path == mgp.STATUS_PATH:
                    repos = [REPO] if tgt.node_id == TWO else [OTHER]
                    return 200, {"sessions": 0, "capacity": 12, "repos": repos}
                return await inner(tgt, method, path, body, signer, bearer)

            return call

    nodes = Reporting(tmp_path, {PRIMARY: [OTHER], ONE: None, TWO: None})
    assert asked(nodes)[1] == {"outcome": "placed", "node": TWO}


# -- through two real gates ---------------------------------------------------------------


class Scheduler:
    """A stand-in for a node's scheduler: records the posted body, answers 202."""

    def __init__(self, answer=b"HTTP/1.1 202 Accepted\r\n\r\n"):
        self.bodies, self.answer = [], answer

    async def start(self):
        async def handle(reader, writer):
            head = await reader.readuntil(b"\r\n\r\n")
            size = int(head.lower().split(b"content-length: ")[1].split(b"\r\n")[0])
            self.bodies.append(json.loads(await reader.readexactly(size)))
            writer.write(self.answer)
            await writer.drain()
            writer.close()

        self.server = await asyncio.start_server(handle, "127.0.0.1", 0)
        return self.server.sockets[0].getsockname()[1]


def over_files(c, sched_port, **primary_more):
    for name, more in (("P", primary_more), ("S", {})):
        path = c.nodes[name]["state"] / mgp.PLACEMENT_FILE
        data = json.loads(path.read_text())
        data.update({"allow_placed_runs": True, **more})
        if name == "P":
            data["peers"][0]["accounts"] = ["alice"]
        path.write_text(json.dumps(data))
    return c


def test_end_to_end_the_secondary_asks_the_primary_which_takes_the_run_for_its_owner(tmp_path):
    async def go():
        scheduler = Scheduler()
        port = await scheduler.start()
        try:
            async with cluster(tmp_path) as c:
                over_files(c, port, scheduler_port=port, repos=[REPO])
                ask = {**request("S"), "account": "alice"}
                answer = await node_call(c, "S", "POST", mgp.ASK_PATH, ask, sign=False)
                return answer, scheduler.bodies
        finally:
            scheduler.server.close()

    answer, bodies = run(go())
    assert status(answer) == 200 and json.loads(body(answer)) == {"outcome": "placed", "node": "P"}
    assert bodies == [payload("S")]


def test_end_to_end_a_place_call_needs_a_signature_and_takes_the_user_from_the_bearer(tmp_path):
    async def go():
        scheduler = Scheduler()
        port = await scheduler.start()
        async with cluster(tmp_path) as c:
            over_files(c, port, scheduler_port=port, repos=[REPO])
            ok = await node_call(c, "P", "POST", mgp.AUTOMATION_PLACE_PATH, request("S"), ALICE)
            as_bob = await node_call(
                c, "P", "POST", mgp.AUTOMATION_PLACE_PATH, {**request("S"), "account": "alice"}, BOB
            )
            unsigned = await node_call(
                c, "P", "POST", mgp.AUTOMATION_PLACE_PATH, request("S"), ALICE, sign=False
            )
            wrong_key = await node_call(
                c, "P", "POST", mgp.AUTOMATION_PLACE_PATH, request("S"), ALICE, key=bytes(16)
            )
            plain_ask = await node_call(c, "P", "POST", mgp.RUN_PATH, request("S"), ALICE)
            return ok, as_bob, unsigned, wrong_key, plain_ask, scheduler.bodies

    ok, as_bob, unsigned, wrong_key, on_primary, bodies = run(go())
    assert status(ok) == 200 and json.loads(body(ok))["node"] == "P"
    assert status(as_bob) == 403
    assert status(unsigned) == 401 and status(wrong_key) == 401
    assert status(on_primary) == 403  # a primary takes no run
    assert bodies == [payload("S")]


def test_end_to_end_with_placed_runs_off_nothing_is_taken_and_ask_says_unreachable(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            ask = {**request("S"), "account": "alice"}
            off_ask = await node_call(c, "S", "POST", mgp.ASK_PATH, ask, sign=False)
            place_ = await node_call(c, "P", "POST", mgp.AUTOMATION_PLACE_PATH, request("S"), ALICE)
            return off_ask, place_

    off_ask, place_ = run(go())
    assert json.loads(body(off_ask)) == {"outcome": "unreachable"}
    assert status(place_) == 403


def test_end_to_end_the_local_routes_refuse_a_peer_that_is_not_loopback(tmp_path, monkeypatch):
    from dreamference.vllm_server.model_gate_service import ModelGateService

    monkeypatch.setattr(ModelGateService, "is_loopback", classmethod(lambda cls, peer: False))

    async def go():
        async with cluster(tmp_path) as c:
            over_files(c, 1)
            ask = {**request("S"), "account": "alice"}
            a = await node_call(c, "S", "POST", mgp.ASK_PATH, ask, sign=False)
            b = await node_call(c, "S", "POST", mgp.INVENTORY_PATH, {"repos": [REPO]}, sign=False)
            return a, b

    a, b = run(go())
    assert status(a) == 403 and status(b) == 403


def test_end_to_end_the_inventory_route_writes_the_file(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            answer = await node_call(
                c, "S", "POST", mgp.INVENTORY_PATH, {"repos": [REPO]}, sign=False
            )
            bad = await node_call(c, "S", "POST", mgp.INVENTORY_PATH, {"repos": "x"}, sign=False)
            return answer, bad, json.loads((c.nodes["S"]["state"] / "placement.json").read_text())

    answer, bad, saved = run(go())
    assert status(answer) == 200 and status(bad) == 400
    assert saved["repos"] == [REPO] and saved["key"]
    assert KEY.hex() == saved["key"]


@pytest.mark.parametrize(
    "change",
    [
        {"cwds": [OTHER]},
        {"cwds": [REPO, OTHER]},
        {"cwds": []},
        {"cwds": "x"},
        {"model": "other-model"},
        {"id": "weekly"},
    ],
)
def test_a_payload_that_disagrees_with_its_envelope_is_never_delivered(tmp_path, change):
    nodes = Nodes(tmp_path, {PRIMARY: [OTHER], ONE: [OTHER], TWO: [REPO]})
    bad = {**request(ONE), "payload": {**payload(ONE), **change}}
    got = asyncio.run(
        nodes.auto(PRIMARY).answer_place(nodes.configs[PRIMARY], ONE, "alice", dict(bad))
    )
    assert got[0] == 400
    got = asked(nodes, payload=bad["payload"])
    assert got[1]["outcome"] == "refused"
    missing = {k: v for k, v in payload(ONE).items() if k != "cwds"}
    assert asked(nodes, payload=missing)[1]["outcome"] == "refused"
    assert nodes.scheduler == {ONE: [], TWO: []}


def test_a_consistent_payload_is_still_placed(tmp_path):
    nodes = Nodes(tmp_path, {PRIMARY: [OTHER], ONE: [OTHER], TWO: [REPO]})
    assert asked(nodes)[1] == {"outcome": "placed", "node": TWO}


def test_the_inventory_write_never_reuses_or_follows_an_existing_staging_name(
    tmp_path, monkeypatch
):
    state = tmp_path / "s"
    state.mkdir()
    doc = {
        "node_id": "S1",
        "role": "secondary",
        "key": KEYS[ONE].hex(),
        "primary": {"node_id": "P", "host": "h", "port": 9, "ca_file": "/x"},
    }
    (state / "placement.json").write_text(json.dumps(doc))
    victim = tmp_path / "victim"
    victim.write_text("keep")
    # the old predictable names, pre-made as a link and as a file
    import os

    (state / f".placement.json.{os.getpid()}.tmp").symlink_to(victim)
    (state / ".placement.json.tmp").write_text("keep")
    gate = mgp.GatePlacement(str(state))
    assert gate.record_inventory([REPO]) is True
    assert victim.read_text() == "keep"
    assert (state / ".placement.json.tmp").read_text() == "keep"
    assert (state / f".placement.json.{os.getpid()}.tmp").is_symlink()
    # a failed write leaves no staging file behind and the old file intact
    before = {p.name for p in state.iterdir()}
    monkeypatch.setattr(mgp.json, "dumps", lambda *_a, **_k: (_ for _ in ()).throw(ValueError("x")))
    assert gate.record_inventory([OTHER]) is False
    assert {p.name for p in state.iterdir()} == before


def test_inventory_refuses_oversized_input_and_output_without_replacing_config(
    tmp_path, monkeypatch
):
    path = tmp_path / mgp.PLACEMENT_FILE
    contents = b'{"node_id":"test","role":"primary"}'
    path.write_bytes(contents)
    gate = mgp.GatePlacement(str(tmp_path))
    monkeypatch.setattr(mgp, "STATE_LIMIT", len(contents))
    assert gate.config() is not None
    assert not gate.record_inventory([REPO])
    assert path.read_bytes() == contents
    path.write_bytes(contents + b" ")
    assert gate.config() is None and gate.unusable
    assert not gate.record_inventory([])
    assert path.read_bytes() == contents + b" "


def test_inventory_refuses_a_link_and_preserves_a_replaced_config(tmp_path, monkeypatch):
    path = tmp_path / mgp.PLACEMENT_FILE
    original = tmp_path / "original"
    contents = b'{"node_id":"test","role":"primary"}'
    original.write_bytes(contents)
    path.symlink_to(original)
    gate = mgp.GatePlacement(str(tmp_path))
    assert gate.config() is None and gate.unusable
    assert not gate.record_inventory([REPO])
    assert path.is_symlink() and original.read_bytes() == contents

    path.unlink()
    path.write_bytes(contents)
    replacement = contents.replace(b"test", b"next")
    create = mgp.tempfile.mkstemp

    def change_config(**kwargs):
        fresh = tmp_path / "fresh"
        fresh.write_bytes(replacement)
        fresh.replace(path)
        return create(**kwargs)

    monkeypatch.setattr(mgp.tempfile, "mkstemp", change_config)
    assert not gate.record_inventory([REPO])
    assert path.read_bytes() == replacement
    assert sorted(p.name for p in tmp_path.iterdir()) == ["original", mgp.PLACEMENT_FILE]


def test_inventory_refuses_malformed_peers_without_writing(tmp_path):
    path = tmp_path / mgp.PLACEMENT_FILE
    contents = b'{"node_id":"test","role":"primary","peers":42}'
    path.write_bytes(contents)
    gate = mgp.GatePlacement(str(tmp_path))
    assert gate.config() is None and gate.unusable
    assert not gate.record_inventory([REPO])
    assert path.read_bytes() == contents


def test_a_run_goes_only_to_a_node_its_account_may_use(tmp_path):
    nodes = Nodes(tmp_path, {PRIMARY: [OTHER], ONE: [OTHER], TWO: [REPO]})
    rules = nodes.configs[PRIMARY].rules
    for closed in ({"accepts": False}, {"reservedUser": "bob"}, {"reservedGroup": "staff"}):
        rules[TWO] = closed
        assert asked(nodes)[1] == {"outcome": "refused", "reason": "no node holds the repository"}
    assert nodes.scheduler[TWO] == []
    for open_ in ({"accepts": True}, {"reservedUser": "alice"}):
        rules[TWO] = open_
        assert asked(nodes)[1] == {"outcome": "placed", "node": TWO}


def test_a_run_waits_out_maintenance_and_never_lands_on_a_node_that_admits_nothing(tmp_path):
    nodes = Nodes(tmp_path, {PRIMARY: [REPO], ONE: [OTHER], TWO: [OTHER]})
    nodes.gates[PRIMARY].admitting = lambda: False
    assert asked(nodes)[1] == {"outcome": "refused", "reason": "no node holds the repository"}
    nodes.gates[PRIMARY].admitting = lambda: True
    assert asked(nodes)[1] == {"outcome": "placed", "node": PRIMARY}
    sign = nodes.gates[PRIMARY].state_dir / mgp.MAINTENANCE_FILE
    sign.write_text("not json")  # an unreadable sign counts as maintenance
    assert asked(nodes)[1] == {"outcome": "unreachable"}


def test_a_node_without_a_placement_file_keeps_its_own_runs(tmp_path):
    gate = mgp.GatePlacement(str(tmp_path))
    auto = mgp.AutomationPlacement(gate)
    doc = {**request(ONE), "account": "alice"}
    assert asyncio.run(auto.answer_ask(gate.config(), doc)) == (200, {"outcome": "local"})
    # A file that cannot be used is not the same as no file: nothing runs unchecked.
    (tmp_path / mgp.PLACEMENT_FILE).write_text("{")
    assert asyncio.run(auto.answer_ask(gate.config(), doc)) == (200, {"outcome": "unreachable"})


def test_end_to_end_a_gate_without_a_placement_file_answers_only_the_ask(tmp_path):
    async def go():
        async with cluster(tmp_path) as c:
            (c.nodes["S"]["state"] / mgp.PLACEMENT_FILE).unlink()
            ask = {**request("S"), "account": "alice"}
            asked_ = await node_call(c, "S", "POST", mgp.ASK_PATH, ask, sign=False)
            others = [
                await node_call(c, "S", "POST", path, ask, sign=False)
                for path in (mgp.RUN_PATH, mgp.AUTOMATION_PLACE_PATH, mgp.INVENTORY_PATH)
            ]
            return asked_, others

    asked_, others = run(go())
    assert status(asked_) == 200 and json.loads(body(asked_)) == {"outcome": "local"}
    assert [status(answer) for answer in others] == [404, 404, 404]
