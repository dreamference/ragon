"""The self-test before a node takes requests, and the list it is written to (FRONTDOOR R32, R40 to R42).

Real gates in processes of their own, real certificates, stand-in engines. The primary's gate reads
the list that `ragon-admin node check` writes; nothing here writes that file by itself.
"""

import json
import os
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest

from dreamference import __version__
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
from dreamference.night_shift.night_shift_host import NightShiftHost
from dreamference.node import node_pool_check, node_self_test, node_verdict
from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.door_node_list import DoorNodeList
from dreamference.node.group_endpoint.door_nodes import read_door_nodes
from dreamference.node.node_adapter_sync import NodeAdapterSync
from dreamference.node.node_advertiser import NodeAdvertiser
from dreamference.node.node_browser import NodeBrowser
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_model_sync import NodeModelSync
from dreamference.node.node_monitor_service import NodeMonitorService
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_pool_check import NodePoolCheck
from dreamference.node.node_pool_timer import MODEL_UNIT, SERVICE_UNIT, TIMER_UNIT, NodePoolTimer
from dreamference.node.node_self_test import SAME_MODEL, NodeSelfTest
from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server import model_gate
from dreamference.vllm_server.model_gate import ModelGate
from tests.test_cluster_certificates import (  # noqa: F401 - fixtures
    NODE,
    OTHER,
    authority,
    nodes,
    primary,
    pytestmark,
)
from tests.test_front_door_gate import CHAT, PRIMARY, Engine, Machine
from tests.test_node import PLENTY_OF_DISK, SYNC_KEY, model_cache
from tests.test_node_report import left_running, started  # noqa: F401 - a fixture

MINIMA = "qwen3.8-27b-minima-nvfp4-dflash2"
# Slow enough that a loaded machine does not halve the speed by itself.
PACE = 0.03
FLASH = "qwen3.8-flash-next-nvfp4-mtp"


def build(key):
    revision = ModelMatrixRegistry.get_launch_overrides(key).get("revision")
    repo = ModelMatrixRegistry.resolve_hf_repo(key)
    return f"{repo}@{revision}" if revision else repo


class Talker(Engine):
    """An engine that streams chat completions, `pause` seconds between two of its ten pieces."""

    def __init__(self, model):
        super().__init__(model)
        self.pause, self.status, self.cut, self.tests = PACE, 200, False, 0
        self.meanwhile = None

    def answer(self, call, body):
        if call.path != CHAT:
            super().answer(call, body)
            return
        self.tests += 1
        if self.meanwhile:
            self.meanwhile()
        if self.status != 200:
            call.reply(self.status, b'{"error":{}}')
            return
        assert json.loads(body)["model"] == self.model, "an engine knows only its own name"
        events = [{"choices": [{"delta": {"content": "one, "}}]}] * 10
        events.append({"choices": [], "usage": {"completion_tokens": 21}})
        call.send_response(200)
        call.send_header("Content-Type", "text/event-stream")
        call.end_headers()
        for event in events:
            call.wfile.write(f"data: {json.dumps(event)}\n\n".encode())
            call.wfile.flush()
            time.sleep(self.pause)
        if not self.cut:
            call.wfile.write(b"data: [DONE]\n\n")


class Cluster:
    """A primary and two nodes; `off` nodes are on no network, `infos` is what each says of itself."""

    def __init__(self, tmp_path, made, monkeypatch):
        self.tmp_path, self.nodes = tmp_path, made
        self.machines, self.off, self.infos, self.looked = {}, set(), {}, []
        self.started = []  # every machine ever made: a replaced one still has its process
        self.used = ""
        self.front = self.machine(PRIMARY, ClusterTls.directory(), "m")
        try:
            for node_id in (NODE, OTHER):
                assert made[node_id].certify() == ""
            NodeCertificate.ensure_primary()
            monkeypatch.setattr(model_gate, "GATE_DIR", self.front.folder)
            monkeypatch.setattr(
                NodeAdvertiser, "model_port", classmethod(lambda cls: self.front.port)
            )
            monkeypatch.setattr(
                ModelGate, "engine_port", classmethod(lambda cls, port: self.front.engine.port)
            )
            # The stand-ins have no fixed distance between the model's port and the link's.
            links = lambda cls, port: next(  # noqa: E731
                (each.link for each in self.machines.values() if each.port == port), port
            )
            monkeypatch.setattr(ModelGate, "link_port", classmethod(links))
            monkeypatch.setattr(NodePairing, "model_probe_addresses", classmethod(self.browse))
            monkeypatch.setattr(NodePairing, "run", classmethod(self.run))
        except BaseException:  # the fixture gets no cluster to close (#2979)
            self.close()
            raise

    def machine(self, node_id, folder, model, key=SYNC_KEY, version=__version__):
        made = Machine(self.tmp_path / f"gate-{node_id}", node_id, Talker(model), folder)
        self.machines[node_id] = made
        self.started.append(made)
        self.serve(made, key, version)
        return made

    @staticmethod
    def serve(machine, key=SYNC_KEY, version=__version__):
        text = json.dumps({"version": version, "build": build(key) if key in MATRIX else key})
        (machine.folder / "served.json").write_text(text)

    def node(self, node_id, model, **served):
        made = self.machine(node_id, self.nodes[node_id].folder, model, **served)
        made.until(lambda: made.is_open(made.link))
        return made

    def pair(self, *node_ids):
        for node_id in node_ids:
            NodePairing._save(self.nodes[node_id].record)

    def browse(self, _, node_ids):
        self.looked.append(sorted(node_ids))
        return {
            node: [f"127.0.0.1:{self.machines[node].port}"]
            if node in self.machines and node not in self.off
            else []
            for node in node_ids
        }

    def run(self, _, record, request, capture=True, input_text=None, timeout=None, **__):
        assert timeout, "a node that hangs would hold up all the others"
        node = record["node"]
        if node in self.off:
            return subprocess.CompletedProcess([], 255, "", "no route to host")
        if request == "first-model":
            return subprocess.CompletedProcess([], 0, json.dumps({"in_use": self.used}), "")
        assert request == "info"
        info = {"node": node, "version": __version__, "runner": None, **self.infos.get(node, {})}
        return subprocess.CompletedProcess([], 0, json.dumps(info), "")

    def answered(self):
        """Which model the primary's gate has a request answered by, once it knows its nodes."""
        return self.front.turn()

    def close(self):
        failed = []
        for machine in self.started:  # every one: a replaced machine still has its process
            try:
                machine.close()
            except Exception as error:  # noqa: BLE001 - the others must still be stopped
                failed.append(error)
        if failed:
            raise failed[0]


MATRIX = ModelMatrixRegistry.MATRIX


@pytest.fixture
def cluster(nodes, tmp_path, monkeypatch):  # noqa: F811 - the fixture above
    made = Cluster(tmp_path, nodes, monkeypatch)
    yield made
    made.close()


def test_closing_the_cluster_stops_every_gate_it_started_also_one_a_node_call_replaced(cluster):
    """#2979: a second `node()` for one id used to orphan the first gate, alive after the run."""
    cluster.node(NODE, "a")
    first = cluster.machines[NODE]
    cluster.node(NODE, "a")
    assert cluster.machines[NODE] is not first
    started = [first, cluster.machines[NODE], cluster.front]  # noqa: F811 - the fixture above
    cluster.close()
    assert [each.process.poll() is not None for each in started] == [True, True, True]


def test_a_cluster_that_fails_while_it_is_set_up_stops_its_gate(
    nodes,  # noqa: F811 - the fixture above
    tmp_path,
    monkeypatch,
    started,  # noqa: F811 - the fixture above
):
    """#2979: the fixture never gets the cluster, so the setup itself stops what it started."""

    def broken():
        raise RuntimeError("no certificate")

    monkeypatch.setattr(NodeCertificate, "ensure_primary", broken)
    with pytest.raises(RuntimeError, match="no certificate"):
        Cluster(tmp_path, nodes, monkeypatch)
    assert left_running(started) == [False]


def row(node_id=NODE):
    return DoorNodeList.rows()[node_id]


def test_a_new_node_gets_the_model_and_is_ready_only_after_its_self_test(
    cluster,
    primary,  # noqa: F811
    monkeypatch,
    tmp_path,
):
    """R40, R41: paired, copied to, started, tested, and only then a request goes there."""
    here, there = tmp_path / "here", tmp_path / "there"
    monkeypatch.setenv("HF_HUB_CACHE", str(here))
    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: []))
    repos = NodeModelSync.repos(SYNC_KEY)
    for repo in repos:
        model_cache(
            here,
            repo,
            {"model.safetensors": repo.encode() * 90, "config.json": b"{}"},
            revision=ModelMatrixRegistry.pinned_revision(repo) or "a" * 40,
        )
    receiver = (
        f"import os, sys; os.environ['HF_HUB_CACHE'] = {str(there)!r}; "
        f"sys.path.insert(0, {str(Path(__file__).resolve().parent.parent)!r}); {PLENTY_OF_DISK}"
        "from dreamference.node.node_model_sync import NodeModelSync; "
        "sys.exit(NodeModelSync.receive(sys.argv[1], int(sys.argv[2])))"
    )

    def ssh_command(cls, record, request):
        assert request.startswith("model-receive "), request
        return [sys.executable, "-c", receiver, *request.split()[1:]]

    started = []  # noqa: F811 - the fixture above

    def first_model(key):
        assert (there / NodeModelSync.folder_name(repos[0])).is_dir(), "started without its files"
        started.append(key)
        cluster.node(NODE, "a").engine.free.clear()
        return subprocess.CompletedProcess([], 0, "", "")

    monkeypatch.setattr(NodePairing, "ssh_command", classmethod(ssh_command))

    def run(cls, record, request, **more):
        if request in ("info", "first-model"):
            return cluster.run(cls, record, request, **more)
        if request.startswith("first-model "):
            return first_model(request.split()[1])
        return subprocess.CompletedProcess([], 2, "", "refused")

    monkeypatch.setattr(NodePairing, "run", classmethod(run))
    monkeypatch.setattr(
        NodePairing,
        "model_probe_addresses",
        classmethod(lambda cls, ids: {each: ["127.0.0.1:1"] for each in ids}),
    )

    cluster.pair(NODE)
    NodePoolCheck.paired(NODE)
    assert ("start", "--no-block", SERVICE_UNIT) in primary
    assert ("enable", "--now", TIMER_UNIT) in primary
    assert NodePoolCheck.run() == 0
    unit = MODEL_UNIT.replace("@", f"@{NODE}")
    assert ("start", "--no-block", unit) in primary
    assert (row()["tested"], row()["waiting"]) == (False, node_verdict.LOADING)
    assert cluster.answered() == "m"

    assert NodePoolCheck.run(send_model=NODE) == 0
    assert started == [SYNC_KEY]
    monkeypatch.setattr(NodePairing, "model_probe_addresses", classmethod(cluster.browse))
    node = cluster.machines[NODE]
    assert DoorNodeList.read()["new"] == []
    cluster.infos[NODE] = {"runner": "a Night Shift run"}
    assert NodePoolCheck.run() == 0
    assert row()["waiting"] == node_verdict.HELD and node.engine.tests == 0
    assert cluster.answered() == "m", "a node that is not tested yet takes nothing"
    cluster.infos.clear()
    node.engine.free.set()
    assert NodePoolCheck.run() == 0
    assert (row()["tested"], row()["problem"], row()["waiting"]) == (True, "", "")
    assert row()["speed"] > 0 and node.engine.tests
    cluster.front.until(lambda: cluster.answered() == "a")


@pytest.mark.parametrize(
    "served,problem,words",
    [
        ({"version": "0.0.1"}, "version", "0.0.1"),
        ({"key": "/models/home-made"}, "build", "/models/home-made"),
        ({"key": f"{ModelMatrixRegistry.resolve_hf_repo(SYNC_KEY)}@123"}, "build", "@123"),
        ({"key": FLASH}, "model", FLASH),
    ],
)
def test_another_version_or_an_unsupported_build_is_held_out_with_the_reason(
    cluster, capsys, served, problem, words
):
    """R32, R42; and a later pass clears it. No generation runs on a node that is not right."""
    node = cluster.node(NODE, "a", **served)
    cluster.pair(NODE)
    assert NodePoolCheck.run() == 0
    assert (row()["tested"], row()["problem"]) == (False, problem)
    assert words in row()["detail"]
    assert f"held out ({problem})" in capsys.readouterr().out
    assert node.engine.tests == 0
    assert read_door_nodes(cluster.front.folder)[NODE].problem == problem
    assert cluster.answered() == "m"
    cluster.serve(node)
    assert NodePoolCheck.run() == 0
    assert (row()["tested"], row()["problem"], row()["detail"]) == (True, "", "")
    cluster.front.until(lambda: cluster.answered() == "a")


def test_the_primary_compares_with_the_version_its_gate_runs(tmp_path, monkeypatch):
    """After `updates:restart` the gate is newer than the start that wrote the file."""
    monkeypatch.setattr(DoorNodeList, "path", lambda: tmp_path / "nodes.json")
    (tmp_path / "served.json").write_text(json.dumps({"version": "1", "build": "m"}))
    (tmp_path / "gate-version.json").write_text(json.dumps({"version": "2"}))
    assert NodePoolCheck.own_model() == ("2", "m")


def test_the_pool_ignores_a_non_string_gate_version(tmp_path, monkeypatch):
    monkeypatch.setattr(DoorNodeList, "path", lambda: tmp_path / "nodes.json")
    (tmp_path / "served.json").write_text(json.dumps({"version": "1", "build": "m"}))
    (tmp_path / "gate-version.json").write_text(json.dumps({"version": 2}))
    assert NodePoolCheck.own_model() == ("1", "m")


def test_an_upgraded_primary_gets_its_list_without_a_new_pairing(cluster, primary):  # noqa: F811
    """Two nodes that were paired before this release; one serves another supported build."""
    cluster.node(NODE, "a", key=MINIMA)
    cluster.pair(NODE, OTHER)
    cluster.off.add(OTHER)
    assert not DoorNodeList.path().exists()
    NodePoolCheck.follow_nodes()
    assert ("start", "--no-block", SERVICE_UNIT) in primary
    assert NodePoolCheck.run() == 0
    assert row()["tested"] and OTHER not in DoorNodeList.rows()
    cluster.off.clear()
    assert NodePoolCheck.run() == 0
    assert not any(MODEL_UNIT.split("@")[0] in str(call) for call in primary), (
        "a node that was paired before is never given a model"
    )
    cluster.node(OTHER, "b")
    assert NodePoolCheck.run() == 0
    assert row(OTHER)["tested"]
    cluster.front.until(lambda: cluster.answered() in "ab")


def test_the_model_servers_start_has_the_nodes_looked_at(primary, nodes, monkeypatch):  # noqa: F811
    """The only thing that starts the timer on a primary whose nodes were paired before."""
    done = subprocess.CompletedProcess([], 0, "", "")
    monkeypatch.setattr(subprocess, "run", lambda *_, **__: done)
    monkeypatch.setattr(ModelGate, "probe", classmethod(lambda cls, host, timeout=2.0: {"gate": 1}))
    look = ("start", "--no-block", SERVICE_UNIT)
    assert ModelGate.start(8000, "image")
    assert look not in primary, "a single box has no nodes"
    NodePairing._save(nodes[NODE].record)
    assert ModelGate.start(8000, "image")
    assert look in primary and ("enable", "--now", TIMER_UNIT) in primary


def test_a_node_that_moved_is_found_by_its_certificate(cluster):
    node = cluster.node(NODE, "a")
    cluster.node(OTHER, "b")
    cluster.pair(NODE)
    assert NodePoolCheck.run() == 0
    cluster.looked.clear()
    assert NodePoolCheck.run() == 0
    assert cluster.looked == [] and node.engine.tests == 1, "nothing to do costs no lookup or test"
    # Another node of the cluster has the old address now.
    DoorNodeList.place(NODE, "127.0.0.1", cluster.machines[OTHER].link)
    assert NodePoolCheck.run() == 0
    assert row()["port"] == node.link and row()["tested"]
    node.stop()
    assert NodePoolCheck.run() == 0
    assert row()["tested"], "a node that is off is Down, which the gate sees; it passed its test"


def test_the_gate_holds_out_a_node_that_is_not_what_was_tested(cluster):
    """Within one check and without the host, until the self-test has passed again."""
    node = cluster.node(NODE, "a")
    cluster.pair(NODE)
    assert NodePoolCheck.run() == 0
    cluster.front.until(lambda: cluster.answered() == "a")
    cluster.serve(node, MINIMA)
    cluster.front.until(lambda: cluster.answered() == "m")
    assert NodePoolCheck.run() == 0
    assert row()["build"] == build(MINIMA) and node.engine.tests == 2
    cluster.front.until(lambda: cluster.answered() == "a")
    cluster.serve(cluster.front, version="9.9.9")  # the primary was updated, its nodes were not
    assert read_door_nodes(cluster.front.folder)[NODE].problem == "version"
    cluster.front.until(lambda: cluster.answered() == "m")
    assert NodePoolCheck.run() == 0
    assert row()["problem"] == "version" and "9.9.9" in row()["detail"]


@pytest.mark.parametrize("fault,words", [({"status": 500}, "500"), ({"cut": True}, "no whole")])
def test_a_node_that_cannot_answer_is_held_out_and_tried_again_later(
    cluster, monkeypatch, fault, words
):
    node = cluster.node(NODE, "a")
    for name, value in fault.items():
        setattr(node.engine, name, value)
    cluster.pair(NODE)
    assert NodePoolCheck.run() == 0
    assert row()["problem"] == node_verdict.GENERATION and words in row()["detail"]
    node.engine.status, node.engine.cut = 200, False
    tests = node.engine.tests
    assert NodePoolCheck.run() == 0
    assert node.engine.tests == tests, "not again at once"
    monkeypatch.setattr(node_pool_check, "AGAIN_S", 0.0)
    assert NodePoolCheck.run() == 0
    assert row()["tested"] and row()["problem"] == ""


def test_a_node_below_half_the_primarys_speed_is_held_out(cluster, monkeypatch):
    monkeypatch.setattr(node_pool_check, "AGAIN_S", 0.0)
    node = cluster.node(NODE, "a")
    node.engine.pause = 6 * PACE
    cluster.pair(NODE)
    assert NodePoolCheck.run() == 0
    assert row()["problem"] == node_verdict.SPEED
    assert node.engine.tests == node_self_test.TRIES
    own = DoorNodeList.read()["primary"]
    assert row()["speed"] < own["speed"] / 2 and own["build"] == build(SYNC_KEY)
    node.engine.pause = PACE
    tests = cluster.front.engine.tests
    assert NodePoolCheck.run() == 0
    assert row()["tested"] and cluster.front.engine.tests == tests, "the primary is measured once"


def test_a_slow_answer_beside_others_and_a_job_that_comes_in_between_are_no_verdict(cluster):
    node = cluster.node(NODE, "a")
    judged = NodeSelfTest._judged
    assert judged(4.0, 10.0, busy=True).waiting == node_verdict.BUSY
    assert judged(4.0, 10.0, busy=False).problem == node_verdict.SPEED
    assert judged(5.0, 10.0, busy=False) == judged(5.0, None, busy=True)
    cluster.pair(NODE)
    run = {"run": "r", "heartbeat": time.time(), "networks": ["10.0.0.0/8"], "until": 5}
    held = node.folder / "run.json"
    node.engine.status = 500
    node.engine.meanwhile = lambda: held.write_text(json.dumps(run))
    assert NodePoolCheck.run() == 0
    assert (row()["tested"], row()["problem"]) == (False, "")
    assert row()["waiting"] == node_verdict.HELD and node.engine.tests == 1
    assert NodePoolCheck.run() == 0
    assert node.engine.tests == 1, "never while a job holds the node"


def test_without_a_reading_of_the_primary_the_speed_is_only_noted(cluster):
    node = cluster.node(NODE, "a")
    node.engine.pause = 6 * PACE
    cluster.front.engine.status = 500
    cluster.pair(NODE)
    assert NodePoolCheck.run() == 0
    assert row()["tested"] and row()["speed"] > 0
    assert DoorNodeList.read()["primary"] == {}


def test_the_list_has_one_writer_and_a_removed_node_stays_out(cluster):
    cluster.pair(NODE, OTHER)
    DoorNodeList.place(NODE, "127.0.0.1", 18200)
    DoorNodeList.place(OTHER, "127.0.0.1", 18201)
    before = DoorNodeList.path().read_bytes()
    with pytest.raises(ValueError, match="not a node"):
        DoorNodeList.place(NODE, "", 18200)
    assert DoorNodeList.path().read_bytes() == before, "one bad row would hide all the others"

    threads = [
        threading.Thread(target=DoorNodeList.note, args=(NODE,), kwargs={f"field{number}": number})
        for number in range(20)
    ]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    assert {f"field{number}" for number in range(20)} <= row().keys(), "no change is lost"

    NodePairing.record_path(NODE).unlink()
    DoorNodeList.forget(NODE)
    DoorNodeList.judged(NODE, "", "", version="1", build="b")  # a test that began before
    DoorNodeList.place(NODE, "127.0.0.1", 18200)
    assert set(DoorNodeList.rows()) == {OTHER}
    NodePairing.record_path(OTHER).unlink()
    DoorNodeList.welcome(OTHER)
    DoorNodeList.keep()
    assert DoorNodeList.rows() == {}
    assert DoorNodeList.read()["new"] == [OTHER], "its pairing may be saved in this moment"

    DoorNodeList.path().write_text('{"version": 2, "nodes": {}}')
    with pytest.raises(ValueError, match="this release"):
        DoorNodeList.welcome(NODE)
    DoorNodeList.path().write_text("")  # a power cut
    DoorNodeList.welcome(NODE)
    assert DoorNodeList.read()["new"] == [NODE]


def test_a_node_that_is_removed_and_paired_again_is_tested_again(cluster):
    cluster.node(NODE, "a")
    cluster.pair(NODE)
    assert NodePoolCheck.run() == 0
    cluster.front.until(lambda: cluster.answered() == "a")
    DoorNodeList.forget(NODE)
    DoorNodeList.place(NODE, "127.0.0.1", cluster.machines[NODE].link)
    cluster.front.until(lambda: cluster.answered() == "m")


def test_a_single_box_and_a_node_look_at_nobody(cluster, primary, monkeypatch, capsys):  # noqa: F811
    NodePoolCheck.follow_nodes()
    assert primary == [], "no timer without nodes"
    monkeypatch.setattr(NodeSettings, "pinned_primary", classmethod(lambda cls: "another"))
    cluster.pair(NODE)
    NodePoolCheck.expect(NODE)
    NodePoolCheck.paired(NODE)
    NodePoolCheck.follow_nodes()
    assert primary == [] and not DoorNodeList.path().exists()
    assert NodePoolTimer.install()
    assert NodePoolCheck.run() == 1
    assert "Only a primary" in capsys.readouterr().out
    assert ("disable", "--now", TIMER_UNIT) in primary


REAL_RUN = NodePairing.run.__func__
# The node takes the connection and then says nothing. `ssh -G` only prints options.
HANGING_SSH = """#!/bin/sh
case " $* " in *" -G "*) exit 0;; esac
exec sleep 40
"""


def test_a_node_that_takes_the_connection_and_hangs_holds_up_no_other(
    cluster, tmp_path, monkeypatch
):
    """Over the real pinned SSH call, with an `ssh` that never ends by itself."""
    cluster.node(NODE, "a")
    cluster.node(OTHER, "b")
    cluster.pair(NODE, OTHER)
    hanging = tmp_path / "hanging-node"
    hanging.write_text(HANGING_SSH)
    hanging.chmod(0o755)
    real_run = subprocess.run

    def with_a_hanging_node(argv, **more):
        return real_run([str(hanging), *argv[1:]] if argv[0] == "ssh" else argv, **more)

    monkeypatch.setattr(subprocess, "run", with_a_hanging_node)
    NodePairing.key_path().parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(NodePairing.key_path())],
        check=True,
        stdin=subprocess.DEVNULL,
    )
    public = NodePairing.key_path().with_suffix(".pub").read_text().split()[:2]
    assert NodePairing.pin_host_keys(NODE, [" ".join(public)])
    monkeypatch.setattr(
        NodePairing, "ssh_command", classmethod(lambda cls, record, request: ["ssh", "h", request])
    )

    def run(cls, record, request, **more):
        real = record["node"] == NODE
        return (REAL_RUN if real else cluster.run)(cls, record, request, **more)

    monkeypatch.setattr(NodePairing, "run", classmethod(run))
    monkeypatch.setattr(node_pool_check, "INFO_S", 1.0)
    began = time.monotonic()
    assert NodePoolCheck.run() == 0
    assert time.monotonic() - began < 25
    assert row(OTHER)["tested"]
    assert (row()["tested"], row()["problem"], row()["waiting"]) == (False, "", "unreachable")


def test_a_name_that_no_server_answers_for_holds_up_no_other_node(cluster, monkeypatch):
    cluster.node(NODE, "a")
    cluster.node(OTHER, "b")
    cluster.pair(NODE, OTHER)
    answer = threading.Event()

    def browse(cls, names):
        if NODE in names:
            answer.wait(60)
        return cluster.browse(cls, names)

    monkeypatch.setattr(NodePairing, "model_probe_addresses", classmethod(browse))
    monkeypatch.setattr(node_pool_check, "PLACES_S", 1.0)
    try:
        assert NodePoolCheck.run() == 0
        assert row(OTHER)["tested"]
        assert not answer.is_set() and NODE not in DoorNodeList.rows()
    finally:
        answer.set()


def test_the_whole_look_at_one_node_has_an_end(cluster, monkeypatch):
    """Whatever it is that hangs; and what it finds after its time is not written."""
    node = cluster.node(NODE, "a")
    cluster.node(OTHER, "b")
    cluster.pair(NODE, OTHER)
    goes_on, held = threading.Event(), NodePoolCheck._held

    def hang(self, record):
        if record["node"] == NODE:
            goes_on.wait(40)
        return held(self, record)

    monkeypatch.setattr(NodePoolCheck, "_held", hang)
    monkeypatch.setattr(node_pool_check, "NODE_S", 8.0, raising=False)
    began = time.monotonic()
    assert NodePoolCheck.run() == 0
    assert time.monotonic() - began < 30
    assert row(OTHER)["tested"]
    assert (row()["tested"], row()["waiting"]) == (False, node_verdict.UNREACHABLE)
    goes_on.set()
    node.until(lambda: node.engine.tests)
    time.sleep(1.5)  # the late test is over: ten pieces, `PACE` apart
    assert not row()["tested"]


def test_a_loaded_node_keeps_its_verdict_and_is_looked_at_again(cluster):
    """R41: the load is read first. Under load even a wrong answer says nothing."""
    node = cluster.node(NODE, "a")
    cluster.pair(NODE)
    assert NodePoolCheck.run() == 0
    before = row()
    cluster.serve(node, MINIMA)
    node.engine.load, node.engine.status = 1, 500
    assert NodePoolCheck.run() == 0
    kept = {name: row()[name] for name in ("tested", "problem", "version", "build", "tested_at")}
    assert kept == {name: before[name] for name in kept}
    assert row()["waiting"] == node_verdict.BUSY and node.engine.tests == 1
    node.engine.load, node.engine.status = 0, 200
    assert NodePoolCheck.run() == 0, "at the next look, not after ten minutes"
    assert (row()["tested"], row()["build"], row()["waiting"]) == (True, build(MINIMA), "")


@pytest.mark.parametrize("fault", [{"pause": 1.0}, {"status": 429}, {"load_comes": True}])
def test_a_test_without_a_clear_end_is_no_verdict(cluster, monkeypatch, fault):
    """It took too long, the node says that it is busy, or others came while it ran."""
    monkeypatch.setattr(node_self_test, "GENERATION_S", 3.0)
    node = cluster.node(NODE, "a")
    if fault.pop("load_comes", False):
        node.engine.status = 500
        node.engine.meanwhile = lambda: setattr(node.engine, "load", 1)
    for name, value in fault.items():
        setattr(node.engine, name, value)
    cluster.pair(NODE)
    assert NodePoolCheck.run() == 0
    assert (row()["tested"], row()["problem"]) == (False, "")
    assert row()["waiting"] == node_verdict.BUSY and node.engine.tests
    node.engine.pause, node.engine.status = PACE, 200
    node.engine.load, node.engine.meanwhile = 0, None
    assert NodePoolCheck.run() == 0
    assert (row()["tested"], row()["waiting"]) == (True, "")


def test_a_pass_belongs_to_the_model_the_primary_serves(cluster):
    """R32: after a change of the primary's model the node is out until it passed for the new one."""
    node = cluster.node(NODE, "a")
    cluster.pair(NODE)
    assert NodePoolCheck.run() == 0
    cluster.front.until(lambda: cluster.answered() == "a")
    cluster.serve(cluster.front, FLASH)
    assert read_door_nodes(cluster.front.folder)[NODE].problem == "model"
    cluster.front.until(lambda: cluster.answered() == "m")
    assert NodePoolCheck.run() == 0
    assert (row()["tested"], row()["problem"]) == (False, node_verdict.MODEL)
    # Another build of the node's own model: tested again, and in.
    cluster.serve(cluster.front, MINIMA)
    tests = node.engine.tests
    assert NodePoolCheck.run() == 0
    assert row()["tested"] and node.engine.tests > tests
    cluster.front.until(lambda: cluster.answered() == "a")


def test_a_row_that_does_not_say_what_was_tested_is_tested_again(cluster):
    node = cluster.node(NODE, "a")
    cluster.pair(NODE)
    listed = {"host": "127.0.0.1", "port": node.link, "tested": True}
    text = json.dumps({"version": 1, "nodes": {NODE: listed}})
    DoorNodeList.path().write_text(text)
    assert not read_door_nodes(cluster.front.folder)[NODE].tested
    assert NodePoolCheck.run() == 0
    assert node.engine.tests and row()["version"] == __version__
    assert read_door_nodes(cluster.front.folder)[NODE].tested


def test_a_primary_with_a_model_of_its_own_passes_no_node(cluster):
    """Its model is not in the matrix, so no node can be shown to serve the same one."""
    node = cluster.node(NODE, "a")
    cluster.serve(cluster.front, "/models/home-made")
    cluster.pair(NODE)
    assert NodePoolCheck.run() == 0
    assert (row()["tested"], row()["problem"]) == (False, node_verdict.MODEL)
    assert "/models/home-made" in row()["detail"] and node.engine.tests == 0
    (cluster.front.folder / "served.json").unlink()
    assert NodePoolCheck.run() == 0
    assert not row()["tested"] and row()["waiting"] == node_verdict.LOADING


@pytest.fixture
def new_node(cluster, monkeypatch):
    """A node that was just paired and gives no report; the requests it gets beside `info`."""
    asked = []

    def run(cls, record, request, **more):
        if request in ("info", "first-model"):
            return cluster.run(cls, record, request, **more)
        asked.append(request)
        return subprocess.CompletedProcess([], 75, "", "")

    monkeypatch.setattr(NodePairing, "run", classmethod(run))
    monkeypatch.setattr(
        NodePairing,
        "model_probe_addresses",
        classmethod(lambda cls, ids: {each: ["127.0.0.1:1"] for each in ids}),
    )
    # Its models endpoint does not answer.
    monkeypatch.setattr(NightShiftHost, "served_model", classmethod(lambda cls, *_, **__: None))
    cluster.pair(NODE)
    NodePoolCheck.paired(NODE)
    return asked


COPIED = "ragon-cluster-node-model@"


def test_a_silent_models_endpoint_is_not_an_empty_node(cluster, primary, new_node):  # noqa: F811
    cluster.used = "a server runs on its model port"
    assert NodePoolCheck.run() == 0
    assert not any(COPIED in str(call) for call in primary)
    assert cluster.used in row()["detail"] and row()["waiting"] == node_verdict.LOADING
    cluster.used = ""
    assert NodePoolCheck.run() == 0
    assert any(COPIED in str(call) for call in primary)


def test_the_first_copy_leaves_what_the_node_has_by_then(cluster, new_node, monkeypatch):
    synced = []
    monkeypatch.setattr(
        NodeModelSync, "sync", classmethod(lambda cls, name, key, **_: synced.append(key) or 0)
    )
    monkeypatch.setattr(
        NodeAdapterSync,
        "send_to",
        classmethod(lambda cls, *_, **how: synced.append(how) or (0, [])),
    )
    assert NodePoolCheck.run() == 0
    # Something was started while the copy waited for its turn: nothing is copied.
    cluster.used = "a server runs on its model port"
    assert NodePoolCheck.run(send_model=NODE) == 0
    assert synced == [] and new_node == []
    # And while it ran: the node says so when it is asked to start the model.
    cluster.used = ""
    assert NodePoolCheck.run(send_model=NODE) == 0
    assert synced == [SYNC_KEY, {"keep": True}], "an adapter of the same name stays"
    assert new_node == [f"first-model {SYNC_KEY}"], "never `set-model`, which stops the server"
    assert row()["waiting"] == node_verdict.LOADING and "in use" in row()["detail"]


def test_node_check_sends_the_model_only_when_it_is_asked_to(
    cluster, new_node, monkeypatch, tmp_path
):
    """Through the command line: `node check` alone copies nothing to the new node."""
    synced = []
    monkeypatch.setattr(
        NodeModelSync, "sync", classmethod(lambda cls, name, key, **_: synced.append(key) or 0)
    )
    monkeypatch.setattr(
        NodeAdapterSync,
        "send_to",
        classmethod(lambda cls, *_, **how: synced.append(how) or (0, [])),
    )

    def node_check(*flags):
        with pytest.raises(SystemExit) as end:
            DreamferenceCLIController.run_cli(
                ["--config", str(tmp_path / "d.toml"), "node", "check", *flags]
            )
        return end.value.code

    assert node_check() == 0
    assert synced == [] and new_node == []
    assert node_check("--send-model", NODE) == 0
    assert synced == [SYNC_KEY, {"keep": True}]
    assert new_node == [f"first-model {SYNC_KEY}"]


def test_a_primary_whose_last_node_is_gone_removes_its_timer(cluster, primary):  # noqa: F811
    cluster.node(NODE, "a")
    cluster.pair(NODE)
    NodePoolCheck.follow_nodes()
    unit = NodeMonitorService.unit_dir() / TIMER_UNIT
    assert NodePoolCheck.run() == 0
    assert unit.is_file() and ("disable", "--now", TIMER_UNIT) not in primary
    NodePairing.record_path(NODE).unlink()
    assert NodePoolCheck.run() == 0
    assert not unit.exists() and ("disable", "--now", TIMER_UNIT) in primary
    assert DoorNodeList.rows() == {}
    cluster.pair(NODE)
    NodePoolCheck.paired(NODE)
    assert unit.is_file(), "the next pairing starts it again"


def test_a_check_leaves_the_timer_to_a_node_that_is_being_paired(cluster, primary):  # noqa: F811
    """It may run between the mark and the saved pairing, and the pairing may be cut off then."""
    unit = NodeMonitorService.unit_dir() / TIMER_UNIT
    NodePoolCheck.expect(NODE)
    assert unit.is_file()
    assert NodePoolCheck.run() == 0
    assert unit.is_file() and DoorNodeList.read()["new"] == [NODE]
    long_ago = time.time() - node_pool_check.PAIRING_S - 60
    os.utime(DoorNodeList.path(), (long_ago, long_ago))
    assert NodePoolCheck.run() == 0
    assert not unit.exists(), "that pairing never came"


def test_a_pairing_that_begins_while_the_timer_is_removed_keeps_it(
    cluster,
    primary,  # noqa: F811
    monkeypatch,
):
    remove = NodePoolTimer.remove

    def marked_right_before(cls):
        NodePoolCheck.expect(NODE)
        return remove()

    monkeypatch.setattr(NodePoolTimer, "remove", classmethod(marked_right_before))
    assert NodePoolCheck.run() == 0
    assert (NodeMonitorService.unit_dir() / TIMER_UNIT).is_file()


def test_a_listed_node_without_a_speed_is_shown(cluster, capsys):
    """A row of an earlier release has none, and a node that is off is not tested again."""
    cluster.pair(NODE, OTHER)
    cluster.node(OTHER, "b")
    listed = {"host": "127.0.0.1", "port": 9, "tested": True}
    DoorNodeList.path().write_text(json.dumps({"version": 1, "nodes": {NODE: listed}}))
    assert NodePoolCheck.run() == 0
    shown = NodePoolCheck.lines()
    assert len(shown) == 2 and all("passed its self-test" in line for line in shown)
    assert set(shown) <= set(capsys.readouterr().out.splitlines())


def test_a_node_whose_pairing_is_not_confirmed_is_not_listed(cluster, capsys):
    """#1756: its record is there from before the key was sent, and nobody has said who it is."""
    cluster.pair(NODE)
    cluster.node(NODE, "a")
    NodePairing._save({**NodePairing.stored(NODE), "unconfirmed": True})
    assert NodePoolCheck.run() == 0
    assert DoorNodeList.rows() == {}
    assert "its pairing is not confirmed" in capsys.readouterr().out
    NodePairing.publish(NodePairing.stored(NODE))
    assert NodePoolCheck.run() == 0
    assert row()["tested"]


@pytest.mark.parametrize("mark", ["unpair_confirmed", "wipe_confirmed"])
def test_a_node_whose_key_was_given_back_is_neither_asked_nor_given_work(
    cluster, monkeypatch, capsys, mark
):
    """#1961: the record stays while another account of the node still has the key."""
    cluster.pair(NODE, OTHER)
    cluster.node(NODE, "a")
    cluster.node(OTHER, "b")
    assert NodePoolCheck.run() == 0 and NODE in DoorNodeList.rows()
    NodePairing._save({**NodePairing.stored(NODE), mark: True})
    asked, report = [], NodeSelfTest.report
    monkeypatch.setattr(
        NodeSelfTest,
        "report",
        lambda self, node, *where: asked.append(node) or report(self, node, *where),
    )
    capsys.readouterr()
    assert NodePoolCheck.run() == 0
    assert NODE not in asked and list(DoorNodeList.rows()) == [OTHER]
    shown = capsys.readouterr().out
    assert "gave the key back" in shown and "not found on the network" not in shown


@pytest.mark.parametrize("mark", ["unpair_confirmed", "wipe_confirmed"])
def test_an_unconfirmed_account_that_gave_the_key_back_is_not_to_be_paired_again(
    cluster, capsys, mark
):
    """#1961: the record of an attempt that was taken back stays for the node's other accounts."""
    cluster.pair(NODE)
    NodePairing._save({**NodePairing.stored(NODE), "unconfirmed": True, mark: True})
    assert NodePoolCheck.run() == 0
    shown = capsys.readouterr().out
    assert "gave the key back" in shown and "pair it again" not in shown


def test_the_builds_of_one_model_are_entries_of_the_matrix():
    assert all(key in MATRIX for builds in SAME_MODEL for key in builds)
    assert NodeSelfTest.shipped(build(SYNC_KEY)) == SYNC_KEY
    assert NodeSelfTest.shipped(build(MINIMA)) == MINIMA
    assert NodeSelfTest.shipped(None) is None


def test_the_speed_self_test_goes_on_when_the_engine_key_file_is_not_text(tmp_path, monkeypatch):
    """Bug #4325: a key file that is not UTF-8 ended the measurement with a decode error."""
    from dreamference.night_shift.night_shift_queue import NightShiftQueue
    from dreamference.vllm_server.adapter_serving import KEY_FILE, AdapterServing
    from dreamference.vllm_server.model_gate import ModelGate

    (tmp_path / KEY_FILE).write_bytes(b"\xff\xfe\x80 not text")
    monkeypatch.setattr(AdapterServing, "gate_dir", classmethod(lambda cls: tmp_path))
    monkeypatch.setattr(NightShiftHost, "served_model", classmethod(lambda cls, *_, **__: ("m", 1)))
    monkeypatch.setattr(
        NightShiftHost, "metrics", classmethod(lambda cls, *_, **__: {"running": 0})
    )
    monkeypatch.setattr(
        ModelGate, "state", classmethod(lambda cls: {"state": node_pool_check.OPEN})
    )
    monkeypatch.setattr(NightShiftQueue, "runner_holder", classmethod(lambda cls: None))
    seen = []

    def generation(self, engine, *_, **__):
        seen.append(engine)
        return 12.5

    monkeypatch.setattr(NodeSelfTest, "generation", generation)
    assert NodePoolCheck._measure_own() == 12.5
    assert len(seen) == 1
    assert seen[0].engine_key == ""
