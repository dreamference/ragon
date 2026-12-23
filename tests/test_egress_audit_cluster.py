"""The egress audit on a primary with nodes (FRONTDOOR R50): the gate's own connections are judged.

The primary's gate and its nodes' are real processes, as in `test_front_door_gate.py`. The nodes
are at 127.0.0.2, and the audit takes only 127.0.0.1 for this machine. The session is played by a
stand-in for strace that sends one model request to the gate.
"""

import json
import os
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest

from dreamference.audit import EgressAudit, cluster_connections
from dreamference.audit.cluster_connections import ClusterConnections
from dreamference.node.door_node_list import DoorNodeList
from dreamference.node.group_endpoint.door_nodes import NODES_FILE
from dreamference.node.group_endpoint.request_length import MOST_BYTES_PER_TOKEN
from dreamference.node.node_pairing import NodePairing
from dreamference.vllm_server import model_gate
from dreamference.vllm_server.model_gate_placement import PLACEMENT_FILE
from tests.test_cluster_certificates import (  # noqa: F401 - fixtures
    NODE,
    OTHER,
    authority,
    nodes,
    primary,
)
from tests.test_front_door_gate import PASSED, machines  # noqa: F401 - a fixture

pytestmark = pytest.mark.skipif(
    not sys.platform.startswith("linux"), reason="the audit reads /proc and needs strace"
)
AWAY = "127.0.0.2"
AIR_GAP = "DREAMFERENCE_RAGON_AIRGAPPED"
REAL_GATE_PIDS = ClusterConnections.gate_pids
PROMPT = "asked by the audit"
TOO_LONG = 1000 * MOST_BYTES_PER_TOKEN * 2  # the machines' engines take 1000 tokens
# Plays the session: one streamed request to the gate, its answer as the reply, an empty trace of it.
SESSION = """#!{python}
import http.client, json, os, sys
args = sys.argv[1:]
where = os.environ["DREAMFERENCE_VLLM_HOST"].removeprefix("http://")
link = http.client.HTTPConnection(where, timeout=20)
body = {{"model": "m", "input": "{prompt}", "stream": True}}
link.request("POST", "/v1/responses", json.dumps(body), {{"Content-Type": "application/json"}})
with open(os.environ["AUDIT_FLAG_FILE"], "w") as flag:
    flag.write(os.environ.get("DREAMFERENCE_RAGON_AIRGAPPED", "not set"))
answer = link.getresponse().read().decode()
port = where.rpartition(":")[2]
with open(args[args.index("-o") + 1], "w") as trace:
    trace.write('10 execve("/opt/ragon", ["ragon"], 0x1 /* 9 vars */) = 0\\n')
    trace.write('10 connect(3, {{sa_family=AF_INET, sin_port=htons(' + port +
                '), sin_addr=inet_addr("127.0.0.1")}}, 16) = 0\\n')
open(args[-2], "w").write(answer if "Hello" in answer else "")
"""


class Forward:
    """A node's port at 127.0.0.2: it passes on to the real one, so the gate connects off loopback."""

    def __init__(self, port):
        self.inner, self.open = port, []
        self.server = socket.create_server((AWAY, 0))
        self.port = self.server.getsockname()[1]
        threading.Thread(target=self.accept, daemon=True).start()

    def accept(self):
        while True:
            try:
                near, _ = self.server.accept()
            except OSError:
                return
            far = socket.create_connection(("127.0.0.1", self.inner))
            self.open += [near, far]
            for pair in ((near, far), (far, near)):
                threading.Thread(target=self.pump, args=pair, daemon=True).start()

    @staticmethod
    def pump(source, sink):
        try:
            while data := source.recv(65536):
                sink.sendall(data)
            sink.shutdown(socket.SHUT_WR)
        except OSError:
            pass

    def close(self):
        for each in (self.server, *self.open):
            each.close()


@pytest.fixture
def air_gap(monkeypatch):
    """The air gap, on before any gate starts: named before `cluster` in a test's arguments."""
    monkeypatch.setenv(AIR_GAP, "on")


@pytest.fixture
def cluster(machines, tmp_path, monkeypatch):  # noqa: F811 - the fixture above
    """The primary's gate, with its two nodes where the audit sees another machine."""
    front, *others = machines
    ports = [Forward(node.link) for node in others]
    rows = {
        name: {"host": AWAY, "port": port.port, "tested": True, **PASSED}
        for name, port in zip((NODE, OTHER), ports, strict=True)
    }
    (front.folder / NODES_FILE).write_text(json.dumps({"version": 1, "nodes": rows}))
    for name in rows:
        NodePairing.record_path(name).parent.mkdir(parents=True, exist_ok=True)
        NodePairing.record_path(name).write_text("{}")
    monkeypatch.setattr(model_gate, "GATE_DIR", front.folder)
    monkeypatch.setattr(ClusterConnections, "gate_pids", staticmethod(lambda: [front.process.pid]))
    monkeypatch.setattr(
        ClusterConnections, "on_this_machine", staticmethod(lambda address: address == "127.0.0.1")
    )
    strace = tmp_path / "bin" / "strace"
    strace.parent.mkdir()
    strace.write_text(SESSION.format(python=sys.executable, prompt=PROMPT))
    strace.chmod(0o755)
    monkeypatch.setenv("AUDIT_FLAG_FILE", str(tmp_path / "session-flag"))
    monkeypatch.setenv("PATH", f"{strace.parent}{os.pathsep}{os.environ['PATH']}")
    monkeypatch.setenv("CODEX_HOME", str(tmp_path / "codex-home"))
    front.until(lambda: front.turn() in "ab")  # the gate has read the list and asked the nodes
    yield front, others, ports
    for port in ports:
        port.close()


def audit(front, answering=(), **options):
    """Run the audit; the nodes' models take a moment for their answer, as real ones do."""
    for node in answering:
        node.engine.free.clear()
        threading.Timer(1.0, node.engine.free.set).start()
    return EgressAudit.run(
        ragon_bin="/opt/ragon", vllm_host=f"http://127.0.0.1:{front.port}", **options
    )


def asked(machine):
    """Whether a machine's engine got the audit's request.

    Not any request: a node that leaves the list fails what runs there, the gate gives that to
    another machine, and the node's engine may still get it later.
    """
    return any(PROMPT.encode() in body for body in machine.engine.bodies)


def alone(front):
    """Whether the gate has let go of its nodes.

    An answer of its own model does not say so: on a busy machine the nodes may be down for a
    moment. While it has nodes it refuses a request that is too long for each of them; without
    nodes its engine gets it. The last connections to the nodes close a little later.
    """
    answer = front.post({"model": "m", "input": "x" * TOO_LONG, "stream": True})
    process = Path(f"/proc/{front.process.pid}")
    return answer.startswith(b"HTTP/1.1 200 ") and not ClusterConnections.look(process)


def answered(others, ports):
    """Where the one node is that ran the audit's request."""
    [where] = [
        f"{AWAY}:{port.port}" for node, port in zip(others, ports, strict=True) if asked(node)
    ]
    return where


def test_with_the_air_gap_on_a_node_answers_and_the_audit_passes(
    air_gap, cluster, capsys, tmp_path
):
    front, others, ports = cluster
    for machine in (front, *others):  # each gate runs with it, not only the audit
        started_with = Path(f"/proc/{machine.process.pid}/environ").read_bytes().split(b"\0")
        assert f"{AIR_GAP}=on".encode() in started_with
    assert audit(front, others, write_json=True) == 0
    assert (tmp_path / "session-flag").read_text() == "on"
    # The request went to the primary's gate, and the gate sent it on: the node has it.
    where = answered(others, ports)
    assert not asked(front)
    out = capsys.readouterr().out
    for name, port in zip((NODE, OTHER), ports, strict=True):
        assert f"node {name} at {AWAY}:{port.port} (" in out
    assert f"{where} (seen during" in out
    assert "looked at every 20 ms" in out and "does not prove that there was no other" in out
    [result] = (tmp_path / "codex-home" / "audit").glob("*.json")
    found = json.loads(result.read_text())["cluster_connections"]
    assert found["declared"] == sorted(f"{AWAY}:{port.port}" for port in ports)
    assert where in found["seen"] and set(found["seen"]) <= set(found["declared"])


def test_a_connection_to_a_machine_that_is_not_paired_fails_the_audit(cluster, capsys):
    front, others, ports = cluster
    for name in (NODE, OTHER):
        NodePairing.record_path(name).unlink()
    assert audit(front, others) == 1
    where = answered(others, ports)
    assert f"gate connected to {where}: not a node of this cluster" in capsys.readouterr().out


def test_a_client_of_the_gate_is_no_connection_of_the_gate(cluster):
    front, _, _ = cluster
    with socket.create_connection(("127.0.0.1", front.port), source_address=(AWAY, 0)) as client:
        client.sendall(b"GET ")
        time.sleep(0.5)
        seen = ClusterConnections.look(Path(f"/proc/{front.process.pid}"))
        assert f"{AWAY}:{client.getsockname()[1]}" not in seen


@pytest.mark.parametrize("fault", ["list", "docker", "gone"])
def test_what_cannot_be_watched_is_no_pass(cluster, monkeypatch, capsys, fault):
    front, others, _ = cluster
    if fault == "list":
        monkeypatch.setattr(DoorNodeList, "read", classmethod(lambda cls: {"nodes": {"x": 1}}))
    pids = {"docker": [], "gone": [2**22 + 1]}.get(fault, [front.process.pid])
    monkeypatch.setattr(ClusterConnections, "gate_pids", staticmethod(lambda: pids))
    code = audit(front, others)
    out = capsys.readouterr().out
    # A list nobody can read declares nothing, so what the gate then does is a failure.
    assert code == (1 if fault == "list" else 2), out
    assert "✅" not in out


@pytest.mark.parametrize(
    ("text", "code"),
    [('{"version": 1, "nodes": {"', 2), ("", 2), ("[]", 2), (None, 0)],
    ids=["cut", "empty", "another form", "missing"],
)
def test_a_damaged_list_of_nodes_is_no_pass_and_a_missing_one_is_no_doubt(
    cluster, capsys, text, code
):
    front, others, _ = cluster
    DoorNodeList.path().unlink()
    front.until(lambda: alone(front))
    if text is not None:
        DoorNodeList.path().write_text(text)
    assert audit(front) == code
    assert asked(front) and not any(asked(node) for node in others)
    out = capsys.readouterr().out
    assert ("the list of the cluster's nodes cannot be read" in out) == (code != 0)
    assert ("✅" in out) == (code == 0)


@pytest.mark.parametrize("answer", ["missing", "error", "slow", "nonsense"])
def test_a_docker_that_does_not_answer_is_no_pass_without_nodes_too(
    cluster, monkeypatch, capsys, answer
):
    front, others, _ = cluster
    for name in (NODE, OTHER):
        NodePairing.record_path(name).unlink()
    assert ClusterConnections().declared == {}
    monkeypatch.setattr(ClusterConnections, "gate_pids", staticmethod(REAL_GATE_PIDS))
    script = {"error": "exit 1", "slow": "exec sleep 5", "nonsense": "echo no-number"}
    if answer != "missing":
        docker = Path(os.environ["PATH"].split(os.pathsep)[0]) / "docker"
        docker.write_text(f"#!/bin/sh\n{script[answer]}\n")
        docker.chmod(0o755)
        monkeypatch.setattr(cluster_connections, "DOCKER_S", 1.0)
    else:
        real = subprocess.run
        monkeypatch.setattr(
            subprocess,
            "run",
            lambda command, *a, **k: (
                _refuse() if command[0] == "docker" else real(command, *a, **k)
            ),
        )
    assert audit(front, others) == 2
    out = capsys.readouterr().out
    assert "Docker does not say where the primary's gate runs" in out and "✅" not in out


def test_machines_for_remote_sessions_are_declared_when_they_are_paired(cluster):
    front, _, _ = cluster
    peers = [
        {"node_id": NODE, "host": AWAY, "port": 8000},
        {"node_id": "stranger", "host": "127.0.0.3", "port": 8000},
    ]
    (front.folder / PLACEMENT_FILE).write_text(json.dumps({"peers": peers}))
    declared = ClusterConnections().declared
    assert declared[f"{AWAY}:8000"] == NODE
    assert "127.0.0.3:8000" not in declared


def test_a_place_the_gate_refuses_to_dial_is_not_declared(cluster, monkeypatch):
    front, _, _ = cluster
    (front.folder / NODES_FILE).unlink()
    found = {"away.example": ["192.168.1.20", "8.8.8.8"], "near.example": ["192.168.1.21"]}
    monkeypatch.setattr(
        cluster_connections.socket,
        "getaddrinfo",
        lambda host, _port: [(0, 0, 0, "", (address, 0)) for address in found[host]],
    )
    for host, declared in (
        ("8.8.8.8", {}),
        ("away.example", {}),
        ("near.example", {"192.168.1.21:8000": NODE}),
        ("100.64.0.1", {"100.64.0.1:8000": NODE}),
    ):
        peers = [{"node_id": NODE, "host": host, "port": 8000}]
        (front.folder / PLACEMENT_FILE).write_text(json.dumps({"peers": peers}))
        assert ClusterConnections().declared == declared, host


def test_a_machine_that_is_no_primary_is_audited_as_before(monkeypatch):
    def never():
        raise AssertionError("looked for a gate")

    monkeypatch.setattr(ClusterConnections, "gate_pids", staticmethod(never))
    with ClusterConnections() as watched:
        pass
    assert not watched.primary and watched.lines() == [] and watched.record() == {}


@pytest.mark.parametrize(
    ("text", "address"),
    [
        ("0100007F", "127.0.0.1"),
        ("0000000000000000FFFF00000200007F", "127.0.0.2"),
        ("000080FE000000000000000001000000", "fe80::1"),
    ],
)
@pytest.mark.skipif(sys.byteorder != "little", reason="the examples are from such a machine")
def test_addresses_are_read_as_the_kernel_prints_them(text, address):
    assert ClusterConnections._address(text) == address


def test_the_gates_are_the_containers_with_the_label(monkeypatch):
    asked = []

    def run(command, **_):
        asked.append(command)
        text = "abc\ndef\n" if command[1] == "ps" else "12\n0\n"
        return subprocess.CompletedProcess(command, 0, text, "")

    monkeypatch.setattr(subprocess, "run", run)
    assert ClusterConnections.gate_pids() == [12]
    assert asked[0][-1] == "label=ragon.model-gate=1" and asked[1][-2:] == ["abc", "def"]
    monkeypatch.setattr(subprocess, "run", _refuse)
    with pytest.raises(OSError):
        ClusterConnections.gate_pids()


def _refuse(*_, **__):
    raise FileNotFoundError("docker")
