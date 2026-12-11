"""RS1 follow-ups (REMOTE_SESSIONS §7.2).

The account-to-model hint, the declared exception for
node-to-node dials, and the provisioning of `placement.json`, pair keys and the node CAs.

Stand-ins only: scratch folders, test certificates, two gates on loopback, no network, no account.
"""

import asyncio
import json
import os
import ssl
import stat
import time

import pytest
from test_model_gate_placement import (
    ALICE,
    KEY_HEX,
    Cluster,
    attach_at,
    quiet,  # noqa: F401 - the fixture
    refused_at,
    run,
    say,
)
from test_model_gate_session_ws import TEXT

from dreamference.audit.egress_audit import EgressAudit
from dreamference.config.file_lock import FileLock
from dreamference.node.node_placement import NodePlacement
from dreamference.node.node_placement_error import PlacementRefusedError
from dreamference.node.node_placement_plan import Provision
from dreamference.node.node_placement_record import NodeRecord
from dreamference.vllm_server import model_gate_io
from dreamference.vllm_server import model_gate_placement as mgp
from dreamference.vllm_server.model_gate_auth import MODELS_FILE, ModelGateAuth
from dreamference.vllm_server.model_gate_tls import ModelGateTls

OVERLAY = ".".join(["100", "64", "1", "2"])
OTHER_HEX = bytes(range(7, 39)).hex()


def ca_pem(tmp_path, name="ca"):
    folder = ModelGateTls.ensure(tmp_path / f"tls-{name}", ["localhost"])
    return (folder / "ca.pem").read_bytes()


# -- the account-to-model hint ----------------------------------------------------------------


def auth(tmp_path):
    return ModelGateAuth(str(tmp_path), ("127.0.0.1", 9))


def test_the_accounts_own_model_wins_then_the_operators_file_and_junk_gives_no_hint(tmp_path):
    gate = auth(tmp_path)
    (tmp_path / MODELS_FILE).write_text(json.dumps({"alice": "from-file", "bob": 7}))
    assert gate.account_model({"name": "alice", "model": "from-accounts"}) == "from-accounts"
    assert gate.account_model({"name": "alice", "model": None}) == "from-file"
    assert gate.account_model({"name": "bob"}) is None
    assert gate.account_model({"name": "carol"}) is None
    for junk in ("", " x", "x\n", "a" * 201, 5, ["m"], {"m": 1}):
        assert gate.model_id(junk) is None


@pytest.mark.parametrize("content", ["not json", "[]", '"x"', "null"])
def test_an_unusable_models_file_is_no_hint_not_an_error(tmp_path, content):
    (tmp_path / MODELS_FILE).write_text(content)
    assert auth(tmp_path).account_model({"name": "alice"}) is None


def models_cluster(tmp_path, primary_models, secondary_models, wanted):
    """Primary P serves `primary_models`, secondary S serves `secondary_models`; alice wants `wanted`."""

    async def go(attach_to):
        c = await Cluster(tmp_path).start()
        try:
            c.write_config(models=secondary_models)
            path = c.nodes["P"]["state"] / mgp.PLACEMENT_FILE
            data = json.loads(path.read_text())
            data["models"] = primary_models
            path.write_text(json.dumps(data))
            for name in ("P", "S"):
                (c.nodes[name]["state"] / MODELS_FILE).write_text(json.dumps({"alice": wanted}))
            reader, writer, head = await attach_at(c.nodes[attach_to], ALICE)
            await say(reader, writer, b"hello")
            writer.close()
            return head, c.frames("P"), c.frames("S")
        finally:
            await c.stop()

    return go


def test_an_account_whose_model_only_the_secondary_serves_is_placed_there_though_the_primary_has_room(
    tmp_path,
):
    head, primary, secondary = run(models_cluster(tmp_path, ["small"], ["big"], "big")("P"))
    assert head.startswith(b"HTTP/1.1 101 ")
    assert primary == [] and secondary == [(TEXT, b"hello")]


def test_the_same_account_without_a_model_is_served_by_the_primary(tmp_path):
    async def go():
        c = await Cluster(tmp_path).start()
        try:
            c.write_config(models=["big"])
            path = c.nodes["P"]["state"] / mgp.PLACEMENT_FILE
            data = json.loads(path.read_text())
            data["models"] = ["small"]
            path.write_text(json.dumps(data))
            reader, writer, _ = await attach_at(c.nodes["P"], ALICE)
            await say(reader, writer, b"hello")
            writer.close()
            return c.frames("P"), c.frames("S")
        finally:
            await c.stop()

    primary, secondary = run(go())
    assert primary == [(TEXT, b"hello")] and secondary == []


def test_the_hint_travels_from_a_secondary_to_the_primary_which_places_the_account_there(tmp_path):
    head, primary, secondary = run(models_cluster(tmp_path, ["small"], ["big"], "small")("S"))
    assert head.startswith(b"HTTP/1.1 101 ")
    assert primary == [(TEXT, b"hello")] and secondary == []


def test_a_model_no_node_serves_is_a_refusal_not_a_silent_fallback(tmp_path):
    async def go():
        c = await Cluster(tmp_path).start()
        try:
            c.write_config(models=["big"])
            path = c.nodes["P"]["state"] / mgp.PLACEMENT_FILE
            data = json.loads(path.read_text())
            data["models"] = ["small"]
            path.write_text(json.dumps(data))
            (c.nodes["P"]["state"] / MODELS_FILE).write_text(json.dumps({"alice": "ghost"}))
            return await refused_at(c.nodes["P"], ALICE)
        finally:
            await c.stop()

    answer = run(go())
    assert answer.startswith(b"HTTP/1.1 503 ") and b"no_node" in answer


def test_the_primarys_own_knowledge_of_the_account_beats_a_secondarys_hint(tmp_path):
    # S says alice wants "small" (P serves it); P's own file says "big" (only S serves it).
    async def go():
        c = await Cluster(tmp_path).start()
        try:
            c.write_config(models=["big"])
            path = c.nodes["P"]["state"] / mgp.PLACEMENT_FILE
            data = json.loads(path.read_text())
            data["models"] = ["small"]
            path.write_text(json.dumps(data))
            (c.nodes["S"]["state"] / MODELS_FILE).write_text(json.dumps({"alice": "small"}))
            (c.nodes["P"]["state"] / MODELS_FILE).write_text(json.dumps({"alice": "big"}))
            reader, writer, _ = await attach_at(c.nodes["S"], ALICE)
            await say(reader, writer, b"hello")
            writer.close()
            return c.frames("P"), c.frames("S")
        finally:
            await c.stop()

    primary, secondary = run(go())
    assert primary == [] and secondary == [(TEXT, b"hello")]


# -- the egress exception ---------------------------------------------------------------------


def ca_on_disk(gate, ca_file):
    from dreamference.vllm_server.model_gate import CONTAINER_STATE_DIR

    return (gate / ca_file.removeprefix(CONTAINER_STATE_DIR + "/")).read_bytes()


def record(node_id, host, tmp_path, **more):
    return NodeRecord(
        node_id, host, ca_pem(tmp_path, node_id), OTHER_HEX if node_id == "b" else KEY_HEX, **more
    )


def test_no_placement_declares_nothing(tmp_path, monkeypatch):
    monkeypatch.setattr(EgressAudit, "gate_state_dir", classmethod(lambda cls: tmp_path))
    assert EgressAudit.placement_lines() == []


def test_a_primary_declares_one_local_only_exception_per_secondary(tmp_path, monkeypatch):
    monkeypatch.setattr(EgressAudit, "gate_state_dir", classmethod(lambda cls: tmp_path))
    NodePlacement.provision(
        Provision(
            "a",
            "primary",
            others=[record("b", "spark-b.local", tmp_path), record("c", OVERLAY, tmp_path)],
        ),
        tmp_path,
    )
    lines = EgressAudit.placement_lines()
    assert len(lines) == 2
    assert (
        "node b at spark-b.local:8000" in lines[0] and "local network or overlay only" in lines[0]
    )
    assert f"{OVERLAY}:8000" in lines[1]


def test_a_secondary_declares_its_primary(tmp_path, monkeypatch):
    monkeypatch.setattr(EgressAudit, "gate_state_dir", classmethod(lambda cls: tmp_path))
    NodePlacement.provision(
        Provision("b", "secondary", others=[record("a", "10.0.0.5", tmp_path)]), tmp_path
    )
    assert [line.split(" at ")[0] for line in EgressAudit.placement_lines()] == [
        "Placed sessions: the gate dials node a"
    ]


def test_a_destination_outside_the_local_network_is_named_as_not_allowed(tmp_path, monkeypatch):
    # A file written by hand (provisioning would refuse it) is still audited, and fails closed.
    monkeypatch.setattr(EgressAudit, "gate_state_dir", classmethod(lambda cls: tmp_path))
    NodePlacement.provision(
        Provision("b", "secondary", others=[record("a", "10.0.0.5", tmp_path)]), tmp_path
    )
    path = tmp_path / mgp.PLACEMENT_FILE
    data = json.loads(path.read_text())
    data["primary"]["host"] = "primary.example.com"
    path.write_text(json.dumps(data))
    (line,) = EgressAudit.placement_lines()
    assert "NOT on the local network" in line and "not an allowed exception" in line


def test_an_unusable_file_declares_nothing_because_the_gate_dials_nobody(tmp_path, monkeypatch):
    monkeypatch.setattr(EgressAudit, "gate_state_dir", classmethod(lambda cls: tmp_path))
    (tmp_path / mgp.PLACEMENT_FILE).write_text("{broken")
    assert EgressAudit.placement_lines() == []


def test_declared_exceptions_carry_the_placement_lines_even_without_systemctl(
    tmp_path, monkeypatch
):
    monkeypatch.setattr(EgressAudit, "gate_state_dir", classmethod(lambda cls: tmp_path))
    monkeypatch.setattr("shutil.which", lambda name: None)
    NodePlacement.provision(
        Provision("b", "secondary", others=[record("a", "10.0.0.5", tmp_path)]), tmp_path
    )
    assert len(EgressAudit.declared_exceptions()) == 1


@pytest.mark.parametrize(
    ("host", "local"),
    [
        ("spark-b.local", True), ("spark", True), ("host.lan", True), ("127.0.0.1", True),
        ("192.168.1.4", True), ("10.1.2.3", True), (".".join(["100", "100", "1", "1"]), True), ("169.254.1.1", True),
        ("fe80::1", True), ("8.8.8.8", False), (".".join(["100", "128", "0", "1"]), False), ("example.com", False),
        ("evil.local.example.com", False), ("2606:4700::1", False),
    ],
)  # fmt: skip
def test_what_counts_as_local(host, local):
    assert NodePlacement.local_host(host) is local


# -- provisioning -----------------------------------------------------------------------------


def test_a_provisioned_pair_is_accepted_by_the_gates_own_parser_and_mode_is_private(tmp_path):
    other = record("b", "spark-b.local", tmp_path, models=["m"])
    path = NodePlacement.provision(
        Provision("a", "primary", capacity=4, others=[other]), tmp_path / "gate"
    )
    config = mgp.GatePlacement(str(tmp_path / "gate")).config()
    assert config is not None and config.role == "primary" and config.capacity == 4
    peer = config.peers["b"]
    assert peer.key == bytes.fromhex(OTHER_HEX) and peer.models == ["m"]
    # The gate sees the CA at its container path; on the host that file is in the mounted folder.
    assert peer.target.ca_file.startswith("/ragon-gate/placement/g-")
    assert peer.target.ca_file.endswith("/b.pem")
    assert ca_on_disk(tmp_path / "gate", peer.target.ca_file) == other.ca_pem
    assert stat.S_IMODE(path.stat().st_mode) == 0o600


def test_a_secondarys_file_holds_the_one_key_and_the_primary(tmp_path):
    NodePlacement.provision(
        Provision("b", "secondary", others=[record("a", "10.0.0.5", tmp_path)]), tmp_path
    )
    config = mgp.GatePlacement(str(tmp_path)).config()
    assert (
        config.role == "secondary"
        and config.primary.node_id == "a"
        and config.key == bytes.fromhex(KEY_HEX)
    )
    assert "key" not in json.loads((tmp_path / mgp.PLACEMENT_FILE).read_text())["primary"]


def test_a_new_pair_key_is_random_long_hex_the_gate_accepts():
    keys = {NodePlacement.new_pair_key() for _ in range(5)}
    assert len(keys) == 5
    assert all(mgp.GatePlacement.key_of(k) is not None and len(k) == 64 for k in keys)


def bad(tmp_path, **change):
    base = {
        "node_id": "b",
        "host": "10.0.0.5",
        "ca_pem": ca_pem(tmp_path),
        "key": KEY_HEX,
        "port": 8000,
    }
    return NodeRecord(**{**base, **change})


@pytest.mark.parametrize(
    "change",
    [
        {"node_id": "../x"}, {"node_id": "B"}, {"node_id": ""}, {"node_id": "a"},
        {"host": ""}, {"host": "evil.example.com"}, {"port": 0}, {"port": 70000}, {"port": True},
        {"key": "abcd"}, {"key": "zz" * 16}, {"ca_pem": b"junk"}, {"ca_pem": b""},
    ],
)  # fmt: skip
def test_what_the_gate_would_refuse_is_never_written(tmp_path, change):
    gate = tmp_path / "gate"
    with pytest.raises(PlacementRefusedError):
        NodePlacement.provision(Provision("a", "primary", others=[bad(tmp_path, **change)]), gate)
    assert not (gate / mgp.PLACEMENT_FILE).exists()
    assert not list((gate / "placement").glob("*")) if (gate / "placement").exists() else True


def test_a_ca_file_holding_a_private_key_or_two_certificates_is_refused(tmp_path):
    pem = ca_pem(tmp_path)
    for blob in (
        pem + b"-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n",
        pem + pem,
    ):
        with pytest.raises(PlacementRefusedError):
            NodePlacement.check_ca(blob)


@pytest.mark.parametrize(
    "plan",
    [
        lambda t: Provision("a", "weird", others=[bad(t)]),
        lambda t: Provision("a", "secondary", others=[]),
        lambda t: Provision("a", "secondary", others=[bad(t), bad(t, node_id="c", key=OTHER_HEX)]),
        lambda t: Provision("b", "primary", others=[bad(t)]),
        lambda t: Provision("a", "primary", others=[bad(t), bad(t, node_id="c")]),
        lambda t: Provision("a", "primary", others=[bad(t), bad(t, key=OTHER_HEX)]),
        lambda t: Provision("a", "primary", capacity=0, others=[bad(t)]),
        lambda t: Provision("A", "primary", others=[bad(t)]),
    ],
)
def test_a_plan_that_does_not_hold_together_is_refused(tmp_path, plan):
    with pytest.raises(PlacementRefusedError):
        NodePlacement.provision(plan(tmp_path), tmp_path / "gate")
    assert not (tmp_path / "gate" / mgp.PLACEMENT_FILE).exists()


def test_a_refused_change_leaves_the_working_file_and_its_cas_as_they_were(tmp_path):
    gate = tmp_path / "gate"
    NodePlacement.provision(Provision("a", "primary", others=[bad(tmp_path)]), gate)
    before = (
        (gate / mgp.PLACEMENT_FILE).read_bytes(),
        sorted(p.relative_to(gate).as_posix() for p in (gate / "placement").rglob("*.pem")),
    )
    with pytest.raises(PlacementRefusedError):
        NodePlacement.provision(
            Provision(
                "a",
                "primary",
                others=[
                    bad(tmp_path, ca_pem=ca_pem(tmp_path, "new")),
                    bad(tmp_path, node_id="c", key=KEY_HEX),
                ],
            ),
            gate,
        )
    assert (
        (gate / mgp.PLACEMENT_FILE).read_bytes(),
        sorted(p.relative_to(gate).as_posix() for p in (gate / "placement").rglob("*.pem")),
    ) == before


def test_a_new_plan_replaces_the_old_and_drops_the_cas_it_no_longer_names(tmp_path):
    gate = tmp_path / "gate"
    NodePlacement.provision(
        Provision(
            "a", "primary", others=[bad(tmp_path), bad(tmp_path, node_id="c", key=OTHER_HEX)]
        ),
        gate,
    )
    NodePlacement.provision(
        Provision("a", "primary", others=[bad(tmp_path, node_id="c", key=OTHER_HEX)]), gate
    )
    config = mgp.GatePlacement(str(gate)).config()
    # the current generation names only c; the previous one stays for a reader holding the old file
    current = gate / "placement" / config.peers["c"].target.ca_file.split("/")[-2]
    assert sorted(p.name for p in current.glob("*.pem")) == ["c.pem"]
    assert len(list((gate / "placement").glob("g-*"))) == 2
    assert ca_on_disk(gate, config.peers["c"].target.ca_file)
    assert list(mgp.GatePlacement(str(gate)).config().peers) == ["c"]


def test_remove_returns_the_node_to_single_node_behaviour(tmp_path):
    gate = tmp_path / "gate"
    NodePlacement.provision(Provision("a", "primary", others=[bad(tmp_path)]), gate)
    (gate / "placement-last.json").write_text("{}")
    assert NodePlacement.remove(gate) is True
    assert sorted(p.name for p in gate.iterdir()) == [".placement.lock"]
    assert NodePlacement.remove(gate) is False
    assert mgp.GatePlacement(str(gate)).config() is None


def test_the_gate_starts_with_the_placement_files_it_provisioned(tmp_path):
    """The container's mount is the host folder: what is written there is what the gate reads."""
    from dreamference.vllm_server.model_gate import CONTAINER_STATE_DIR

    NodePlacement.provision(Provision("a", "primary", others=[bad(tmp_path)]), tmp_path)
    ca = json.loads((tmp_path / mgp.PLACEMENT_FILE).read_text())["peers"][0]["ca_file"]
    assert (tmp_path / ca.removeprefix(CONTAINER_STATE_DIR + "/")).is_file()


# -- the cross-family review's findings (PR 213) ----------------------------------------------


def test_one_key_spelled_two_ways_is_one_key_and_refused(tmp_path):
    gate = tmp_path / "gate"
    plan = Provision(
        "a",
        "primary",
        others=[
            bad(tmp_path, key=KEY_HEX.lower()),
            bad(tmp_path, node_id="c", key=KEY_HEX.upper()),
        ],
    )
    with pytest.raises(PlacementRefusedError, match="own key"):
        NodePlacement.provision(plan, gate)
    assert not (gate / mgp.PLACEMENT_FILE).exists()


def test_a_certificate_the_gate_cannot_load_never_replaces_a_working_ca(tmp_path):
    gate = tmp_path / "gate"
    NodePlacement.provision(Provision("a", "primary", others=[bad(tmp_path)]), gate)
    before = (gate / mgp.PLACEMENT_FILE).read_bytes()
    armor = b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n"
    for junk in (armor, b"-----BEGIN CERTIFICATE-----\n!!!!\n-----END CERTIFICATE-----\n"):
        with pytest.raises(PlacementRefusedError):
            NodePlacement.provision(
                Provision("a", "primary", others=[bad(tmp_path, ca_pem=junk)]), gate
            )
    assert (gate / mgp.PLACEMENT_FILE).read_bytes() == before
    config = mgp.GatePlacement(str(gate)).config()
    assert ca_on_disk(gate, config.peers["b"].target.ca_file) == ca_pem(tmp_path)
    ssl.create_default_context(cadata=ca_on_disk(gate, config.peers["b"].target.ca_file).decode())


def test_an_interrupted_switch_leaves_old_routing_with_old_trust_for_a_reader(
    tmp_path, monkeypatch
):
    gate = tmp_path / "gate"
    NodePlacement.provision(Provision("a", "primary", others=[bad(tmp_path)]), gate)
    old = ca_pem(tmp_path)
    reader = mgp.GatePlacement(str(gate))
    real = model_gate_io.write_private

    def interrupted(path, data):
        if path.name == mgp.PLACEMENT_FILE:
            # the new CA is already on disk, a reader runs mid-switch, then the writer dies
            seen = reader.config().peers["b"].target
            assert ca_on_disk(gate, seen.ca_file) == old
            raise KeyboardInterrupt
        real(path, data)

    monkeypatch.setattr(model_gate_io, "write_private", interrupted)
    with pytest.raises(KeyboardInterrupt):
        NodePlacement.provision(
            Provision("a", "primary", others=[bad(tmp_path, ca_pem=ca_pem(tmp_path, "new"))]), gate
        )
    monkeypatch.undo()
    target = mgp.GatePlacement(str(gate)).config().peers["b"].target
    assert ca_on_disk(gate, target.ca_file) == old
    assert len(list((gate / "placement").glob("g-*"))) == 1


def test_a_new_generation_never_rewrites_a_file_a_reader_may_hold(tmp_path):
    gate = tmp_path / "gate"
    NodePlacement.provision(Provision("a", "primary", others=[bad(tmp_path)]), gate)
    first = mgp.GatePlacement(str(gate)).config().peers["b"].target.ca_file
    NodePlacement.provision(
        Provision("a", "primary", others=[bad(tmp_path, ca_pem=ca_pem(tmp_path, "new"))]), gate
    )
    second = mgp.GatePlacement(str(gate)).config().peers["b"].target.ca_file
    assert first != second
    assert ca_on_disk(gate, first) == ca_pem(tmp_path)  # the old pair still reads whole


def test_writers_are_serialized_by_a_lock(tmp_path):
    gate = tmp_path / "gate"
    with (
        NodePlacement.locked(gate),
        (gate / ".placement.lock").open("a") as other,
        pytest.raises(BlockingIOError),
    ):
        FileLock.lock(other, wait=False)


def test_placement_imports_and_locks_without_fcntl(tmp_path, monkeypatch):
    """The module has no `fcntl` import of its own; the shared lock is the only door."""
    import dreamference.node.node_placement as module

    assert not hasattr(module, "fcntl")
    taken = []
    monkeypatch.setattr(FileLock, "lock", classmethod(lambda cls, h, wait=True: taken.append(1)))
    monkeypatch.setattr(FileLock, "unlock", classmethod(lambda cls, h: taken.append(2)))
    with NodePlacement.locked(tmp_path / "gate"):
        pass
    assert taken == [1, 2]


@pytest.mark.parametrize("peers", ["x", 5, {"a": 1}, True])
def test_a_peers_field_that_is_not_a_list_is_unusable_and_the_audit_survives(
    tmp_path, monkeypatch, peers
):
    monkeypatch.setattr(EgressAudit, "gate_state_dir", classmethod(lambda cls: tmp_path))
    (tmp_path / mgp.PLACEMENT_FILE).write_text(
        json.dumps({"node_id": "a", "role": "primary", "peers": peers})
    )
    assert mgp.GatePlacement.parse(json.loads((tmp_path / mgp.PLACEMENT_FILE).read_text())) is None
    assert EgressAudit.placement_lines() == []


LINK = ":".join(["fe80", "", "1"])
GLOBAL = ".".join(["8", "8", "8", "8"])
PRIVATE = ".".join(["10", "0", "0", "5"])
V6_GLOBAL = ":".join(["2001", "4860", "4860", "", "8888"])


def answers_of(answers, port=8000):
    out = []
    for a in answers:
        if isinstance(a, tuple):  # (address, scope id): an IPv6 answer
            out.append((10, 1, 6, "", (a[0], port, 0, a[1])))
        else:
            out.append((2, 1, 6, "", (a, port)))
    return out


def dial(host, answers, monkeypatch):
    async def getaddrinfo(self, h, port, **kw):
        return answers_of(answers, port)

    monkeypatch.setattr("asyncio.base_events.BaseEventLoop.getaddrinfo", getaddrinfo)
    return asyncio.run(mgp.GatePlacement.dial_addresses(host, 8000))


def test_a_local_name_that_resolves_off_the_network_is_not_dialled(monkeypatch):
    for host in ("spark", "spark-b.local", "box.lan"):
        with pytest.raises(OSError, match="local address"):
            dial(host, [GLOBAL], monkeypatch)
    with pytest.raises(OSError):  # one bad answer among good ones still refuses
        dial("spark", [PRIVATE, GLOBAL], monkeypatch)
    with pytest.raises(OSError):
        dial("spark", [(V6_GLOBAL, 0)], monkeypatch)
    with pytest.raises(OSError):
        dial("spark", [], monkeypatch)


def test_a_name_that_resolves_locally_is_dialled_by_that_address(monkeypatch):
    assert dial("spark-b.local", [PRIVATE], monkeypatch) == [PRIVATE]
    assert dial("spark", [OVERLAY], monkeypatch) == [OVERLAY]


def test_a_scoped_link_local_address_keeps_its_scope_id(monkeypatch):
    assert dial("spark.local", [(LINK, 3)], monkeypatch) == [f"{LINK}%3"]
    assert dial("spark.local", [(f"{LINK}%eth0", 3)], monkeypatch) == [f"{LINK}%eth0"]


def test_every_validated_address_is_kept_in_order_without_repeats(monkeypatch):
    got = dial("spark", [(LINK, 2), PRIVATE, PRIVATE], monkeypatch)
    assert got == [f"{LINK}%2", PRIVATE]
    many = [".".join(["10", "0", "1", str(i)]) for i in range(40)]
    with pytest.raises(OSError):
        dial("spark", many, monkeypatch)


def test_the_connection_falls_back_to_the_next_validated_address(monkeypatch):
    tried = []

    async def getaddrinfo(self, h, port, **kw):
        return answers_of([(LINK, 2), PRIVATE], port)

    async def open_connection(address, port, **kw):
        tried.append((address, port, kw["server_hostname"]))
        if address != PRIVATE:
            raise ConnectionRefusedError
        return "reader", "writer"

    monkeypatch.setattr("asyncio.base_events.BaseEventLoop.getaddrinfo", getaddrinfo)
    monkeypatch.setattr("asyncio.open_connection", open_connection)
    got = asyncio.run(mgp.GatePlacement.open_connection("spark", 8000, server_hostname="spark"))
    assert got == ("reader", "writer")
    assert tried == [(f"{LINK}%2", 8000, "spark"), (PRIVATE, 8000, "spark")]


def test_when_every_address_refuses_the_last_error_is_raised(monkeypatch):
    async def getaddrinfo(self, h, port, **kw):
        return answers_of([PRIVATE, OVERLAY], port)

    async def open_connection(address, port, **kw):
        raise ConnectionRefusedError(address)

    monkeypatch.setattr("asyncio.base_events.BaseEventLoop.getaddrinfo", getaddrinfo)
    monkeypatch.setattr("asyncio.open_connection", open_connection)
    with pytest.raises(OSError, match=OVERLAY.replace(".", r"\.")):
        asyncio.run(mgp.GatePlacement.open_connection("spark", 8000))


def test_an_off_network_answer_is_never_connected_to_even_after_a_refusal(monkeypatch):
    tried = []

    async def getaddrinfo(self, h, port, **kw):
        return answers_of([PRIVATE, GLOBAL], port)

    async def open_connection(address, port, **kw):
        tried.append(address)
        raise ConnectionRefusedError

    monkeypatch.setattr("asyncio.base_events.BaseEventLoop.getaddrinfo", getaddrinfo)
    monkeypatch.setattr("asyncio.open_connection", open_connection)
    with pytest.raises(OSError, match="local address"):
        asyncio.run(mgp.GatePlacement.open_connection("spark", 8000))
    assert tried == []


# -- CA folders a reader may still hold --------------------------------------------------------


def age(path, seconds):
    stamp = time.time() - seconds
    os.utime(path, (stamp, stamp))


def test_a_legacy_flat_ca_survives_the_first_upgrade_for_a_reader_holding_it(tmp_path):
    gate = tmp_path / "gate"
    root = gate / "placement"
    root.mkdir(parents=True)
    flat = root / "b.pem"
    flat.write_bytes(ca_pem(tmp_path))
    old = {
        "node_id": "a",
        "role": "primary",
        "peers": [
            {
                "node_id": "b",
                "host": PRIVATE,
                "port": 8000,
                "ca_file": "/ragon-gate/placement/b.pem",
                "key": KEY_HEX,
            }
        ],
    }
    (gate / mgp.PLACEMENT_FILE).write_text(json.dumps(old))
    NodePlacement.provision(Provision("a", "primary", others=[bad(tmp_path)]), gate)
    assert flat.is_file()  # the reader's file is still there
    NodePlacement.prune(root, set(), now=time.time() + mgp_grace() + 5)
    assert not flat.exists()  # and goes once nobody can hold it


def mgp_grace():
    from dreamference.node import node_placement

    return node_placement.GRACE_S


def test_a_reader_spanning_two_switches_keeps_its_ca(tmp_path):
    gate = tmp_path / "gate"
    NodePlacement.provision(Provision("a", "primary", others=[bad(tmp_path)]), gate)
    first = mgp.GatePlacement(str(gate)).config().peers["b"].target.ca_file
    for name in ("one", "two"):
        NodePlacement.provision(
            Provision("a", "primary", others=[bad(tmp_path, ca_pem=ca_pem(tmp_path, name))]), gate
        )
    assert ca_on_disk(gate, first) == ca_pem(tmp_path)  # two switches later, still whole


def test_an_abandoned_folder_does_not_displace_the_previous_generation(tmp_path):
    gate = tmp_path / "gate"
    NodePlacement.provision(Provision("a", "primary", others=[bad(tmp_path)]), gate)
    first = mgp.GatePlacement(str(gate)).config().peers["b"].target.ca_file
    root = gate / "placement"
    abandoned = root / "g-deadbeefdeadbeef"
    abandoned.mkdir()
    (abandoned / "b.pem").write_bytes(b"x")
    age(root / first.split("/")[-2], mgp_grace() - 100)  # old, but a reader still holds it
    NodePlacement.provision(
        Provision("a", "primary", others=[bad(tmp_path, ca_pem=ca_pem(tmp_path, "n"))]), gate
    )
    assert ca_on_disk(gate, first) == ca_pem(tmp_path)


def test_old_unreferenced_folders_and_files_go_and_the_count_is_bounded(tmp_path):
    root = tmp_path / "placement"
    root.mkdir()
    stale = root / "g-stale"
    stale.mkdir()
    age(stale, mgp_grace() + 10)
    stray = root / "x.pem"
    stray.write_bytes(b"x")
    age(stray, mgp_grace() + 10)
    other = root / "notes.txt"
    other.write_text("keep me")
    for i in range(20):
        (root / f"g-{i:04d}").mkdir()
    NodePlacement.prune(root, {"g-0000"})
    left = sorted(p.name for p in root.iterdir())
    assert "g-stale" not in left and "x.pem" not in left and "notes.txt" in left
    assert "g-0000" in left
    assert len([n for n in left if n.startswith("g-")]) <= 1 + 8


def test_pruning_never_follows_a_symlink(tmp_path):
    root = tmp_path / "placement"
    root.mkdir()
    outside = tmp_path / "outside"
    outside.mkdir()
    (outside / "keep.txt").write_text("x")
    link = root / "g-link"
    link.symlink_to(outside, target_is_directory=True)
    age_link = mgp_grace() + 10
    NodePlacement.prune(root, set(), now=time.time() + age_link)
    assert not link.exists() and (outside / "keep.txt").read_text() == "x"


@pytest.mark.parametrize("role", [mgp.PRIMARY, mgp.SECONDARY])
@pytest.mark.parametrize("retirement", ["age", "count"])
def test_snapshot_keeps_only_its_original_trust_after_pruning(tmp_path, role, retirement):
    gate = tmp_path / "gate"
    original = bad(tmp_path)
    path = NodePlacement.provision(Provision("a", role, others=[original]), gate)
    doc = json.loads(path.read_bytes())
    entry = doc["peers"][0] if role == mgp.PRIMARY else doc["primary"]
    # Model the gate's bind mount with a real, reachable path for both implementations.
    ca = gate / entry["ca_file"].removeprefix("/ragon-gate/")
    entry["ca_file"] = str(ca)
    path.write_text(json.dumps(doc))
    reader = mgp.GatePlacement(str(gate))
    snapshot = reader.config()
    target = snapshot.peers["b"].target if role == mgp.PRIMARY else snapshot.primary
    old_root = ssl.PEM_cert_to_DER_cert(original.ca_pem.decode())
    assert target.context().get_ca_certs(binary_form=True) == [old_root]
    replacements = 12 if retirement == "count" else 2
    if retirement == "age":
        age(ca.parent, mgp_grace() + 60)
    rotated = ca_pem(tmp_path, "rotated")
    for _ in range(replacements):
        NodePlacement.provision(Provision("a", role, others=[bad(tmp_path, ca_pem=rotated)]), gate)
    assert not ca.exists()
    assert target.context().get_ca_certs(binary_form=True) == [old_root]
    current = reader.config()
    fresh = current.peers["b"].target if role == mgp.PRIMARY else current.primary
    assert fresh.context().get_ca_certs(binary_form=True) == [
        ssl.PEM_cert_to_DER_cert(rotated.decode())
    ]


def test_gate_refuses_a_snapshot_with_missing_trust(tmp_path):
    gate = tmp_path / "gate"
    path = NodePlacement.provision(Provision("a", mgp.PRIMARY, others=[bad(tmp_path)]), gate)
    ca = json.loads(path.read_bytes())["peers"][0]["ca_file"]
    (gate / ca.removeprefix("/ragon-gate/")).unlink()
    placement = mgp.GatePlacement(str(gate))
    assert placement.config() is None and placement.unusable


def test_oversized_placement_is_unusable_for_gate_and_audit(tmp_path):
    path = NodePlacement.provision(Provision("a", mgp.PRIMARY, others=[bad(tmp_path)]), tmp_path)
    assert NodePlacement.destinations(tmp_path)
    with path.open("ab") as output:
        output.write(b" " * (1 << 20))
    assert NodePlacement.destinations(tmp_path) == []
    placement = mgp.GatePlacement(str(tmp_path))
    assert placement.config() is None and placement.unusable


def test_oversized_model_table_gives_no_hint(tmp_path):
    (tmp_path / MODELS_FILE).write_text('{"u":"m"}' + " " * (1 << 20))
    assert auth(tmp_path).account_model({"name": "u"}) is None


def test_node_response_over_limit_is_refused_even_when_split_into_pieces():
    async def read():
        source = asyncio.StreamReader()
        source.feed_data(b" " * mgp.ANSWER_LIMIT)
        source.feed_data(b"x")
        source.feed_eof()
        await mgp.GatePlacement.read_all(source)

    with pytest.raises(OSError):
        asyncio.run(read())


def test_provision_refuses_a_link_in_place_of_the_generation_root(tmp_path):
    gate = tmp_path / "gate"
    gate.mkdir()
    outside = tmp_path / "outside"
    outside.mkdir()
    (gate / "placement").symlink_to(outside, target_is_directory=True)
    with pytest.raises((PlacementRefusedError, OSError)):
        NodePlacement.provision(Provision("a", mgp.PRIMARY, others=[bad(tmp_path)]), gate)
    assert list(outside.iterdir()) == []
    assert not (gate / mgp.PLACEMENT_FILE).exists()


def test_a_policy_or_protocol_refusal_never_enables_primary_down_fallback(tmp_path, monkeypatch):
    placement = mgp.GatePlacement(str(tmp_path))
    config = mgp.Config("b", mgp.SECONDARY, primary=mgp.Target("a", "primary.local", 1, "ca", "a"))

    async def refused(*args):
        raise OSError("unusable answer")

    monkeypatch.setattr(placement, "call", refused)
    assert asyncio.run(placement.ask_primary(config, "bearer", {})).kind == mgp.REFUSE


def test_a_tls_refusal_is_final_even_with_other_validated_addresses(monkeypatch):
    calls = []

    async def addresses(*args):
        return [PRIVATE, OVERLAY]

    async def refuse(address, port, **kwargs):
        calls.append(address)
        raise ssl.SSLCertVerificationError("untrusted")

    monkeypatch.setattr(mgp.GatePlacement, "dial_addresses", addresses)
    monkeypatch.setattr(asyncio, "open_connection", refuse)
    with pytest.raises(ssl.SSLCertVerificationError):
        asyncio.run(mgp.GatePlacement.open_connection("node.local", 1))
    assert calls == [PRIVATE]


@pytest.mark.parametrize("models", [False, {}, [7]])
def test_a_malformed_model_restriction_cannot_select_a_node(models):
    report = mgp.GatePlacement.read_report({"sessions": 0, "capacity": 1, "models": models})
    node = mgp.View("b", False, True, True, 0, report["models"])
    assert mgp.Rule.choose(None, [node], "m") is None


@pytest.mark.parametrize("field", ["sessions", "capacity"])
def test_a_status_count_outside_the_supported_range_is_unknown(field):
    assert mgp.GatePlacement.read_report({"sessions": 1, "capacity": 1, field: 1 << 1000}) is None


def test_status_is_sampled_again_when_a_snapshot_replaces_a_peer(tmp_path, monkeypatch):
    placement = mgp.GatePlacement(str(tmp_path))
    plan = Provision("a", mgp.PRIMARY, others=[bad(tmp_path)])
    NodePlacement.provision(plan, tmp_path)
    answers = iter([1, 0])

    async def report(*args):
        return mgp.HTTP_OK, {"sessions": next(answers), "capacity": 4}

    monkeypatch.setattr(placement, "call", report)
    old = placement.config()
    assert asyncio.run(placement.report(old, old.peers["b"]))["sessions"] == 1
    NodePlacement.provision(plan, tmp_path)
    fresh = placement.config()
    assert asyncio.run(placement.report(fresh, fresh.peers["b"]))["sessions"] == 0


@pytest.mark.parametrize("duplicate", ["key", "node_id"])
def test_hand_written_placement_refuses_ambiguous_pairs(tmp_path, duplicate):
    gate = tmp_path / "gate"
    plan = Provision(
        "a", mgp.PRIMARY, others=[bad(tmp_path), bad(tmp_path, node_id="c", key=OTHER_HEX)]
    )
    path = NodePlacement.provision(plan, gate)
    doc = json.loads(path.read_bytes())
    value = doc["peers"][0][duplicate]
    doc["peers"][1][duplicate] = value.upper() if duplicate == "key" else value
    path.write_text(json.dumps(doc))
    reader = mgp.GatePlacement(str(gate))
    assert reader.config() is None and reader.unusable
    assert NodePlacement.destinations(gate) == []


@pytest.mark.parametrize("component", ["generation", "leaf", "document"])
def test_gate_refuses_links_in_managed_snapshot(tmp_path, component):
    gate = tmp_path / "gate"
    doc = NodePlacement.provision(Provision("a", mgp.PRIMARY, others=[bad(tmp_path)]), gate)
    ca = gate / json.loads(doc.read_bytes())["peers"][0]["ca_file"].removeprefix("/ragon-gate/")
    path = {"generation": ca.parent, "leaf": ca, "document": doc}[component]
    held = path.rename(tmp_path / "held")
    path.symlink_to(held, target_is_directory=held.is_dir())
    reader = mgp.GatePlacement(str(gate))
    assert reader.config() is None and reader.unusable


def test_a_refused_publication_removes_its_private_staging_file(tmp_path, monkeypatch):
    path = tmp_path / "state"
    path.write_bytes(b"old")

    def refused(*args):
        raise OSError("publication refused")

    from pathlib import Path

    monkeypatch.setattr(Path, "replace", refused)
    with pytest.raises(OSError):
        model_gate_io.write_private(path, b"new")
    assert path.read_bytes() == b"old"
    assert list(tmp_path.iterdir()) == [path]


def test_an_oversized_ca_leaves_the_previous_snapshot_in_place(tmp_path):
    gate = tmp_path / "gate"
    plan = Provision("a", mgp.PRIMARY, others=[bad(tmp_path)])
    path = NodePlacement.provision(plan, gate)
    before = path.read_bytes()
    padded = ca_pem(tmp_path) + b"\n" * (1 << 16)
    with pytest.raises(PlacementRefusedError):
        NodePlacement.provision(
            Provision("a", mgp.PRIMARY, others=[bad(tmp_path, ca_pem=padded)]), gate
        )
    assert path.read_bytes() == before


def test_excess_peers_cannot_publish_or_trigger_fanout(tmp_path):
    path = NodePlacement.provision(Provision("a", mgp.PRIMARY, others=[bad(tmp_path)]), tmp_path)
    document = json.loads(path.read_bytes())
    entry = document["peers"][0]
    document["peers"] = [
        dict(entry, node_id=f"b{i}", key=i.to_bytes(32, "big").hex()) for i in range(65)
    ]
    path.write_text(json.dumps(document))
    gate = mgp.GatePlacement(str(tmp_path))
    assert gate.config() is None and gate.unusable


def test_a_linked_model_table_cannot_supply_a_placement_hint(tmp_path):
    outside = tmp_path / "other"
    outside.write_text('{"u":"m"}')
    (tmp_path / MODELS_FILE).symlink_to(outside)
    assert auth(tmp_path).account_model({"name": "u"}) is None


def test_a_same_size_replacement_with_the_same_mtime_invalidates_the_snapshot(tmp_path):
    path = tmp_path / mgp.PLACEMENT_FILE
    path.write_text('{"role":"primary","node_id":"a"}')
    gate = mgp.GatePlacement(str(tmp_path))
    assert gate.config().node_id == "a"
    stamp = path.stat().st_mtime_ns
    replacement = tmp_path / "next"
    replacement.write_text('{"role":"primary","node_id":"b"}')
    os.utime(replacement, ns=(stamp, stamp))
    replacement.replace(path)
    assert gate.config().node_id == "b"


def test_an_existing_generation_is_never_reused_or_removed(tmp_path, monkeypatch):
    from dreamference.node import node_placement

    monkeypatch.setattr(node_placement.secrets, "token_hex", lambda size: "1" * 32)
    plan = Provision("a", mgp.PRIMARY, others=[bad(tmp_path)])
    path = NodePlacement.provision(plan, tmp_path)
    original = path.read_bytes()
    ca = json.loads(original)["peers"][0]["ca_file"]
    with pytest.raises(FileExistsError):
        NodePlacement.provision(plan, tmp_path)
    assert path.read_bytes() == original
    assert ca_on_disk(tmp_path, ca) == plan.others[0].ca_pem


def test_a_changed_generation_root_aborts_publication(tmp_path, monkeypatch):
    gate = tmp_path / "gate"
    plan = Provision("a", mgp.PRIMARY, others=[bad(tmp_path)])
    path = NodePlacement.provision(plan, gate)
    original = path.read_bytes()
    stage = NodePlacement.stage_cas
    root = gate / "placement"

    def rotate(*args):
        root.rename(tmp_path / "old")
        root.mkdir()
        stage(*args)

    monkeypatch.setattr(NodePlacement, "stage_cas", staticmethod(rotate))
    with pytest.raises((PlacementRefusedError, PermissionError)):
        NodePlacement.provision(plan, gate)
    assert path.read_bytes() == original
    if (tmp_path / "old").exists():
        assert list(root.iterdir()) == []
    else:  # Windows held the original directory against the rename.
        assert len(list(root.iterdir())) == 1


def test_legacy_reader_keeps_exact_trust_through_upgrade_and_removal(tmp_path):
    gate = tmp_path / "gate"
    root = gate / "placement"
    root.mkdir(parents=True)
    old = ca_pem(tmp_path)
    flat = root / "b.pem"
    flat.write_bytes(old)
    entry = {
        "node_id": "b",
        "host": PRIVATE,
        "port": 8000,
        "ca_file": "/ragon-gate/placement/b.pem",
        "key": KEY_HEX,
    }
    (gate / mgp.PLACEMENT_FILE).write_text(
        json.dumps({"node_id": "a", "role": mgp.PRIMARY, "peers": [entry]})
    )
    reader = mgp.GatePlacement(str(gate))
    held = reader.config().peers["b"].target
    age(flat, mgp_grace() + 60)
    rotated = ca_pem(tmp_path, "upgrade")
    for _ in range(2):
        NodePlacement.provision(
            Provision("a", mgp.PRIMARY, others=[bad(tmp_path, ca_pem=rotated)]), gate
        )
    assert not flat.exists()
    current = reader.config().peers["b"].target
    assert NodePlacement.remove(gate)
    assert reader.config() is None and not reader.unusable
    for target, pem in ((held, old), (current, rotated)):
        context = target.context()
        assert context.get_ca_certs(binary_form=True) == [ssl.PEM_cert_to_DER_cert(pem.decode())]
        assert context.verify_mode == ssl.CERT_REQUIRED and context.check_hostname


def test_oversized_accounts_reply_cannot_admit_or_cache_a_bearer(tmp_path, monkeypatch):
    from unittest.mock import AsyncMock, Mock

    writer = Mock()
    writer.drain = AsyncMock()

    async def connect(*args):
        reader = asyncio.StreamReader()
        reader.feed_data(b'HTTP/1.1 200 OK\r\n\r\n{"name":"u","model":"m"}')
        reader.feed_data(b" " * (1 << 20))
        reader.feed_eof()
        return reader, writer

    monkeypatch.setattr(asyncio, "open_connection", connect)
    gate = auth(tmp_path)
    outcome = asyncio.run(gate.check_credential("sk-ragon-test", []))
    assert outcome["status"] == 401 and outcome["user"] is None
    assert not gate.cache
    writer.close.assert_called_once()


@pytest.mark.parametrize("reparse", [False, True])
def test_windows_directory_sharing_holds_the_entry_and_refuses_redirection(monkeypatch, reparse):
    import ctypes
    from types import SimpleNamespace
    from unittest.mock import Mock

    kernel = Mock()
    kernel.CreateFileW.return_value = 7
    path = Mock()
    path.lstat.return_value = SimpleNamespace(
        st_mode=stat.S_IFDIR,
        st_file_attributes=(stat.FILE_ATTRIBUTE_REPARSE_POINT if reparse else 0),
    )
    monkeypatch.setattr(ctypes, "WinDLL", Mock(return_value=kernel), raising=False)
    monkeypatch.setattr(model_gate_io.sys, "platform", "win32")
    if reparse:
        with pytest.raises(OSError), model_gate_io.directory_fd(path):
            pytest.fail("redirected state directory was accepted")
    else:
        with model_gate_io.directory_fd(path):
            kernel.CloseHandle.assert_not_called()
    _, _, share, _, disposition, flags, _ = kernel.CreateFileW.call_args.args
    assert share == 3 and disposition == 3
    assert flags & 0x00200000 and flags & 0x02000000
    kernel.CloseHandle.assert_called_once_with(7)


def test_scoped_dial_documentation_contains_no_literal_address():
    import ipaddress

    for word in mgp.GatePlacement.dial_addresses.__doc__.split():
        token = word.strip(".,;()`")
        try:
            address = ipaddress.ip_address(token)
        except ValueError:
            continue
        pytest.fail(f"example embeds an IPv{address.version} address")


# -- a failed TLS handshake is a refusal, never a local serve (#161.1) ------------------------


def handshake_config(tmp_path, port):
    target = mgp.Target("a", "127.0.0.1", port, "ca", "localhost")
    target.load_trust(ca_pem(tmp_path))
    return mgp.Config("b", mgp.SECONDARY, key=bytes(range(32)), primary=target)


async def decide_with_listener(tmp_path, handler, monkeypatch, wait=0.0):
    monkeypatch.setattr(mgp, "HANDSHAKE_TIMEOUT_S", 0.3)
    server = await asyncio.start_server(handler, "127.0.0.1", 0)
    port = server.sockets[0].getsockname()[1]
    config = handshake_config(tmp_path, port)
    try:
        return await mgp.GatePlacement(str(tmp_path)).ask_primary(config, "cached-bearer", {})
    finally:
        server.close()
        await server.wait_closed()


def test_a_handshake_cut_by_the_node_is_a_refusal_not_a_local_serve(tmp_path, monkeypatch):
    async def cut(reader, writer):
        writer.close()

    decided = asyncio.run(decide_with_listener(tmp_path, cut, monkeypatch))
    assert decided is not None and decided.kind == mgp.REFUSE
    assert decided.status == mgp.HTTP_BAD_GATEWAY


def test_a_handshake_that_stalls_is_a_refusal_not_a_local_serve(tmp_path, monkeypatch):
    async def stall(reader, writer):
        await reader.read()  # takes the hello, never answers, ends when the gate gives up
        writer.close()

    decided = asyncio.run(decide_with_listener(tmp_path, stall, monkeypatch))
    assert decided is not None and decided.kind == mgp.REFUSE
    assert decided.status == mgp.HTTP_BAD_GATEWAY


def test_a_handshake_failure_is_not_a_node_unavailable_error(tmp_path, monkeypatch):
    async def junk(reader, writer):
        writer.write(b"HTTP/1.1 200 OK\r\n\r\n")
        await writer.drain()
        writer.close()

    async def go():
        monkeypatch.setattr(mgp, "HANDSHAKE_TIMEOUT_S", 0.3)
        server = await asyncio.start_server(junk, "127.0.0.1", 0)
        port = server.sockets[0].getsockname()[1]
        target = handshake_config(tmp_path, port).primary
        try:
            await mgp.GatePlacement.open_connection(
                "127.0.0.1", port, ssl=target.context(), server_hostname="localhost"
            )
        finally:
            server.close()
            await server.wait_closed()

    with pytest.raises(OSError) as raised:
        asyncio.run(go())
    assert not isinstance(raised.value, mgp.NodeUnavailableError)


def test_only_a_tcp_connect_failure_still_means_the_primary_is_down(tmp_path):
    async def go():
        server = await asyncio.start_server(lambda r, w: None, "127.0.0.1", 0)
        port = server.sockets[0].getsockname()[1]
        server.close()
        await server.wait_closed()
        config = handshake_config(tmp_path, port)
        return await mgp.GatePlacement(str(tmp_path)).ask_primary(config, "cached-bearer", {})

    assert asyncio.run(go()) is None
