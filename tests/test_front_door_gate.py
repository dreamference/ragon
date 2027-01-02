"""The gate sends model requests to the cluster's nodes (FRONTDOOR §2.4), and without nodes it does not.

Each gate runs as its container runs it: the files `ModelGate.start` copies, isolated, in a process
of its own. A primary and two nodes have real certificates; their engines are stand-ins.
"""

import asyncio
import contextlib
import http.server
import json
import re
import socket
import socketserver
import subprocess
import sys
import threading
import time
import urllib.request
from itertools import chain
from pathlib import Path
from types import SimpleNamespace

import pytest

from dreamference.accounts import AccountsService, AccountsStore
from dreamference.admin.runner import AdminRunner
from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.group_endpoint.door_nodes import NODES_FILE, SERVED_FILE
from dreamference.node.group_endpoint.door_request import DoorRequest
from dreamference.node.group_endpoint.placement_request import INTERACTIVE
from dreamference.node.group_endpoint.pool_state import PoolState
from dreamference.node.group_endpoint.session_key import session_key
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_pairing import NodePairing
from dreamference.vllm_server import model_gate
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.model_gate_claude_keys import GROUP_FILE, KEYS_FILE, ThinkingKeys
from dreamference.vllm_server.model_gate_key_usage import FILE as KEY_USAGE_FILE
from dreamference.vllm_server.model_gate_key_usage import ModelGateKeyUsage
from dreamference.vllm_server.model_gate_nodes import ModelGateNodes
from dreamference.vllm_server.model_gate_placement import SETTINGS_FILE
from dreamference.vllm_server.model_gate_service import ModelGateService
from dreamference.vllm_server.model_gate_settings import GATE_DIR_REL, GateSettings
from tests.fixtures.recorded_engine import with_accounts
from tests.test_cluster_certificates import (  # noqa: F401 - fixtures
    NODE,
    OTHER,
    authority,
    nodes,
    primary,
    pytestmark,
)
from tests.test_node_report import (  # noqa: F401 - `started` is a fixture
    Rig,
    _free_port,
    _raw,
    left_running,
    started,
)

PRIMARY = "primary-node"
RESPONSES = "/v1/responses"
CHAT = "/v1/chat/completions"
ASK = "GET /ragon/v1/queue HTTP/1.1\r\nHost: gate\r\nthread-id: {}\r\n\r\n"
USAGE = {"input_tokens": 7, "output_tokens": 3}


def sse(model):
    events = [
        {"type": "response.created", "sequence_number": 0, "response": {"model": model}},
        {"type": "response.output_text.delta", "sequence_number": 1, "delta": "Hello"},
        {"type": "response.completed", "sequence_number": 2, "response": {"usage": USAGE}},
    ]
    return [f"event: {e['type']}\ndata: {json.dumps(e)}\n\n".encode() for e in events]


SERVED = {"version": "1", "build": "b"}
# What a row says of a node that passed its self-test with this primary.
PASSED = {**SERVED, "primary": SERVED["build"]}


class Engine:
    """An engine: it lists its model, tells its load, and answers model requests."""

    ROOM = 1000  # tokens
    running_metric = "sglang:num_running_reqs"

    def __init__(self, model="m", cap=2):
        self.model, self.cap = model, cap
        self.heads, self.bodies = [], []
        self.running = self.left = 0
        self.load = 0  # requests of others that it runs
        self.free = threading.Event()
        self.free.set()
        engine = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"
            server_version, sys_version = "engine", ""

            def date_time_string(self, timestamp=None):
                return "now"

            def log_message(self, *_):
                pass

            def reply(self, status, body, kind="application/json"):
                self.send_response(status)
                self.send_header("Content-Type", kind)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self):
                row = {"id": engine.model, "owned_by": "ragon-engine", "max_model_len": engine.ROOM}
                if self.path == "/v1/models":
                    self.reply(200, json.dumps({"data": [row]}).encode())
                elif self.path == "/metrics":
                    text = f"{engine.running_metric} {engine.load}\n"
                    if engine.cap is not None:
                        text += f"ragon:batch {engine.cap}\n"
                    self.reply(200, text.encode(), "text/plain")
                else:
                    # As the real engine answers a route it does not have.
                    error = {"message": f"no route for GET {self.path}", "type": "not_found"}
                    self.reply(404, json.dumps({"error": error}).encode())

            def do_POST(self):
                engine.heads.append((self.raw_requestline + bytes(self.headers)).decode("latin-1"))
                body = engine.body(self)
                engine.bodies.append(body)
                engine.running += 1
                try:
                    engine.answer(self, body)
                finally:
                    engine.running -= 1
                    self.close_connection = True

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.port = self.server.server_port
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    @staticmethod
    def body(call):
        if "chunked" not in call.headers.get("Transfer-Encoding", ""):
            return call.rfile.read(int(call.headers.get("Content-Length", 0)))
        whole = b""
        while size := int(call.rfile.readline(), 16):
            whole += call.rfile.read(size + 2)[:-2]
        call.rfile.readline()
        return whole

    def answer(self, call, body):
        try:
            asked = dict(json.loads(body))
        except (ValueError, TypeError):
            call.reply(400, b'{"error":{"code":"bad"}}')
            return
        if not asked.get("stream"):
            call.reply(200, json.dumps({"model": self.model, "usage": USAGE}).encode())
            return
        call.send_response(200)
        call.send_header("Content-Type", "text/event-stream")
        call.send_header("Transfer-Encoding", "chunked")
        call.end_headers()
        first, *rest = sse(self.model)
        call.wfile.write(b"%x\r\n%b\r\n" % (len(first), first))
        call.connection.settimeout(0.05)
        while not self.free.is_set():
            try:
                if call.connection.recv(1) == b"":
                    self.left += 1
                    return
            except TimeoutError:
                pass
        call.connection.settimeout(10)
        for piece in rest:
            call.wfile.write(b"%x\r\n%b\r\n" % (len(piece), piece))
        call.wfile.write(b"0\r\n\r\n")

    def stop(self):
        self.free.set()
        self.server.shutdown()
        self.server.server_close()


class Machine(Rig):
    """One machine: its gate's files and process, and its engine."""

    def __init__(self, folder, node_id, engine, certificates=None):
        self.folder, self.engine, self.certificates = folder, engine, certificates
        self.port, self.link = _free_port(), _free_port()
        self.process = None
        self.accounts = None  # the port of an accounts service of the test, never this machine's
        with pytest.MonkeyPatch.context() as patched:
            patched.setattr(model_gate, "GATE_DIR", folder)
            for name in ("stage_tls", "app_server_launcher"):
                patched.setattr(ModelGate, name, classmethod(lambda cls: None))
            patched.setattr(ModelGate, "remove", classmethod(lambda cls, port: None))
            patched.setattr(model_gate.subprocess, "run", lambda *_, **__: None)
            assert ModelGate.start(8000, "image") is False  # no container here: files only
        (folder / "node.json").write_text(json.dumps({"node_id": node_id}))
        (folder / SERVED_FILE).write_text(json.dumps(SERVED))
        self.start()

    def start(self):
        # `-S`: without the packages installed here. The container has none of them, and a gate that
        # finds Ragon's own package would run that and not its copied files.
        command = [sys.executable, "-I", "-S", str(self.folder / "model_gate_service.py")]
        if self.accounts is not None:
            command[3:] = ["-c", with_accounts(self.folder, self.accounts)]
        command += ["--listen", f"127.0.0.1:{self.port}", "--state", str(self.folder)]
        command += ["--upstream", f"127.0.0.1:{self.engine.port}"]
        if self.certificates is not None:
            command += ["--link", f"127.0.0.1:{self.link}"]
            command += ["--cluster-tls", str(self.certificates)]
        with (self.folder / "log").open("ab") as log:
            self.process = subprocess.Popen(command, cwd=self.folder, stderr=log)
        self.opened()

    @property
    def log(self):
        return (self.folder / "log").read_text(encoding="utf-8")

    def post(self, body, *headers, path=RESPONSES):
        """The raw answer to one request."""
        with self.send(body, *headers, path=path) as link:
            return b"".join(iter(lambda: link.recv(65536), b""))

    def send(self, body, *headers, path=RESPONSES):
        data = body if isinstance(body, bytes) else json.dumps(body).encode()
        lines = [f"POST {path} HTTP/1.1", "Host: gate", "Content-Type: application/json", *headers]
        if not any(line.startswith(("Transfer-Encoding", "Content-Length")) for line in headers):
            lines.append(f"Content-Length: {len(data)}")
        link = socket.create_connection(("127.0.0.1", self.port), timeout=30)
        link.sendall("\r\n".join([*lines, "", ""]).encode() + data)
        return link

    def turn(self, session=None, **fields):
        """One streamed turn of a session; the model that answered it."""
        named = [f"thread-id: {session}"] if session else []
        answer = self.post({"model": "m", "input": "hi", "stream": True, **fields}, *named)
        assert answer.startswith(b"HTTP/1.1 200 "), answer
        assert b"Hello" in answer and answer.endswith(b"0\r\n\r\n"), answer
        return re.search(rb'"model": "([^"]+)"', answer)[1].decode()


def a_cluster_of_three(nodes, tmp_path):  # noqa: F811 - the fixture above
    """A primary with the model `m` and two nodes with the models `a` and `b`."""
    for node_id in (NODE, OTHER):
        assert nodes[node_id].certify() == ""
    NodeCertificate.ensure_primary()
    with contextlib.ExitStack() as cleanup:  # every one is closed, also when another fails
        made = []
        for name, node_id, model, certificates in (
            ("p", PRIMARY, "m", ClusterTls.directory()),
            ("a", NODE, "a", nodes[NODE].folder),
            ("b", OTHER, "b", nodes[OTHER].folder),
        ):
            made.append(Machine(tmp_path / name, node_id, Engine(model), certificates))
            cleanup.callback(lambda each=made[-1]: each.close())
        for node in made[1:]:
            node.until(lambda node=node: node.is_open(node.link))
        listed(*made)
        yield made


def closed_after_the_test():
    """A maker of machines that closes every one it made, however the test ends (#2979)."""
    with contextlib.ExitStack() as cleanup:

        def make(*args):
            machine = Machine(*args)
            cleanup.callback(machine.close)
            return machine

        yield make


@pytest.fixture
def machine_of():
    yield from closed_after_the_test()


@pytest.fixture
def machines(nodes, tmp_path):  # noqa: F811 - the fixture above
    yield from a_cluster_of_three(nodes, tmp_path)


def listed(front, *others):
    rows = {
        node_id: {"host": "127.0.0.1", "port": node.link, "tested": True, **PASSED}
        for node_id, node in zip((NODE, OTHER), others, strict=False)
    }
    text = json.dumps({"version": 1, "nodes": rows})
    (front.folder / NODES_FILE).write_text(text, encoding="utf-8")


def both_ready(front):
    """Whether the gate has both nodes in its pool; the first turn needs only one of them."""
    rows = (PoolState(front.folder).fresh() or {"nodes": {}})["nodes"]
    return all(rows.get(node, {}).get("state") == "ready" for node in (NODE, OTHER))


def test_the_gate_of_a_primary_uses_its_nodes(machines):
    front, a, b = machines
    home = front.turn("s1")
    assert home in "ab"
    front.until(lambda: both_ready(front))
    first, second = (a, b) if home == "a" else (b, a)
    body = {"model": "m", "input": "hi", "stream": True, "user": "marie"}
    first.engine.free.clear()
    with front.send(body, "thread-id: s1", "Cookie: sk-secret"):
        front.until(lambda: first.engine.running == 1)
        assert front.turn("s2") == second.engine.model
        with front.send(body, "thread-id: s1"):
            front.until(lambda: first.engine.running == 2)
            second.engine.free.clear()
            with front.send(body), front.send(body):
                front.until(lambda: second.engine.running == 2)
                assert front.turn("s3") == "m", "the primary's own model is last"
                assert front.engine.bodies
    front.until(lambda: (first.engine.left, second.engine.left) == (2, 2))  # the clients left
    first.engine.free.set()
    second.engine.free.set()
    assert front.turn("s1") == home

    assert not any(b"marie" in each for each in first.engine.bodies + second.engine.bodies)
    sent = json.loads(first.engine.bodies[0])
    assert sent["model"] == home, "the primary does not know the name of the node's model"
    assert re.fullmatch("[0-9a-f]{64}", sent["prompt_cache_key"])
    everything = "".join(first.engine.heads).lower()
    assert "sk-secret" not in everything and "thread-id" not in everything

    front.stop()
    front.start()
    assert front.turn("s3") in "ab", "a gate that starts again knows no home"
    assert front.turn("s1") in "ab"


@contextlib.contextmanager
def silent_at_first(port):
    """A port in front of `port` that leaves its first connection without an answer."""
    first = iter([True])

    def pass_on(source, target):
        with contextlib.suppress(OSError):
            while data := source.recv(65536):
                target.sendall(data)
            target.shutdown(socket.SHUT_WR)

    class Relay(socketserver.BaseRequestHandler):
        def handle(self):
            if next(first, False):
                while self.request.recv(65536):  # until the caller gives up
                    pass
                return
            with socket.create_connection(("127.0.0.1", port)) as far:
                back = threading.Thread(target=pass_on, args=(far, self.request), daemon=True)
                back.start()
                pass_on(self.request, far)
                back.join()

    with socketserver.ThreadingTCPServer(("127.0.0.1", 0), Relay) as server:
        server.daemon_threads = True
        server.block_on_close = False
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            yield server.server_address[1]
        finally:
            server.shutdown()


def test_the_gate_of_a_primary_uses_a_node_that_answers_late(
    nodes,  # noqa: F811 - the fixture above
    tmp_path,
    monkeypatch,
):
    """The same when the second node misses its first check, as on a busy machine."""
    write = listed
    with contextlib.ExitStack() as cleanup:

        def late(front, first, second):
            port = cleanup.enter_context(silent_at_first(second.link))
            write(front, first, SimpleNamespace(link=port))

        monkeypatch.setitem(globals(), "listed", late)
        with contextlib.closing(a_cluster_of_three(nodes, tmp_path)) as cluster:
            test_the_gate_of_a_primary_uses_its_nodes(next(cluster))


@pytest.mark.parametrize("place", ["header", "body"])
def test_a_fork_goes_to_its_parents_node(machines, place):
    """As the real client sends it: its own thread id, and its parent's in the turn metadata."""
    front, a, b = machines
    home = front.turn("s1")
    first, second = (a, b) if home == "a" else (b, a)

    def fork(name, parent="s1"):
        text = json.dumps({"thread_id": name, "forked_from_thread_id": parent})
        body, headers = {"model": "m", "input": "hi"}, [f"thread-id: {name}"]
        if place == "body":
            body["client_metadata"] = {"x-codex-turn-metadata": text}
        else:
            headers.append(f"x-codex-turn-metadata: {text}")
        # Not streamed, so the stand-in engine answers it also while it holds its streams.
        return re.search(rb'"model": "([^"]+)"', front.post(body, *headers))[1].decode()

    body = {"model": "m", "input": "hi", "stream": True}
    first.engine.free.clear()
    with front.send(body, "thread-id: s1"):
        front.until(lambda: first.engine.running == 1)
        assert front.turn("new") == second.engine.model, "the other node is the less loaded one"
        assert fork("f1") == home
        assert fork("f2", parent="nobody") == second.engine.model
        with front.send(body, "thread-id: s1"):
            front.until(lambda: first.engine.running == 2)
            assert fork("f3") == second.engine.model, "its parent's node is full"
    first.engine.free.set()
    sent = "".join(first.engine.heads) + b"".join(first.engine.bodies).decode()
    assert "forked_from" not in sent


def test_the_gate_counts_the_sessions_of_a_user(machines):
    front, a, b = machines
    (front.folder / SETTINGS_FILE).write_text('{"version": 1, "user_cap": 1, "nodes": {}}')
    body = {"model": "m", "input": "hi", "stream": True}
    a.engine.free.clear()
    b.engine.free.clear()

    def running():
        return a.engine.running + b.engine.running

    with front.send(body, "session-id: g1", "thread-id: t1"):
        front.until(lambda: running() == 1)
        with front.send(body, "session-id: g2", "thread-id: t2") as waits:
            with front.send(body, "session-id: g1", "thread-id: sub-agent"):
                front.until(lambda: running() == 2)
                time.sleep(0.3)
                assert running() == 2 and front.engine.bodies == [], "a node has free seats"
            a.engine.free.set()
            b.engine.free.set()
            answer = b"".join(iter(lambda: waits.recv(65536), b""))
            assert answer.startswith(b"HTTP/1.1 200 ") and b"Hello" in answer


def test_a_conversation_without_a_session_id_stays_on_its_node(machines, admin):
    """A plain client repeats the talk in each turn; its start says where the history is (A34)."""
    front, *_ = machines

    def wait_for_states(a_state, b_state):
        def reported():
            rows = {row["id"]: row for row in admin("fleet.nodes")["nodes"]}
            return (rows[NODE]["state"], rows[OTHER]["state"]) == (a_state, b_state)

        front.until(reported)

    def turn(first, turns):
        asks = [{"role": "user", "content": f"{first} {number}"} for number in range(turns)]
        said = {"role": "assistant", "content": "I am here"}
        talk = [item for ask in asks for item in (ask, said)][:-1]
        return front.turn(instructions="S" * 1000, input=talk)

    # Give each conversation a distinct home before checking affinity with both nodes ready.
    admin("node.drain", name=OTHER)
    wait_for_states("ready", "draining")
    homes = {"one": turn("one", 1)}
    admin("node.undrain", name=OTHER)
    admin("node.drain", name=NODE)
    wait_for_states("draining", "ready")
    homes["two"] = turn("two", 1)
    assert sorted(homes.values()) == ["a", "b"], "two conversations are no one session"
    admin("node.undrain", name=NODE)
    wait_for_states("ready", "ready")
    for turns in (2, 3, 4):  # one node only, or the least loaded one, would change with each turn
        assert turn("one", turns) == turn("one", turns + 1) == homes["one"]
    assert turn("two", 2) == homes["two"]
    bodies = b"".join(body for machine in machines for body in machine.engine.bodies)
    assert b"prompt_cache_key" not in bodies, "a start must not bind a session of the engine"


@pytest.fixture
def admin(machines, monkeypatch):
    """Runs an Admin action on the primary; its settings folder is the one its gate reads."""
    folder = Path.home() / GATE_DIR_REL  # a folder of the test
    folder.parent.mkdir(parents=True, exist_ok=True)
    folder.symlink_to(machines[0].folder)
    monkeypatch.setattr(model_gate, "GATE_DIR", folder)
    paired = [{"node": NODE, "name": "a"}, {"node": OTHER, "name": "b"}]
    monkeypatch.setattr(NodePairing, "paired", classmethod(lambda _cls: paired))

    def run(action, **inputs):
        done = AdminRunner.run({"action": action, "inputs": inputs}, platform="linux")
        assert done["ok"], done
        return done["fields"]

    return run


@pytest.mark.parametrize("metric", ["sglang:num_running_reqs", "vllm:num_requests_running"])
def test_measured_seat_cap_without_engine_capacity_metric(machines, admin, metric):
    front, paired, other = machines
    for machine, seats in ((front, 4), (paired, 3), (other, 2)):
        machine.stop()
        machine.engine.running_metric = metric
        machine.engine.cap = 1 if machine is other else None
        (machine.folder / SERVED_FILE).write_text(json.dumps({**SERVED, "seats": seats}))
    start_all(front, paired, other)

    def rows():
        return {row["id"]: row for row in admin("fleet.nodes")["nodes"]}

    def fresh():
        offered = rows()
        return (
            offered[OTHER]["state"] == offered[NODE]["state"] == "ready"
            and offered[OTHER]["seats"] == 1
        )

    front.until(fresh)
    offered = rows()
    own = next(row for row in offered.values() if row["primary"])
    assert (own["seats"], offered[NODE]["seats"], offered[OTHER]["seats"]) == (4, 3, 1)


def test_the_gate_uses_a_cap_and_a_drain_that_admin_saves(machines, admin):
    """The first look at the nodes is no request: an idle cluster has states too."""
    front, a, b = machines
    body = {"model": "m", "input": "hi", "stream": True}

    def rows():
        return {row["id"]: row for row in admin("fleet.nodes")["nodes"]}

    front.until(lambda: rows()[NODE]["state"] == rows()[OTHER]["state"] == "ready")
    admin("node.drain", name=OTHER)
    front.until(lambda: rows()[OTHER]["state"] == "draining")
    assert (rows()[OTHER]["reason"], rows()[OTHER]["drained"]) == ("admin", True)
    admin("fleet.cap.set", node=NODE, cap=1)
    a.engine.free.clear()
    with front.send(body, "thread-id: t1", "session-id: g1"):
        front.until(lambda: a.engine.running == 1)
        assert front.turn("t2") == "m", "the node has two seats; Admin lowered it to one"
        front.until(lambda: rows()[NODE]["sessions"] == 1)
        assert (rows()[NODE]["seats"], rows()[NODE]["cap"]) == (2, 1)
        assert b.engine.bodies == []
        admin("fleet.cap.set", node=NODE)
        with front.send(body, "thread-id: t3", "session-id: g3"):
            front.until(lambda: a.engine.running == 2)
    a.engine.free.set()
    front.until(lambda: a.engine.running == 0)
    admin("node.undrain", name=OTHER)
    front.until(lambda: rows()[OTHER]["state"] == "ready")
    a.engine.free.clear()
    with front.send(body, "thread-id: t1", "session-id: g1"):
        front.until(lambda: a.engine.running == 1)
        assert front.turn("t4") == "b", "it takes requests again"


def test_the_cap_on_a_user_that_admin_saves_counts_at_once(machines, admin):
    front, a, b = machines
    front.turn()
    a.engine.free.clear()
    b.engine.free.clear()
    body = {"model": "m", "input": "hi", "stream": True}
    assert admin("fleet.user-cap.set", cap=1) == {"userCap": 1, "changed": True}
    assert admin("fleet.nodes")["userCap"] == 1
    with front.send(body, "session-id: g1", "thread-id: t1"):
        front.until(lambda: a.engine.running + b.engine.running == 1)
        with front.send(body, "session-id: g2", "thread-id: t2") as waits:
            time.sleep(0.3)
            assert a.engine.running + b.engine.running == 1
            assert admin("fleet.user-cap.set")["userCap"] == 4
            front.until(lambda: a.engine.running + b.engine.running == 2)
            a.engine.free.set()
            b.engine.free.set()
            assert b"Hello" in b"".join(iter(lambda: waits.recv(65536), b""))


def test_a_waiting_client_learns_its_place_and_nothing_else(machines):
    front = machines[0]
    (front.folder / SETTINGS_FILE).write_text('{"version": 1, "user_cap": 9, "nodes": {}}')
    body = {"model": "m", "input": "hi", "stream": True}

    def running():
        return sum(machine.engine.running for machine in machines)

    def place(thread):
        whole = _raw(front.port, ASK.format(thread).encode())
        head, _, answer = whole.partition(b"\r\n\r\n")
        assert b" 200 " in head.splitlines()[0], whole
        return json.loads(answer)

    front.turn("before")
    for machine in machines:
        machine.engine.free.clear()
    seats = [front.send(body, f"thread-id: busy-{number}") for number in range(6)]
    front.until(lambda: running() == 6)
    assert place("busy-0") == {"position": None}, "it runs"
    first = front.send(body, "thread-id: first")
    front.until(lambda: place("first") == {"position": 1})
    second = front.send(body, "thread-id: second")
    front.until(lambda: place("second") == {"position": 2})
    assert place("first") == {"position": 1}
    assert place("nobody") == {"position": None}
    seats.pop().close()  # its seat goes to the first
    front.until(lambda: place("second") == {"position": 1})
    assert place("first") == {"position": None}
    seats.pop().close()
    front.until(lambda: place("second") == {"position": None})
    for link in (*seats, first, second):
        link.close()


def test_queue_status_distinguishes_session_cap_from_seat_wait(machines):
    front, a, b = machines
    (front.folder / SETTINGS_FILE).write_text('{"version": 1, "user_cap": 1, "nodes": {}}')
    body = {"model": "m", "input": "hi", "stream": True}
    a.engine.free.clear()
    b.engine.free.clear()

    def running():
        return a.engine.running + b.engine.running

    with front.send(body, "thread-id: t1"):
        front.until(lambda: running() == 1)
        with front.send(body, "thread-id: t2") as waits:
            time.sleep(0.3)
            assert running() == 1, "a node has free seats"
            whole = _raw(front.port, ASK.format("t2").encode())
            assert json.loads(whole.partition(b"\r\n\r\n")[2]) == {"position": None}
            a.engine.free.set()
            b.engine.free.set()
            assert b"Hello" in b"".join(iter(lambda: waits.recv(65536), b""))


def test_a_node_that_is_held_or_gone_costs_no_request(machines):
    front, a, b = machines
    home = front.turn("s1")
    first, second = (a, b) if home == "a" else (b, a)
    run = {"run": "r", "heartbeat": time.time(), "networks": ["10.0.0.0/8"], "until": 5}
    (first.folder / "run.json").write_text(json.dumps(run))
    assert front.turn("s1") == second.engine.model
    (first.folder / "run.json").unlink()
    second.stop()
    assert front.turn("s1") in ("m", first.engine.model)
    second.start()


def test_a_node_killed_in_the_middle_of_a_request_is_replaced_and_the_other_is_named(machines):
    front, a, b = machines
    home = front.turn("s1")
    (first, _), (second, second_id) = ((a, NODE), (b, OTHER))[:: 1 if home == "a" else -1]
    body = {"model": "m", "input": "hi", "stream": True}
    first.engine.free.clear()
    with front.send(body, "thread-id: s1") as asked:
        front.until(lambda: first.engine.running == 1)
        assert front.turn("s2") == second.engine.model, "the other node is there to take over"
        before = len(second.engine.bodies)
        second.engine.free.clear()
        # A busy replacement starts the stream but needs longer to finish it.
        resume = threading.Timer(21, second.engine.free.set)
        first.process.kill()
        resume.start()
        try:
            asked.settimeout(60)
            answer = b"".join(iter(lambda: asked.recv(65536), b""))
        finally:
            resume.cancel()
            resume.join()
            second.engine.free.set()
        front.until(lambda: first.engine.left == 1)
    assert answer.startswith(b"HTTP/1.1 200 ") and b"Hello" in answer, answer
    assert set(re.findall(rb'"model": "([^"]+)"', answer)) == {second.engine.model.encode()}
    assert len(second.engine.bodies) == before + 1
    assert front.engine.bodies == [], "the primary's own model answered nothing"

    front.until(lambda: any(row["retries"] for row in routed(front)))
    (row,) = [row for row in routed(front) if row["retries"]]
    assert (row["node"], row["outcome"], row["status"]) == (second_id, "finished", 200)
    assert row["retries"] == 1


def test_the_answers_of_a_node_have_what_the_gate_adds_to_its_own(machines):
    front, *_ = machines
    plain = front.post({"model": "m", "input": "hi"}, "X-Ragon-Job: job-1")
    head, _, body = plain.partition(b"\r\n\r\n")
    assert head.startswith(b"HTTP/1.1 200 OK")
    assert b"x-codex-primary-used-percent: 0" in head
    assert b'"model": "m"' not in body
    front.until(lambda: '"generated":3' in front.log)
    assert '"job":"job-1"' in front.log
    chunked = b'5\r\n{"inp\r\n9\r\nut":"hi"}\r\n0\r\n\r\n'
    assert b" 200 " in front.post(chunked, "Transfer-Encoding: chunked")[:20]
    assert front.engine.bodies == []
    unknown = front.post({"model": "no-such", "input": "hi"})
    assert unknown.startswith(b"HTTP/1.1 404 ")
    long = front.post({"model": "m", "input": "word " * 5000})
    assert long.startswith(b"HTTP/1.1 400 ") and b"context_length_exceeded" in long
    assert b" 400 " in front.post(b"[1]")[:20], "no node could answer it: the own engine does"
    assert front.engine.bodies == [b"[1]"]


def tool_call(call, body):
    """An engine's answer that calls a tool, to a request with `tools`."""
    assert "functions" not in json.loads(body)
    made = {"id": "c", "type": "function", "function": {"name": "look", "arguments": "{}"}}
    choice = {"index": 0, "finish_reason": "tool_calls"}
    if json.loads(body).get("stream"):
        row = {"choices": [{**choice, "delta": {"tool_calls": [{**made, "index": 0}]}}]}
        text = f"data: {json.dumps(row)}\n\ndata: [DONE]\n\n"
        call.reply(200, text.encode(), "text/event-stream")
    else:
        message = {"role": "assistant", "content": None, "tool_calls": [made]}
        call.reply(200, json.dumps({"choices": [{**choice, "message": message}]}).encode())


@pytest.mark.parametrize("stream", [False, True])
def test_a_client_that_sends_functions_gets_a_function_call(machines, stream):
    front, a, b = machines
    known = {"node_id": PRIMARY, "openai_api_gaps": True}
    (front.folder / "node.json").write_text(json.dumps(known))
    for machine in machines:
        machine.engine.answer = tool_call
    ask = {"model": "m", "messages": [{"role": "user", "content": "hi"}], "stream": stream}
    answer = front.post({**ask, "functions": [{"name": "look"}]}, path=CHAT)
    assert answer.startswith(b"HTTP/1.1 200 "), answer
    assert b'"function_call"' in answer and b"tool_calls" not in answer, answer
    assert len(front.engine.bodies) == 1 and a.engine.bodies + b.engine.bodies == []
    tools = [{"type": "function", "function": {"name": "look"}}]
    assert b"tool_calls" in front.post({**ask, "tools": tools}, path=CHAT)
    assert len(a.engine.bodies + b.engine.bodies) == 1, "a request with tools goes to a node"


@pytest.mark.parametrize("choice", [{"type": "web_search"}, "required"])
def test_hosted_tool_filter_never_forwards_a_dangling_choice(machines, choice):
    front, a, b = machines
    hosted = {"type": "web_search"}
    function = {"type": "function", "name": "look", "parameters": {}}
    named = {"type": "function", "name": "look"}
    ask = {"model": "m", "input": "hi"}
    answer = front.post({**ask, "tools": [hosted, function], "tool_choice": named})
    assert answer.startswith(b"HTTP/1.1 200 "), answer
    (forwarded,) = a.engine.bodies + b.engine.bodies
    recorded = json.loads(forwarded)
    assert (recorded["tools"], recorded["tool_choice"]) == ([function], named)

    answer = front.post({**ask, "tools": [hosted], "tool_choice": choice})
    head, _, body = answer.partition(b"\r\n\r\n")
    assert head.startswith(b"HTTP/1.1 400 "), answer
    assert json.loads(body)["error"]["type"] == "invalid_request_error"
    assert len(a.engine.bodies + b.engine.bodies) == 1
    assert front.engine.bodies == []


HOSTED = {"type": "web_search"}
LOOK = {"type": "function", "name": "look", "parameters": {}}
CHAT_LOOK = {"type": "function", "function": {"name": "look", "parameters": {}}}


def allowed(path, mode, *tools):
    """An `allowed_tools` choice in the form of the route: nested for chat, flat for Responses."""
    rule = {"mode": mode, "tools": list(tools)}
    if path == CHAT:
        return {"type": "allowed_tools", "allowed_tools": rule}
    return {"type": "allowed_tools", **rule}


def forwarded(front, *others, path, **fields):
    """The status of one request, and the tools and the choice that a node got with it."""
    text = {"messages": [{"role": "user", "content": "hi"}]} if path == CHAT else {"input": "hi"}
    answer = front.post({"model": "m", **text, **fields}, path=path)
    assert front.engine.bodies == []
    bodies = [json.loads(body) for node in others for body in node.engine.bodies]
    return int(answer.split()[1]), [
        {k: b[k] for k in ("tools", "tool_choice") if k in b} for b in bodies
    ]


@pytest.mark.parametrize("mode", ["auto", "required"])
@pytest.mark.parametrize(("path", "tool"), [(RESPONSES, LOOK), (CHAT, CHAT_LOOK)])
def test_an_allowed_tools_choice_of_a_kept_tool_is_forwarded(machines, path, tool, mode):
    """#5897: the choice was refused because a hosted tool stood beside the chosen one."""
    named = {k: v for k, v in tool.items() if k != "parameters"}
    sent = forwarded(
        *machines, path=path, tools=[HOSTED, tool], tool_choice=allowed(path, mode, HOSTED, named)
    )
    assert sent == (200, [{"tools": [tool], "tool_choice": allowed(path, mode, named)}])


@pytest.mark.parametrize("path", [RESPONSES, CHAT])
def test_an_allowed_tools_choice_of_hosted_tools_only(machines, path):
    tool = CHAT_LOOK if path == CHAT else LOOK
    offered = {"path": path, "tools": [HOSTED, tool]}
    sent = forwarded(*machines, **offered, tool_choice=allowed(path, "required", HOSTED))
    assert sent == (400, []), "it must use a tool that no node has"
    sent = forwarded(*machines, **offered, tool_choice=allowed(path, "auto", HOSTED))
    assert sent == (200, [{"tools": [tool], "tool_choice": "none"}])


@pytest.mark.parametrize("choice", ["auto", "none", allowed(RESPONSES, "auto", HOSTED)])
def test_no_choice_is_forwarded_without_tools(machines, choice):
    """#5897: an engine refuses a `tool_choice` beside an empty list."""
    sent = forwarded(*machines, path=RESPONSES, tools=[HOSTED], tool_choice=choice)
    assert sent == (200, [{}])


def link(node, path=RESPONSES, model="m"):
    """The raw answer of a node's own port to its primary."""
    body = json.dumps({"model": model, "input": "hi"}).encode()
    head = f"POST {path} HTTP/1.1\r\nHost: node\r\nContent-Length: {len(body)}\r\n\r\n"
    return _raw(node.link, head.encode() + body, ClusterTls.primary_client_context())


def test_a_nodes_port_runs_model_requests_of_its_primary_only(machines):
    _, node, _ = machines
    assert link(node).startswith(b"HTTP/1.1 200 ")
    assert json.loads(node.engine.bodies[-1])["model"] == "a"
    assert link(node, "/v1/embeddings").startswith(b"HTTP/1.1 404 ")
    body = b"POST /v1/responses HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}"
    assert _raw(node.link, body) == b"", "without the primary's certificate"

    run = {"run": "r", "heartbeat": time.time(), "networks": ["10.0.0.0/8"], "until": 5}
    (node.folder / "run.json").write_text(json.dumps(run))
    held = link(node)
    assert held.startswith(b"HTTP/1.1 503 ") and b"Retry-After: 5" in held
    (node.folder / "run.json").unlink()
    assert len(node.engine.bodies) == 1
    node.engine.stop()
    assert link(node).startswith(b"HTTP/1.1 502 ")


CALLS = [
    (RESPONSES, {"model": "m", "input": "hi", "stream": True}, ("thread-id: s1",)),
    (RESPONSES, {"model": "m", "input": "hi"}, ("X-Ragon-Share-Scope: mine", "X-Ragon-Job: j")),
    (CHAT, {"model": "m", "messages": [{"role": "user", "content": "hi"}], "stream": True}, ()),
    ("/v1/completions", {"model": "m", "prompt": "hi"}, ("Authorization: Bearer sk-1",)),
    (RESPONSES, b'5\r\n{"inp\r\n9\r\nut":"hi"}\r\n0\r\n\r\n', ("Transfer-Encoding: chunked",)),
    (RESPONSES, {"model": "no-such", "input": "hi"}, ()),
    (RESPONSES, {"model": "m", "input": "word " * 5000}, ()),
    (RESPONSES, b"not json", ()),
    (RESPONSES, b"", ()),
    ("/v1/embeddings", {"model": "m", "input": "hi"}, ()),
]
# The fourth has a credential, and nobody here to check it.
EXPECTED = [b"200", b"200", b"200", b"401", b"200", b"404", b"200", b"400", b"400", b"200"]


def hold(machine, network="10.0.0.0/8"):
    """A benchmark run on this machine, whose containers are in `network`."""
    run = {"run": "r", "heartbeat": time.time(), "networks": [network], "until": 5}
    (machine.folder / "run.json").write_text(json.dumps(run))


def release(machine):
    (machine.folder / "run.json").unlink()


def test_a_held_node_gets_no_new_request_and_its_sessions_move_until_the_release(machines):
    front, a, b = machines
    home = front.turn("s1")
    first, second = (a, b) if home == "a" else (b, a)
    first.engine.free.clear()
    with front.send({"model": "m", "input": "hi", "stream": True}, "thread-id: s1") as runs:
        front.until(lambda: first.engine.running == 1)
        hold(first)
        time.sleep(6.5)  # two checks
        before = len(first.engine.bodies)
        for session in ("s1", "s2", "s3", "s4"):
            assert front.turn(session) == second.engine.model
        assert len(first.engine.bodies) == before
        first.engine.free.set()
        answer = b"".join(iter(lambda: runs.recv(65536), b""))
        assert b"response.completed" in answer, "what runs there ends well"
    front.until(lambda: len(routed(front)) == 6)
    assert [row["retries"] for row in routed(front)] == [0] * 6
    release(first)
    front.until(lambda: front.turn() == first.engine.model)


def test_a_hold_on_the_primary_stops_only_its_own_model(machines):
    front, a, _ = machines
    body = {"model": "m", "input": "hi", "stream": True}
    listed(front, a)
    front.stop()
    front.start()

    def turn_beside_a_full_node(session, meanwhile=lambda: None):
        a.engine.free.clear()
        with front.send(body, "thread-id: x"), front.send(body, "thread-id: y"):
            front.until(lambda: a.engine.running == 2)
            with front.send(body, f"thread-id: {session}") as link:
                meanwhile()
                answer = b"".join(iter(lambda: link.recv(65536), b""))
        a.engine.free.set()
        front.until(lambda: a.engine.running == 0)
        assert answer.startswith(b"HTTP/1.1 200 "), answer
        return re.search(rb'"model": "([^"]+)"', answer)[1].decode()

    assert turn_beside_a_full_node("s1") == "m"
    assert front.turn("s1") == "m", "its home"
    hold(front)
    seen = len(front.engine.bodies)
    assert front.turn("s1") == "a", "its session moves, and the door is open"
    assert front.turn("s2") == "a"

    def wait_then_release():
        time.sleep(0.5)
        assert len(front.engine.bodies) == seen, "it waits, and the held model gets nothing"
        release(front)

    assert turn_beside_a_full_node("s3", wait_then_release) == "m"


def test_the_own_engine_of_a_held_primary_serves_the_run_and_nobody_else(machines):
    front, a, b = machines
    old = {"model": "m", "messages": [{"role": "user", "content": "hi"}]}
    old["functions"] = [{"name": "f", "parameters": {}}]
    known = {"node_id": PRIMARY, "openai_api_gaps": True}
    (front.folder / "node.json").write_text(json.dumps(known))
    hold(front)
    began = time.monotonic()
    for path, body in ((RESPONSES, b"[1]"), (CHAT, old), ("/v1/embeddings", {"input": "hi"})):
        answer = front.post(body, path=path)
        assert answer.startswith(b"HTTP/1.1 503 ") and b"benchmark_running" in answer
    assert time.monotonic() - began < 10, "a body that was read is not waited for"
    assert not front.post({}, path="/backend-api/none").startswith(b"HTTP/1.1 503 ")
    assert front.engine.bodies == []
    hold(front, "127.0.0.0/8")
    assert front.turn("s1") == "m", "the run measures the engine that it holds"
    (front.folder / "pause.json").write_text(json.dumps({"until": time.time() + 60}))
    assert front.turn("s2") == "m", "and that engine while it is paused"
    assert a.engine.bodies == b.engine.bodies == []


OLD_FUNCTIONS = {
    "model": "m",
    "messages": [{"role": "user", "content": "hi"}],
    "functions": [{"name": "f", "parameters": {}}],
}


def maintain(machine, **more):
    known = {"node_id": PRIMARY, "openai_api_gaps": True, **more}
    (machine.folder / "node.json").write_text(json.dumps(known))
    text = json.dumps({"active": True, "message": "New disk."})
    (machine.folder / "maintenance.json").write_text(text)


def test_maintenance_of_a_primary_with_nodes_refuses_what_only_its_engine_answers(machines):
    front, _, _ = machines
    maintain(front)
    for path, body in ((CHAT, OLD_FUNCTIONS), ("/v1/embeddings", {"input": "hi"})):
        answer = front.post(body, path=path)
        assert answer.startswith(b"HTTP/1.1 503 Service Unavailable\r\n"), answer
        error = json.loads(answer.partition(b"\r\n\r\n")[2])["error"]
        assert (error["code"], error["message"]) == ("maintenance", "New disk.")
    assert front.turn("s1") in ("a", "b"), "the nodes go on"
    assert front.engine.bodies == []
    hold(front, "127.0.0.0/8")
    assert front.post(OLD_FUNCTIONS, path=CHAT).startswith(b"HTTP/1.1 200 "), "the run's own"
    release(front)
    (front.folder / "maintenance.json").unlink()
    assert front.post(OLD_FUNCTIONS, path=CHAT).startswith(b"HTTP/1.1 200 ")


def test_maintenance_of_a_machine_without_nodes_stops_no_model_request(
    tmp_path,
    primary,  # noqa: F811 - the fixture above
    machine_of,
):
    machine = machine_of(tmp_path / "p", PRIMARY, Engine("m"), tmp_path / "no-certificates")
    maintain(machine)
    assert machine.post(OLD_FUNCTIONS, path=CHAT).startswith(b"HTTP/1.1 200 ")
    machine.close()


def test_the_own_model_is_held_by_a_run_and_by_maintenance_and_not_by_a_paused_run(tmp_path):
    gate = ModelGateService(("127.0.0.1", 0), ("127.0.0.1", 1), str(tmp_path))
    held = ModelGateNodes(gate, None, tmp_path).held
    assert held() == ""
    run = {"run": "r", "heartbeat": time.time(), "networks": ["10.0.0.0/8"]}
    (tmp_path / "run.json").write_text(json.dumps(run))
    assert held().startswith("The model is running a benchmark (SWE-bench run r)")
    (tmp_path / "pause.json").write_text(json.dumps({"until": time.time() + 60}))
    assert held() == ""
    (tmp_path / "maintenance.json").write_text('{"active": true, "message": "New disk."}')
    assert held() == "New disk."


def test_a_held_machine_without_nodes_answers_as_before(tmp_path, primary, machine_of):  # noqa: F811 - the fixture above
    seen = []
    for name, certificates in (("before", None), ("now", tmp_path / "no-certificates")):
        machine = machine_of(tmp_path / name, PRIMARY, Engine("m"), certificates)
        hold(machine)
        calls = [*CALLS, ("/backend-api/none", b"{}", [])]
        seen.append([machine.post(body, *more, path=path) for path, body, more in calls])
        assert machine.engine.bodies == []
        machine.close()
    assert seen[0] == seen[1]
    for answer in seen[0]:
        head, _, body = answer.partition(b"\r\n\r\n")
        assert head.startswith(b"HTTP/1.1 503 Service Unavailable\r\n")
        assert b"\r\nX-Ragon-Gate: closed" in head
        assert json.loads(body)["error"]["code"] == "benchmark_running"


# What differs from one answer to the next: ids and times.
CHANGING = re.compile(rb"(request-id: |reset-at: )[0-9a-f-]+")


def test_a_machine_without_nodes_answers_as_before(tmp_path, primary, machine_of):  # noqa: F811 - the fixture above
    """The same bytes reach the engine and the client as from a gate that has no FrontDoor."""
    seen = []
    for name, certificates in (("before", None), ("now", tmp_path / "no-certificates")):
        machine = machine_of(tmp_path / name, PRIMARY, Engine("m"), certificates)
        answers = [
            CHANGING.sub(rb"\1", machine.post(body, *more, path=path)) for path, body, more in CALLS
        ]
        machine.engine.stop()
        down = CHANGING.sub(rb"\1", machine.post(CALLS[0][1]))
        assert down.startswith(b"HTTP/1.1 502 ")
        seen.append((answers, down, machine.engine.heads, machine.engine.bodies))
        machine.stop()
    assert seen[0] == seen[1]
    answers, _, heads, _ = seen[1]
    assert [answer.split(b" ")[1] for answer in answers] == EXPECTED
    assert "thread-id: s1" in heads[0], "today's way changes nothing in a request"
    assert sse("m")[1] in answers[0]


def test_the_caps_that_admin_saves_count_on_a_primary_without_nodes(tmp_path, primary, machine_of):  # noqa: F811 - the fixture above
    machine = machine_of(tmp_path / "p", PRIMARY, Engine("m"), tmp_path / "no-certificates")
    settings = GateSettings(machine.folder)
    engine = machine.engine
    body = {"model": "m", "input": "hi", "stream": True}

    def second_waits():
        """Whether the second of two sessions of a user waits for the end of the first."""
        engine.free.clear()
        with machine.send(body, "session-id: g1") as one:
            machine.until(lambda: engine.running == 1)
            with machine.send(body, "session-id: g2") as two:
                time.sleep(0.5)
                together = engine.running
                engine.free.set()
                for link in (one, two):
                    assert b"Hello" in b"".join(iter(lambda each=link: each.recv(65536), b""))
        machine.until(lambda: engine.running == 0)
        return together == 1

    assert not second_waits()
    settings.set_user_cap(1)
    assert second_waits()
    settings.set_user_cap(None)
    assert not second_waits()
    settings.set_node_cap(PRIMARY, 1)
    assert second_waits()

    maintain(machine)
    assert machine.turn("s1") == "m", "without nodes maintenance stops no model request"
    hold(machine)
    answer = machine.post(body)
    assert answer.startswith(b"HTTP/1.1 503 ") and b"benchmark_running" in answer
    machine.close()


@pytest.mark.parametrize("cap", ["own model", "user"])
@pytest.mark.parametrize("path", [RESPONSES, "/v1/chat/completions"])
def test_a_request_that_runs_when_the_first_cap_is_saved_counts(
    tmp_path,
    primary,  # noqa: F811 - the fixture above
    cap,
    path,
    machine_of,
):
    """It went to the engine before anything was scheduled, and its seat is taken all the same."""
    machine = machine_of(tmp_path / "p", PRIMARY, Engine("m"), tmp_path / "no-certificates")
    settings, engine = GateSettings(machine.folder), machine.engine
    talk = (
        {"input": "hi"} if path == RESPONSES else {"messages": [{"role": "user", "content": "hi"}]}
    )
    body = {"model": "m", **talk, "stream": True}

    def whole(link):
        return b"".join(iter(lambda: link.recv(65536), b""))

    for left in (False, True):  # the first request ends, or its client leaves
        engine.free.clear()
        with machine.send(body, "session-id: g1", path=path) as one:
            machine.until(lambda: engine.running == 1)
            if cap == "user":
                settings.set_user_cap(1)
            else:
                settings.set_node_cap(PRIMARY, 1)
            two = machine.send(body, "session-id: g2", path=path)
            time.sleep(0.5)
            assert engine.running == 1, "the only seat is taken"
            if left:
                one.close()
                machine.until(lambda: (engine.left, engine.running) == (1, 1))
            engine.free.set()
            assert left or b"Hello" in whole(one)
            assert whole(two).startswith(b"HTTP/1.1 200 ")
            two.close()
        machine.until(lambda: engine.running == 0)
        settings.set_user_cap(None)
        settings.set_node_cap(PRIMARY, None)
        assert machine.turn("s3") == "m", "the caps are gone again, and nothing is left over"
    machine.close()


def test_a_request_takes_one_seat_when_placing_begins_as_it_goes_to_the_engine(tmp_path):
    """The gate remembers it, then looks for a seat; the first cap is saved between the two."""
    gate = ModelGateService(("127.0.0.1", 0), ("127.0.0.1", 1), str(tmp_path))
    made, seats = ModelGateNodes(gate, None, tmp_path), []

    class Front:
        active = False
        begins = False

        def follow(self):
            self.active = self.begins

        def runs_already(self, user, _headers):
            seats.append(user)
            return 7

        def over(self, number):
            seats.append(number)

        @contextlib.contextmanager
        def own_seat(self):
            seats.append("own")
            yield

    made.front = front = Front()

    async def request():
        made.goes_direct(("POST", RESPONSES, []), "alice", "10.0.0.9")
        front.begins = True
        with made.seat("POST", RESPONSES):
            assert seats == ["alice"]

    async def later():
        with made.seat("POST", RESPONSES):
            pass

    async def both():
        await asyncio.create_task(request())
        await asyncio.create_task(later())

    asyncio.run(both())
    assert seats == ["alice", 7, "own"]


def test_a_running_request_counts_when_the_front_door_sees_the_first_cap_itself(tmp_path):
    """After the last node left, it still reads Admin's settings every few seconds."""
    gate = ModelGateService(("127.0.0.1", 0), ("127.0.0.1", 1), str(tmp_path))
    made, seats = ModelGateNodes(gate, None, tmp_path), []

    class Front:
        active = False

        def follow(self):
            pass

        def runs_already(self, user, _headers):
            seats.append(user)
            return 7

        def over(self, number):
            seats.append(number)

    made.front = front = Front()

    async def request():
        made.goes_direct(("POST", RESPONSES, []), "alice", "10.0.0.9")
        front.active = True
        assert made.active() and made.active()
        assert seats == ["alice"]

    async def one():
        await asyncio.create_task(request())

    asyncio.run(one())
    assert seats == ["alice", 7]


def test_a_primary_without_nodes_has_no_queue(tmp_path, primary, machine_of):  # noqa: F811 - the fixture above
    front = machine_of(tmp_path, PRIMARY, Engine("m"))
    try:
        answer = _raw(front.port, ASK.format("s1").encode())
        assert answer.startswith(b"HTTP/1.1 404 "), answer
    finally:
        front.close()


def test_nothing_of_the_front_door_is_loaded_without_nodes(tmp_path):
    gate = ModelGateService(("127.0.0.1", 0), ("127.0.0.1", 1), str(tmp_path))
    made = ModelGateNodes(gate, None, tmp_path)
    assert not made.takes("POST", RESPONSES, ("length", 10))
    assert made.front is None
    said = []
    gate.log = said.append
    made.load = lambda: 1 / 0
    for text in ('{"version": 1, "nodes": {}}', '{"nodes": [1]}', "{}", "half"):
        (tmp_path / NODES_FILE).write_text(text, encoding="utf-8")
        assert not made.active()
        assert said == [], "a list with no node in it starts nothing"
    rows = {NODE: {"host": "127.0.0.1", "port": 1, "tested": True}}
    (tmp_path / NODES_FILE).write_text(json.dumps({"version": 1, "nodes": rows}), encoding="utf-8")
    assert not made.active() and not made.active()
    assert len(said) == 1, "a fault is told once, and the machine works on as a single box"


def test_a_node_learns_a_scope_and_a_session_and_no_user(tmp_path):
    gate = ModelGateService(("127.0.0.1", 0), ("127.0.0.1", 1), str(tmp_path))
    made = ModelGateNodes(gate, None, tmp_path)
    body = json.dumps({"input": "hi"}).encode()

    def asked(scope, subject, address):
        lines = ["POST /v1/responses HTTP/1.1", "thread-id: t", *scope, "", ""]
        head = gate.scope_head("\r\n".join(lines).encode(), subject)
        return made.asked(RESPONSES, head, body, (subject, address))

    def scope_of(found):
        return dict(found.forward.headers).get("x-ragon-share-scope")

    named = ["x-ragon-share-scope: mine"]
    marie = asked(named, "sub-1", "192.0.2.1")
    assert (marie.user, marie.session) == ("sub-1", session_key({"thread-id": "t"}, {}, "sub-1"))
    scopes = [
        scope_of(marie),
        scope_of(asked(named, "sub-2", "192.0.2.1")),
        scope_of(asked([], "sub-1", "192.0.2.1")),
        scope_of(asked(named, None, "192.0.2.1")),
        scope_of(asked(named, None, "192.0.2.2")),
    ]
    assert len(set(scopes)) == 5 and all(re.fullmatch("[0-9a-f]{32}", s) for s in scopes)
    nobody = asked([], None, "192.0.2.1")
    assert scope_of(nobody) is None
    assert nobody.session != asked([], None, "192.0.2.2").session


MARKS = {
    "header": (["X-Ragon-Class: background"], {}),
    "turn": (['x-codex-turn-metadata: {"ragon_class": "background"}'], {}),
    "body": ([], {"client_metadata": {"x-codex-turn-metadata": '{"ragon_class": "background"}'}}),
}


@pytest.mark.parametrize("mark", MARKS)
def test_work_nobody_waits_for_goes_after_what_a_person_asked_later(machines, mark):
    # ragon-tracker #1111: an automation's and a benchmark's requests are of the background class.
    front, a, b = machines
    (front.folder / SETTINGS_FILE).write_text('{"version": 1, "user_cap": 20, "nodes": {}}')
    headers, fields = MARKS[mark]
    body = {"model": "m", "input": "hi", "stream": True}
    engines = (a.engine, b.engine, front.engine)
    for engine in engines:
        engine.free.clear()

    def running():
        return sum(engine.running for engine in engines)

    with contextlib.ExitStack() as links:
        first, *_ = [links.enter_context(front.send(body)) for _ in range(6)]
        front.until(lambda: running() == 6)
        marked = links.enter_context(front.send({**body, **fields, "input": "auto"}, *headers))
        time.sleep(0.3)
        links.enter_context(front.send({**body, "input": "typed"}))
        time.sleep(0.3)

        def asked():
            return [json.loads(each)["input"] for engine in engines for each in engine.bodies]

        assert len(asked()) == 6, "no seat is free: both wait"
        first.close()  # its client leaves, and one seat is free
        front.until(lambda: len(asked()) == 7)
        assert "typed" in asked() and "auto" not in asked()
        for engine in engines:
            engine.free.set()
        answer = b"".join(iter(lambda: marked.recv(65536), b""))
        assert answer.startswith(b"HTTP/1.1 200 ") and b"Hello" in answer
    told = "".join("".join(node.engine.heads) for node in (a, b)).lower()
    assert "ragon-class" not in told and "ragon_class" not in told, "a node is told no class"
    assert not any(b"ragon_class" in each for node in (a, b) for each in node.engine.bodies)


@pytest.mark.parametrize("class_", ["", "interactive", "urgent"])
def test_only_background_steps_back(class_):
    head = [(b"x-ragon-class", class_.encode()), (b"x-codex-turn-metadata", b"{no json")]
    made = DoorRequest.build(RESPONSES, head, b'{"input": "hi", "client_metadata": 1}', "u", None)
    assert made.klass == INTERACTIVE


def routed(front):
    """The lines of the primary's routing log."""
    path = front.folder / "runtime" / "routing.jsonl"
    text = path.read_text(encoding="utf-8") if path.exists() else ""
    return [json.loads(line) for line in text.splitlines()]


def test_each_finished_request_writes_one_line_and_nothing_it_said(machines):
    front, *_ = machines
    mark = "MARKER7f3c"

    def says_it(call, body):
        answer = {"output": [{"type": "function_call", "name": mark, "arguments": mark}]}
        call.reply(200, json.dumps({**answer, "usage": USAGE}).encode())

    def fails(call, body):
        call.reply(500, json.dumps({"error": {"message": mark, "code": mark}}).encode())

    for machine in machines:
        machine.engine.answer = says_it
    tool = {"type": "function", "name": mark, "parameters": {}}
    body = {"model": "m", "input": mark, "tools": [tool]}
    headers = (f"thread-id: {mark}", f"Cookie: {mark}", "X-Ragon-Job: job-1")
    answer = front.post(body, *headers)
    assert answer.startswith(b"HTTP/1.1 200 ") and mark.encode() in answer
    front.until(lambda: len(routed(front)) == 1)
    (row,) = routed(front)
    assert set(row) >= {"time", "user", "session", "node", "duration_s"}
    assert re.fullmatch("[0-9a-f]{64}", row["session"])
    assert row["node"] in (NODE, OTHER) and row["user"] is None
    assert (row["tokens_in"], row["tokens_out"]) == (7, 3)
    assert (row["outcome"], row["status"], row["retries"]) == ("finished", 200, 0)

    assert front.post({"model": "m", "input": mark + " word" * 5000}).startswith(b"HTTP/1.1 400 ")
    front.until(lambda: len(routed(front)) == 2)
    long = routed(front)[1]
    assert (long["outcome"], long["error"]) == ("refused", "context_length_exceeded")
    assert long["node"] is None and long["tokens_in"] is None

    for machine in machines:
        machine.engine.answer = fails
    assert front.post(body).startswith(b"HTTP/1.1 500 ")
    front.until(lambda: len(routed(front)) == 3)
    failed = routed(front)[2]
    assert (failed["outcome"], failed["status"], failed["retries"]) == ("failed", 500, 1)

    text = (front.folder / "runtime" / "routing.jsonl").read_text(encoding="utf-8")
    assert mark not in text and "127.0.0.1" not in text


def test_a_client_that_leaves_has_its_line(machines):
    front, a, b = machines
    for machine in machines:
        machine.engine.free.clear()
    with front.send({"model": "m", "input": "hi", "stream": True}, "thread-id: s1"):
        front.until(lambda: a.engine.running + b.engine.running == 1)
    front.until(lambda: len(routed(front)) == 1)
    (row,) = routed(front)
    assert (row["outcome"], row["tokens_out"]) == ("client-gone", None)


MESSAGES = "/v1/messages"
COUNTS = {"prompt_tokens": 11, "completion_tokens": 2, "total_tokens": 13}


class ChatEngine(Engine):
    """An engine of chat completions, which reports a stream's usage only when it is asked to."""

    def answer(self, call, body):
        asked = json.loads(body)
        head = {"id": "c", "object": "chat.completion", "created": 1, "model": self.model}
        text = {"role": "assistant", "content": f"I am {self.model}"}
        stop = {"finish_reason": "stop"}
        if asked.get("return_matched_stop") is True and "END" in asked.get("stop", []):
            stop["matched_stop"] = "END"
        if not asked.get("stream"):
            choice = {"index": 0, "message": text, **stop}
            call.reply(200, json.dumps({**head, "choices": [choice], "usage": COUNTS}).encode())
            return
        rows = [
            {"choices": [{"index": 0, "delta": text, "finish_reason": None}]},
            {"choices": [{"index": 0, "delta": {}, **stop}]},
        ]
        if (asked.get("stream_options") or {}).get("include_usage"):
            rows.append({"choices": [], "usage": COUNTS})
        first, *rest = [f"data: {json.dumps({**head, **row})}\n\n".encode() for row in rows]
        call.send_response(200)
        call.send_header("Content-Type", "text/event-stream")
        call.end_headers()
        call.wfile.write(first)
        call.connection.settimeout(0.05)
        while not self.free.is_set():
            try:
                if call.connection.recv(1) == b"":
                    self.left += 1
                    return
            except TimeoutError:
                pass
        call.wfile.write(b"".join([*rest, b"data: [DONE]\n\n"]))


def start_all(front, *others):
    """Start the nodes and then the primary: with the Messages API on it asks them at once."""
    for machine in others:
        machine.start()
        machine.until(lambda machine=machine: machine.is_open(machine.link))
    front.start()


def accounts_ready(port):
    try:
        url = f"http://127.0.0.1:{port}/internal/airgap-level"
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        with opener.open(url, timeout=2) as reply:
            return reply.status == 200
    except OSError:
        return False


@pytest.fixture
def chatting(machines, tmp_path):
    """The machines with chat engines, stopped; the primary has the Messages API and a key."""
    front = machines[0]
    for machine in machines:
        model = machine.engine.model
        machine.stop()
        machine.engine.stop()
        machine.engine = ChatEngine(model)
    store = AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=id)
    store.db.execute("PRAGMA synchronous = OFF")
    user = store.create_user("t-alice", "correct horse battery")
    front.key = store.mint_key("t-alice", "work")
    front.reference = store.key_references(user["user_id"])["work"]
    front.store = store
    accounts = AccountsService.server(AccountsService.build(store), port=0)
    thread = threading.Thread(target=accounts.serve_forever, daemon=True)
    serving = False
    try:
        thread.start()
        serving = True
        front.accounts = accounts.server_address[1]
        front.until(lambda: accounts_ready(front.accounts))
        front.others = machines[1:]
        settings = json.loads((front.folder / "node.json").read_text())
        (front.folder / "node.json").write_text(json.dumps({**settings, "claude_api": True}))
        yield machines
    finally:
        if serving:
            accounts.shutdown()
            thread.join()
        accounts.server_close()


@pytest.fixture
def messages(chatting):
    """The machines with the Messages API on at the primary."""
    start_all(*chatting)
    return chatting


def ask(front, *headers, **fields):
    """A Messages request: its body and its headers."""
    turn = {"role": "user", "content": "hi"}
    body = {"model": "m", "max_tokens": 64, "messages": [turn], **fields}
    return body, (f"x-api-key: {front.key}", "anthropic-version: 2023-06-01", *headers)


def answered_by(front, *headers, **fields):
    """The model that answered one Messages request."""
    body, sent = ask(front, *headers, **fields)
    answer = front.post(body, *sent, path=MESSAGES)
    assert answer.startswith(b"HTTP/1.1 200 "), answer
    assert b"message_stop" in answer or not fields.get("stream"), answer
    return re.search(rb"I am (\w)", answer)[1].decode()


@pytest.mark.parametrize("stream", [False, True])
def test_a_routed_claude_message_reports_its_matched_stop(messages, stream):
    front, *_ = messages
    body, headers = ask(front, stop_sequences=["END"], stream=stream)
    answer = front.post(body, *headers, path=MESSAGES)
    assert answer.startswith(b"HTTP/1.1 200 "), answer
    assert re.search(rb"I am [ab]", answer), answer
    assert re.search(rb'"stop_reason":\s*"stop_sequence"', answer), answer
    assert re.search(rb'"stop_sequence":\s*"END"', answer), answer


def benchmark_counts(machine):
    url = f"http://127.0.0.1:{machine.port}/ragon/benchmark-counters"
    with urllib.request.urlopen(url, timeout=3) as response:
        return json.load(response)


@pytest.mark.parametrize("stream", [False, True])
def test_messages_counters_record_the_routed_outcome(messages, stream):
    front, *peers = messages
    answered = answered_by(front, stream=stream)
    for machine in (front, *(peer for peer in peers if peer.engine.model == answered)):
        counters = benchmark_counts(machine)
        assert counters["requests_started_total"] == counters["requests_succeeded_total"] == 1
        assert counters["requests_failed_total"] == 0


def test_messages_counters_record_a_routed_disconnect(messages):
    front, *peers = messages
    for peer in peers:
        peer.engine.free.clear()
    body, headers = ask(front, stream=True)
    with front.send(body, *headers, path=MESSAGES) as client:
        assert client.recv(64).startswith(b"HTTP/1.1 200")
    front.until(lambda: any(peer.engine.left for peer in peers))
    served = next(peer for peer in peers if peer.engine.left)
    for machine in (front, served):
        machine.until(
            lambda machine=machine: benchmark_counts(machine)["requests_failed_total"] == 1
        )
        counters = benchmark_counts(machine)
        assert counters["requests_started_total"] == 1
        assert counters["requests_succeeded_total"] == 0


NAMED = {
    "header": lambda name: ((f"x-claude-code-session-id: {name}",), {}),
    "metadata": lambda name: ((), {"metadata": {"user_id": name}}),
}


@pytest.mark.parametrize("names", NAMED.values(), ids=NAMED)
def test_a_messages_session_keeps_its_node_and_one_without_a_name_has_none(messages, names):
    """CL-33: the node of a session's first turn answers its later ones, though it has more work."""
    front, a, b = messages

    def turn(name, stream=False):
        headers, fields = names(name)
        return answered_by(front, *headers, **fields, stream=stream)

    home = turn("RAWNAME1")
    assert home in "ab", "a node of the cluster answers before the primary"
    first, second = (a, b) if home == "a" else (b, a)
    first.engine.free.clear()
    body, sent = ask(front, "x-claude-code-session-id: busy", stream=True)
    headers, fields = names("RAWNAME1")
    with front.send({**body, **fields}, *sent[:2], *headers, path=MESSAGES):
        front.until(lambda: first.engine.running == 1)
        assert [turn("RAWNAME1") for _ in range(3)] == [home] * 3
        assert [answered_by(front) for _ in range(3)] == [second.engine.model] * 3
        assert turn("RAWNAME2", stream=True) == second.engine.model
    front.until(lambda: first.engine.left == 1)  # the client left, so its node stops
    first.engine.free.set()
    assert turn("RAWNAME1", stream=True) == home
    assert turn("RAWNAME2") == second.engine.model
    # The primary's engine was only looked at, for whether it counts tokens.
    assert {head.split()[1] for head in front.engine.heads} <= {"/tokenize"}

    seen = "".join(first.engine.heads + second.engine.heads)
    seen += b"".join(first.engine.bodies + second.engine.bodies).decode()
    seen += (front.folder / "runtime" / "routing.jsonl").read_text() + front.log
    assert "RAWNAME" not in seen and front.key not in seen


def test_messages_preserves_background_placement_class(chatting):
    front, paired, _ = chatting
    listed(front, paired)
    paired.engine.cap = 3
    start_all(front, paired)
    assert answered_by(front) == "a"

    paired.engine.free.clear()
    link_name = "x-claude-code-session-id"
    with contextlib.ExitStack() as seats:
        seats.callback(paired.engine.free.set)
        for number in range(2):
            body, sent = ask(front, f"{link_name}: busy-{number}", stream=True)
            seats.enter_context(front.send(body, *sent, path=MESSAGES))
        front.until(lambda: paired.engine.running == 2)

        assert answered_by(front, f"{link_name}: normal") == "a"
        assert answered_by(front, f"{link_name}: unknown", "x-ragon-class: unknown") == "a"

        body, sent = ask(
            front, f"{link_name}: background", "x-ragon-class: BaCkGrOuNd", stream=True
        )
        link = seats.enter_context(front.send(body, *sent, path=MESSAGES))
        reply = bytearray()
        while re.search(rb"I am \w", reply) is None and (piece := link.recv(65536)):
            reply.extend(piece)
        assert b"I am m" in reply, reply


def test_a_claude_request_that_runs_when_the_first_cap_is_saved_counts(messages):
    front, *_ = messages
    front.stop()
    (front.folder / NODES_FILE).write_text('{"version": 1, "nodes": {}}', encoding="utf-8")
    front.start()
    engine = front.engine
    engine.free.clear()
    body, sent = ask(front, "x-claude-code-session-id: one", stream=True)
    with front.send(body, *sent, path=MESSAGES) as one:
        front.until(lambda: engine.running == 1)
        GateSettings(front.folder).set_user_cap(1)
        with front.send(body, *sent[:2], "x-claude-code-session-id: two", path=MESSAGES) as two:
            time.sleep(0.5)
            assert engine.running == 1, "the user's only session runs"
            engine.free.set()
            for link in (one, two):
                assert b"message_stop" in b"".join(iter(lambda each=link: each.recv(65536), b""))
    assert answered_by(front) == "m"


def test_what_a_key_uses_on_the_nodes_is_counted(messages):
    """CL-47 with nodes: both kinds of client, and a stream whose client did not ask for usage."""
    front, *_ = messages
    answered_by(front)
    answered_by(front, stream=True)
    bearer = f"Authorization: Bearer {front.key}"
    body = {"model": "m", "messages": [{"role": "user", "content": "hi"}]}
    assert front.post(body, bearer, path=CHAT).startswith(b"HTTP/1.1 200 ")
    streamed = front.post({**body, "stream": True}, bearer, path=CHAT)
    assert b"[DONE]" in streamed and b"prompt_tokens" not in streamed
    used = front.folder / "runtime" / "key-usage.json"

    def counted():
        days = json.loads(used.read_text())["days"] if used.exists() else {}
        assert len(days) < 2 and all(set(rows) == {front.reference} for rows in days.values())
        return [rows[front.reference] for rows in days.values()]

    front.until(lambda: counted() and counted()[0]["requests"] == 4)
    assert counted() == [{"requests": 4, "input_tokens": 44, "output_tokens": 8}]


def adapter(front):
    """The adapter `m+x` of the primary's ragon-serve, whose ids are the same on both sides."""
    row = {"path": "/x", "files": {}, "display_name": "x", "description": "", "version": "1"}
    listing = {"base": "m", "engine": "ragon", "max_loaded": 1, "adapters": {"x": row}}
    (front.folder / "adapters.json").write_text(json.dumps(listing))
    answer = front.engine.answer

    def loads(call, body):
        if call.path != "/load_lora_adapter":
            return answer(call, body)
        return call.reply(200, b'{"success": true}')

    front.engine.answer = loads


def generated(engine):
    """The model each request named that an engine was to answer."""
    paths = [head.split()[1] for head in engine.heads]
    rows = zip(paths, engine.bodies, strict=True)
    return [json.loads(body)["model"] for path, body in rows if path == CHAT]


def fill(front, *full):
    """Two running requests on each of the nodes, which is all they can take."""
    links = []
    for node in full:
        node.engine.free.clear()
    for _ in range(2 * len(full)):
        body, sent = ask(front, stream=True)
        links.append(front.send(body, *sent, path=MESSAGES))
    front.until(lambda: all(node.engine.running == 2 for node in full))
    return links


def test_a_messages_request_beside_a_busy_primary_is_answered_by_a_node(messages):
    """In the API's form, streamed and whole, with all that its translation asks of the engine."""
    front, a, b = messages
    front.engine.load = front.engine.cap
    body, sent = ask(front)
    for stream in (False, True):
        answer = front.post({**body, "stream": stream}, *sent, path=MESSAGES)
        head, _, text = answer.partition(b"\r\n\r\n")
        assert head.startswith(b"HTTP/1.1 200 "), answer
        if stream:
            events = re.findall(rb"^event: (\w+)", text, re.MULTILINE)
            assert (events[0], events[-1]) == (b"message_start", b"message_stop")
            assert b"text_delta" in text and b"chat.completion" not in text
        else:
            message = json.loads(text)
            assert (message["type"], message["role"]) == ("message", "assistant")
            assert re.fullmatch("I am [ab]", message["content"][0]["text"])
            assert message["usage"]["input_tokens"] == 11
    assert generated(front.engine) == []
    asked = [json.loads(each) for each in a.engine.bodies + b.engine.bodies]
    assert len(asked) == 2
    streamed = next(each for each in asked if each["stream"])
    assert streamed["tool_stream"] is True


def test_accounts_ready_bypasses_http_proxy(monkeypatch):
    """#5121: loopback readiness checks must ignore http_proxy when no exclusion is set."""
    accounts_paths: list[str] = []
    proxy_paths: list[str] = []

    class Accounts(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            accounts_paths.append(self.path)
            self.send_response(200 if self.path == "/internal/airgap-level" else 404)
            self.end_headers()

    class Proxy(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            proxy_paths.append(self.path)
            self.send_response(502)
            self.end_headers()

    with (
        http.server.ThreadingHTTPServer(("127.0.0.1", 0), Accounts) as accounts,
        http.server.ThreadingHTTPServer(("127.0.0.1", 0), Proxy) as proxy,
    ):
        servers = (accounts, proxy)
        threads = [threading.Thread(target=server.serve_forever, daemon=True) for server in servers]
        for thread in threads:
            thread.start()
        try:
            proxy_vars = (
                "http_proxy",
                "HTTP_PROXY",
                "all_proxy",
                "ALL_PROXY",
                "no_proxy",
                "NO_PROXY",
            )
            for name in proxy_vars:
                monkeypatch.delenv(name, raising=False)
            monkeypatch.setenv("http_proxy", f"http://127.0.0.1:{proxy.server_port}")
            assert accounts_ready(accounts.server_port) is True
            assert accounts_paths == ["/internal/airgap-level"]
            assert proxy_paths == []
        finally:
            for server in servers:
                server.shutdown()
            for thread in threads:
                thread.join()


def test_messages_waits_for_a_loaded_accounts_service(chatting, monkeypatch):
    """#5121: a slow key lookup on a loaded host must not fail Messages turns with 529."""
    front, a, b = chatting
    second_key = front.store.mint_key("t-alice", "busy")
    verify_key = front.store.verify_key
    slowed: set[str] = set()

    def slow_verify(key, **kwargs):
        if key not in slowed:
            slowed.add(key)
            time.sleep(6)
        return verify_key(key, **kwargs)

    monkeypatch.setattr(front.store, "verify_key", slow_verify)
    start_all(front, a, b)

    home = answered_by(front, metadata={"user_id": "RAWNAME1"})
    assert home in "ab"
    assert answered_by(front, metadata={"user_id": "RAWNAME1"}) == home

    front.engine.load = front.engine.cap
    body, sent = ask(front)
    headers = (f"x-api-key: {second_key}", *sent[1:])
    answer = front.post(body, *headers, path=MESSAGES)
    assert answer.startswith(b"HTTP/1.1 200 "), answer
    assert len(slowed) == 2


@pytest.mark.parametrize("path", [MESSAGES, CHAT])
def test_an_adapters_request_runs_on_the_primary_and_takes_a_seat_there(messages, path):
    front, a, b = messages
    adapter(front)
    (front.folder / SETTINGS_FILE).write_text('{"version": 1, "user_cap": 9, "nodes": {}}')
    front.engine.cap = 1
    front.stop()
    front.start()
    body, sent = ask(front, stream=True)
    if path == CHAT:
        sent = (f"Authorization: Bearer {front.key}",)
    links = fill(front, a, b)
    front.engine.free.clear()
    with front.send({**body, "model": "m+x"}, *sent, path=path) as tuned:
        front.until(lambda: generated(front.engine) == ["m+x"])
        with front.send(body, *sent, path=path) as waits:
            time.sleep(0.7)
            assert generated(front.engine) == ["m+x"], "the adapter has the primary's one seat"
            front.engine.free.set()
            assert b"I am m" in b"".join(iter(lambda: tuned.recv(65536), b""))
            assert b"I am m" in b"".join(iter(lambda: waits.recv(65536), b""))
    assert generated(front.engine) == ["m+x", "m"], "its seat was free again"
    for link in links:
        link.close()


@pytest.mark.parametrize("path", [MESSAGES, CHAT])
def test_an_adapters_request_goes_to_no_node_though_they_are_free(messages, path):
    """The nodes have no adapters: one would answer with the base model and not say so."""
    front, a, b = messages
    adapter(front)
    body, sent = ask(front)
    if path == CHAT:
        sent = (f"Authorization: Bearer {front.key}",)
    assert b"I am m" in front.post({**body, "model": "m+x"}, *sent, path=path)
    assert generated(front.engine) == ["m+x"] and a.engine.bodies + b.engine.bodies == []


def held_words(answer):
    status = int(answer.split()[1])
    error = json.loads(answer.partition(b"\r\n\r\n")[2])["error"]
    return status, error["type"], error["message"]


def alone(front):
    """The primary of `messages`, without its nodes."""
    front.stop()
    (front.folder / NODES_FILE).write_text('{"version": 1, "nodes": {}}', encoding="utf-8")
    front.start()


def test_a_run_on_a_capped_primary_without_nodes_refuses_a_claude_client(messages):
    front, *_ = messages
    alone(front)
    hold(front)
    body, sent = ask(front)
    before = held_words(front.post(body, *sent, path=MESSAGES))
    GateSettings(front.folder).set_user_cap(1)
    assert held_words(front.post(body, *sent, path=MESSAGES)) == before
    assert before[:2] == (403, "permission_error")
    assert front.engine.heads == [], "nothing reached the engine that the run holds"


def test_requests_of_one_claude_session_share_the_seat_of_the_one_that_ran_already(messages):
    """The first cap is saved while the session's first request runs."""
    front, *_ = messages
    alone(front)
    engine = front.engine
    engine.free.clear()
    body, sent = ask(front, "x-claude-code-session-id: one", stream=True)
    with front.send(body, *sent, path=MESSAGES) as one:
        front.until(lambda: engine.running == 1)
        GateSettings(front.folder).set_user_cap(1)
        with front.send(body, *sent, path=MESSAGES) as two:
            front.until(lambda: engine.running == 2)
            engine.free.set()
            for link in (one, two):
                answer = b"".join(iter(lambda each=link: each.recv(65536), b""))
                assert b"message_stop" in answer


def test_a_hold_on_the_primary_leaves_the_nodes_to_a_claude_client(messages):
    front, *_ = messages
    adapter(front)
    body, sent = ask(front)
    assert answered_by(front) in "ab"
    looked = len(front.engine.heads)
    for start, status, kind, words in (
        (hold, 403, "permission_error", "The model is running a benchmark"),
        (lambda machine: maintain(machine, claude_api=True), 529, "overloaded_error", "New disk."),
    ):
        start(front)
        assert answered_by(front) in "ab"
        assert answered_by(front, stream=True) in "ab"
        for fields in ({}, {"stream": True}):
            refused = front.post({**body, **fields, "model": "m+x"}, *sent, path=MESSAGES)
            said = held_words(refused)
            assert said[:2] == (status, kind) and said[2].startswith(words), said
        if (front.folder / "run.json").exists():
            release(front)
    paths = {head.split()[1] for head in front.engine.heads[looked:]}
    assert paths <= {"/tokenize"}, "no adapter is loaded into a held engine"
    (front.folder / "maintenance.json").unlink()
    hold(front, "127.0.0.0/8")
    assert answered_by(front) == "m", "the run's own request measures the engine it holds"


def test_a_messages_request_needs_no_running_engine_on_the_primary(messages):
    front, *_ = messages
    assert answered_by(front) in "ab"
    probe = {"prompt": "only here"}  # no node is asked for tokens: this machine's engine answers
    assert front.post(probe, path="/tokenize").startswith(b"HTTP/1.1 200 ")
    assert probe in [json.loads(body) for body in front.engine.bodies]
    front.engine.stop()
    front.until(lambda: front.post(probe, path="/tokenize").startswith(b"HTTP/1.1 502 "))
    time.sleep(5.5)  # what the gate knows of its engine's models is that old at most
    assert answered_by(front) in "ab"


def test_a_restarted_gate_with_a_held_engine_leaves_messages_to_the_nodes(messages):
    """It never saw the names of its own engine's models; the nodes answer to any."""
    front, *others = messages
    front.stop()
    front.engine.stop()
    front.start()
    maintain(front, claude_api=True)
    picture = {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}
    seen = [{"role": "user", "content": [{"type": "image", "source": picture}]}]
    assert answered_by(front) in "ab"
    assert answered_by(front, stream=True) in "ab"
    assert answered_by(front, model="claude-sonnet-4-5") in "ab"
    assert answered_by(front, messages=seen) in "ab"
    body, sent = ask(front)
    said = held_words(front.post({**body, "model": "m+x"}, *sent, path=MESSAGES))
    assert said == (529, "overloaded_error", "New disk.")
    refused = front.post({**body, "model": "m\r\nx: y"}, *sent, path=MESSAGES)
    assert held_words(refused)[:2] == (404, "not_found_error") and b"\r\nx: y" not in refused
    assert sum(len(node.engine.bodies) for node in others) == 4


def test_a_name_no_header_can_carry_is_refused_while_the_known_engine_is_down(messages):
    """No engine serves such a name, so the 404 needs no answer of the engine (#4932)."""
    front, *others = messages
    assert answered_by(front) in "mab"  # The gate has the names of its engine now.
    front.engine.stop()
    maintain(front, claude_api=True)
    body, sent = ask(front)
    before = sum(len(node.engine.bodies) for node in others)
    refused = front.post({**body, "model": "m\r\nx: y"}, *sent, path=MESSAGES)
    assert held_words(refused)[:2] == (404, "not_found_error") and b"\r\nx: y" not in refused
    said = held_words(front.post({**body, "model": "other"}, *sent, path=MESSAGES))
    assert said[:2] == (529, "overloaded_error"), "a name it may serve by now"
    assert sum(len(node.engine.bodies) for node in others) == before


def test_a_request_let_in_for_the_nodes_stays_off_a_held_engine_when_they_go(messages):
    front, *_ = messages
    assert answered_by(front) in "ab"
    hold(front)
    body, sent = ask(front)
    data = json.dumps(body).encode()
    links = []
    for _ in range(2):  # let in while there are nodes; the rest of the body comes later
        links.append(front.send(data[:9], *sent, f"Content-Length: {len(data)}", path=MESSAGES))
    time.sleep(1)
    listed(front)
    front.until(lambda: b" 403 " in front.post(body, *sent, path=MESSAGES)[:14])
    for link in links:
        link.sendall(data[9:])
        with link:
            said = held_words(b"".join(iter(lambda link=link: link.recv(65536), b"")))
        assert said[:2] == (403, "permission_error"), said
    assert generated(front.engine) == [], "the run measures this engine"


def test_the_doors_errors_reach_a_claude_client_in_its_own_words(messages):
    front, *_ = messages
    body, sent = ask(front)
    body["messages"] = [{"role": "user", "content": "word " * 5000}]
    said = held_words(front.post(body, *sent, path=MESSAGES))
    assert said[:2] == (400, "invalid_request_error")
    assert said[2].startswith("prompt is too long: ") and "1000 tokens" in said[2], said


def test_a_primary_in_maintenance_refuses_a_count_when_peers_cannot_count(messages):
    front, *_ = messages
    maintain(front, claude_api=True)
    body, sent = ask(front)
    said = held_words(front.post(body, *sent, path=f"{MESSAGES}/count_tokens"))
    assert said == (529, "overloaded_error", "New disk.")
    assert front.engine.bodies == []


def test_a_primary_in_maintenance_counts_claude_tokens_on_a_compatible_peer(messages):
    front, *peers = messages
    counts = []

    for peer in peers:
        generate = peer.engine.answer

        def tokenize(call, body, generate=generate):
            if call.path != "/tokenize":
                return generate(call, body)
            asked = json.loads(body)
            counts.append((asked["model"], asked["messages"]))
            return call.reply(200, b'{"count": 17}')

        peer.engine.answer = tokenize

    maintain(front, claude_api=True)
    body, headers = ask(front)
    body.pop("max_tokens")
    answer = front.post(body, *headers, path=f"{MESSAGES}/count_tokens")
    head, _, data = answer.partition(b"\r\n\r\n")
    assert head.startswith(b"HTTP/1.1 200 "), answer
    assert json.loads(data) == {"input_tokens": 17}
    assert len(counts) == 1
    assert counts[0][0] in ("a", "b")
    assert counts[0][1] == body["messages"]
    assert front.engine.bodies == []
    assert all(not generated(peer.engine) for peer in peers)


def count(front, *sent):
    body, headers = ask(front, *sent)
    answer = front.post(body, *headers, path=f"{MESSAGES}/count_tokens")
    head, _, data = answer.partition(b"\r\n\r\n")
    return int(head.split()[1]), json.loads(data)


def tokenizes(machine, status, answer, asked=None):
    """The machine's engine answers `/tokenize` like this, and everything else as before."""
    generate = machine.engine.answer

    def reply(call, body):
        if call.path != "/tokenize":
            return generate(call, body)
        if json.loads(body) == {} and status == 200:  # the gate looks whether the route is there
            return call.reply(400, b"{}")
        if asked is not None:
            asked.append(machine)
        return call.reply(status, answer)

    machine.engine.answer = reply


@pytest.mark.parametrize(
    ("status", "answer"), [(404, (529, "overloaded_error")), (500, (500, "api_error"))]
)
def test_counts_that_nodes_cannot_answer_do_not_stop_their_generation(messages, status, answer):
    """#5895: two failed counts marked every healthy node down (`ERRORS_TO_DOWN`)."""
    front, *peers = messages
    asked = []
    for peer in peers:
        tokenizes(peer, status, b'{"error": {"message": "no tokenizer"}}', asked)
    maintain(front, claude_api=True)
    for _ in range(3):
        code, said = count(front)
        assert (code, said["error"]["type"]) == answer, said
    assert len(asked) == 6, "each count tries both nodes, so both still take requests"
    assert answered_by(front) in "ab"
    assert not generated(front.engine)


def test_a_healthy_primary_counts_itself_when_its_nodes_cannot(messages):
    """#5895: the node that the placement chose was asked, and its 404 was the client's answer."""
    front, *peers = messages
    asked = []
    tokenizes(front, 200, b'{"count": 23}')
    for peer in peers:
        tokenizes(peer, 404, b"{}", asked)
    assert count(front) == (200, {"input_tokens": 23})
    assert asked, "the placement's node is asked before the own engine"


@pytest.mark.parametrize("maintenance", [True, False], ids=["maintenance", "benchmark"])
def test_a_count_stays_off_a_primary_held_while_a_peer_is_pending(messages, maintenance):
    front, *peers = messages
    entered, reply = threading.Event(), threading.Event()

    def unavailable(call, body):
        entered.set()
        if reply.wait(10):
            call.reply(404, b"{}")

    tokenizes(front, 200, b'{"count": 23}')
    for peer in peers:
        peer.engine.answer = unavailable
    body, headers = ask(front)
    with front.send(body, *headers, path=f"{MESSAGES}/count_tokens") as link:
        try:
            assert entered.wait(10), "a peer must receive the count before the hold"
            already_asked = list(front.engine.bodies)
            if maintenance:
                maintain(front, claude_api=True)
            else:
                hold(front)
        finally:
            reply.set()
        answer = b"".join(iter(lambda: link.recv(65536), b""))

    assert front.engine.bodies == already_asked, answer
    expected = (529, "overloaded_error") if maintenance else (403, "permission_error")
    assert held_words(answer)[:2] == expected


@pytest.mark.parametrize(
    "reply",
    [b"{}", b"not-json", b'{"count":true}', b'{"count":-1}'],
    ids=["missing", "malformed", "boolean", "negative"],
)
def test_a_count_falls_back_when_the_peer_returns_an_invalid_count(messages, reply):
    front, *peers = messages
    asked = []
    tokenizes(front, 200, b'{"count": 23}')
    for peer in peers:
        tokenizes(peer, 200, reply, asked)
    assert count(front) == (200, {"input_tokens": 23})
    assert asked, "the peer's HTTP 200 must be tried before the local tokenizer"


@pytest.mark.parametrize("reply", [b"{}", b"not-json", b'{"count":true}', b'{"count":-1}'])
def test_a_count_retries_an_invalid_response_from_the_sessions_node(messages, reply):
    front, *peers = messages
    session = "x-claude-code-session-id: retry-count"
    home = answered_by(front, session)
    first, second = peers if home == "a" else peers[::-1]
    asked = []
    tokenizes(first, 200, reply, asked)
    tokenizes(second, 200, b'{"count":17}', asked)
    seen = list(front.engine.bodies)
    maintain(front, claude_api=True)

    assert count(front, session) == (200, {"input_tokens": 17})
    assert asked == [first, second]
    assert front.engine.bodies == seen
    assert answered_by(front, session) == home


@pytest.mark.parametrize("placed", [False, True], ids=["fallback", "front-door"])
def test_a_hold_starting_during_the_own_tokenizer_connection_blocks_the_send(
    chatting, monkeypatch, placed
):
    front, *peers = chatting
    if placed:
        listed(front, peers[0])
    asked = []
    for peer in peers:
        tokenizes(peer, 404, b"{}", asked)
    tokenizes(front, 200, b'{"count":23}')
    hold_file = front.folder / "maintenance.json"
    hold_text = json.dumps({"active": True, "message": "Tokenizer maintenance."})
    gate_command = with_accounts

    def start_with_hold(folder, port):
        return f"""
import asyncio
import sys
from contextvars import ContextVar
from pathlib import Path
sys.path.insert(0, {str(folder)!r})
from model_gate_adapters import ModelGateAdapters

counting = ContextVar("counting", default=False)
engine_call = ModelGateAdapters.engine_call
async def track_count(self, method, path, payload, **kwargs):
    token = counting.set(path == "/tokenize" and bool(payload))
    try:
        return await engine_call(self, method, path, payload, **kwargs)
    finally:
        counting.reset(token)
ModelGateAdapters.engine_call = track_count

open_connection = asyncio.open_connection
async def open_with_hold(host, port, **kwargs):
    connection = await open_connection(host, port, **kwargs)
    target = "ssl" in kwargs if {placed!r} else counting.get()
    if port == {front.engine.port} and target:
        Path({str(hold_file)!r}).write_text({hold_text!r})
    return connection
asyncio.open_connection = open_with_hold
""" + gate_command(folder, port)

    monkeypatch.setattr(sys.modules[__name__], "with_accounts", start_with_hold)
    start_all(*chatting)
    if not placed:
        front.until(lambda: both_ready(front))
    code, response = count(front)

    assert len(asked) == (1 if placed else 2)
    assert hold_file.exists(), "the hold began while the own engine connection was pending"
    assert (code, response.get("error")) == (
        529,
        {"type": "overloaded_error", "message": "Tokenizer maintenance."},
    )
    assert all(json.loads(body) == {} for body in front.engine.bodies)


def test_a_primary_that_cannot_count_asks_its_nodes(messages):
    front, *peers = messages
    tokenizes(front, 404, b"{}")
    for peer in peers:
        tokenizes(peer, 200, b'{"count": 17}')
    assert count(front) == (200, {"input_tokens": 17})


def test_a_count_is_made_where_the_sessions_messages_run(messages):
    """#5895, CL-33: a healthy primary counted every session itself."""
    front, *peers = messages
    tokenizes(front, 200, b'{"count": 23}')
    counts = {"a": 31, "b": 37}
    for name, peer in zip("ab", peers, strict=True):
        tokenizes(peer, 200, json.dumps({"count": counts[name]}).encode())
    sessions = [f"x-claude-code-session-id: {name}" for name in ("first", "second")]
    homes = [answered_by(front, session) for session in sessions]
    assert sorted(homes) == ["a", "b"]
    for session, home in zip(sessions, homes, strict=True):
        assert count(front, session) == (200, {"input_tokens": counts[home]})


def test_a_count_does_not_move_a_session_from_its_node(messages):
    """#5895: the retry of a count would take the session's history to another node."""
    front, *peers = messages
    session = "x-claude-code-session-id: first"
    home = answered_by(front, session)
    tokenizes(peers["ab".index(home)], 404, b"{}")
    tokenizes(peers["ab".index(home) ^ 1], 200, b'{"count": 17}')
    assert count(front, session)[0] == 200
    assert answered_by(front, session) == home


def test_a_primary_that_lost_its_count_route_asks_its_nodes(messages):
    """#5895: what the gate remembers of the route hid the nodes behind the engine's 404."""
    front, *peers = messages
    tokenizes(front, 200, b'{"count": 23}')
    for peer in peers:
        tokenizes(peer, 404, b"{}")
    assert count(front) == (200, {"input_tokens": 23})
    tokenizes(front, 404, b"{}")
    for peer in peers:
        tokenizes(peer, 200, b'{"count": 17}')
    assert count(front) == (200, {"input_tokens": 17})


def test_admin_shows_what_each_user_used_through_the_front_door(messages, tmp_path, monkeypatch):
    """R53: one row a user, with the tokens of the requests that nodes answered, for admins only."""
    front, *_ = messages
    store = AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=id)
    store.create_user("t-bob", "correct horse battery")
    keys = {"t-alice": front.key, "t-bob": store.mint_key("t-bob", "work")}
    ids = {name: store.user_by_name(name)["user_id"] for name in keys}
    store.db.close()
    mark = "MARKER7f3c"
    body = {"model": "m", "messages": [{"role": "user", "content": mark}]}
    for name, times in (("t-alice", 1), ("t-bob", 2)):
        for _ in range(times):
            sent = front.post(body, f"Authorization: Bearer {keys[name]}", path=CHAT)
            assert sent.startswith(b"HTTP/1.1 200 "), sent
    front.until(lambda: len(routed(front)) == 3)
    assert {row["user"] for row in routed(front)} == set(ids.values())
    assert front.engine.bodies == [], "the nodes answered"

    # Admin reads the folders of the one who runs it.
    monkeypatch.setenv("HOME", str(tmp_path / "admin"))
    folders = {".local/share/dreamference/accounts": tmp_path, GATE_DIR_REL: front.folder}
    for name, folder in folders.items():
        place = Path.home() / name
        place.parent.mkdir(parents=True, exist_ok=True)
        place.symlink_to(folder)
    days = sorted(row["time"][:10] for row in routed(front))

    def shown(name, by):
        inputs = {"from": days[0], "to": days[-1], "by": by}
        admin = {"id": ids[name], "username": name}
        return AdminRunner.run({"action": "node.user.usage", "inputs": inputs, "admin": admin})

    answer = shown("t-alice", "user")
    assert [(row["key"], row["tokens"]) for row in answer["fields"]["rows"]] == [
        ("t-alice", 13),
        ("t-bob", 26),
    ]
    assert mark not in json.dumps(answer)
    assert sum(row["tokens"] for row in shown("t-alice", "day")["fields"]["rows"]) == 39
    refused = shown("t-bob", "user")
    assert refused["refused"] == "ownership" and "t-alice" not in json.dumps(refused)


# -- every answered request of an account is counted once, whatever the route (#2247) --------------

COMPLETIONS, EMBEDDINGS = "/v1/completions", "/v1/embeddings"
EMBEDDED = {"object": "list", "data": [], "usage": {"prompt_tokens": 3, "total_tokens": 3}}
TURN = {"model": "m", "max_tokens": 64, "messages": [{"role": "user", "content": "hi"}]}
TEXT = {"model": "m", "max_tokens": 64, "prompt": "hi"}
STREAM = {"stream": True}
ASKED = {"stream": True, "stream_options": {"include_usage": True}}
# Route: path, body, whether the client gets the report, and the tokens that count.
PLAIN = {
    "chat": (CHAT, TURN, True, 13),
    "chat stream": (CHAT, TURN | STREAM, False, 13),
    "chat stream, asked": (CHAT, TURN | ASKED, True, 13),
    "chat stream, chunked": (CHAT, TURN | STREAM, False, 13),
    "completions": (COMPLETIONS, TEXT, True, 13),
    "completions stream": (COMPLETIONS, TEXT | STREAM, False, 13),
    "completions stream, asked": (COMPLETIONS, TEXT | ASKED, True, 13),
    "responses": (RESPONSES, {"model": "m", "input": "hi"}, True, 10),
    "responses stream": (RESPONSES, {"model": "m", "input": "hi"} | STREAM, True, 10),
    "embeddings": (EMBEDDINGS, {"model": "m", "input": "hi"}, True, 3),
}
ROUTES = PLAIN | {
    "messages": (MESSAGES, TURN, True, 13),
    "messages stream": (MESSAGES, TURN | STREAM, True, 13),
}


class EveryRoute(ChatEngine):
    """An engine with all the routes; it reports a stream's usage as the real one does."""

    def answer(self, call, body):
        if call.path == EMBEDDINGS:
            call.reply(200, json.dumps(EMBEDDED).encode())
        else:
            kind = Engine if call.path == RESPONSES else ChatEngine
            kind.answer(self, call, body)


def counted_for_accounts(front, seen=(0, 0)):
    """The lines with an account of both logs of the primary, after the first `seen` of each."""
    lines = []
    for name, known in zip(("routing.jsonl", "direct.jsonl"), seen, strict=True):
        path = front.folder / "runtime" / name
        text = path.read_text(encoding="utf-8") if path.exists() else ""
        found = [json.loads(line) for line in text.splitlines()]
        lines.append([line for line in found if line["user"] is not None][known:])
    return lines


@pytest.fixture
def signed_in(chatting):
    """Starts the primary with or without nodes and with the Messages API on or off."""

    def start(place, claude_api):
        front = chatting[0]
        for machine in chatting:
            machine.engine.stop()
            machine.engine = EveryRoute(machine.engine.model)
        settings = json.loads((front.folder / "node.json").read_text())
        service = {"embeddings": {"port": front.engine.port}}
        settings |= {"claude_api": claude_api, "api_services": service}
        (front.folder / "node.json").write_text(json.dumps(settings))
        if place == "alone":
            (front.folder / NODES_FILE).write_text('{"version": 1, "nodes": {}}', encoding="utf-8")
        start_all(*(chatting if place == "nodes" else chatting[:1]))
        new = {"username": "t-carol", "password": "correct horse battery", "client_id": "c"}
        made = front.post(new, path="/ragon/v1/users")
        token = json.loads(made.partition(b"\r\n\r\n")[2])["access_token"]
        return front, {"token": token, "key": front.key}

    return start


def test_cancelled_unplaced_request_records_zero_model_tokens(signed_in):
    """A cancelled queue entry is diagnostic only; a placed cancellation still uses tokens."""
    front, credentials = signed_in("nodes", True)
    machines = (front, *front.others)
    (front.folder / SETTINGS_FILE).write_text('{"version": 1, "user_cap": 9, "nodes": {}}')
    auth = f"Authorization: Bearer {credentials['key']}"
    body = {
        "model": "m",
        "input": "A request with enough words to estimate its prompt.",
        "stream": True,
    }

    def running():
        return sum(machine.engine.running for machine in machines)

    def position():
        query = ASK.format("queued").replace("\r\n\r\n", f"\r\n{auth}\r\n\r\n")
        response = _raw(front.port, query.encode())
        head, _, answer = response.partition(b"\r\n\r\n")
        assert b" 200 " in head.splitlines()[0]
        return json.loads(answer)["position"]

    def account_cancellations():
        return [row for row in counted_for_accounts(front)[0] if row["outcome"] == "client-gone"]

    def key_usage():
        days = ModelGateKeyUsage.read(front.folder / "runtime" / KEY_USAGE_FILE)
        return days.get(ModelGateKeyUsage.day(), {}).get(front.reference, {})

    for machine in machines:
        machine.engine.free.clear()
    with contextlib.ExitStack() as seats:
        occupied = [
            seats.enter_context(front.send(body, f"thread-id: busy-{number}"))
            for number in range(6)
        ]
        front.until(lambda: running() == 6)
        with front.send(body, auth, "thread-id: queued"):
            front.until(lambda: position() == 1)
        front.until(lambda: len(account_cancellations()) == 1)
        front.until(lambda: key_usage().get("requests") == 1)
        (queued,) = account_cancellations()
        assert queued["node"] is None
        assert (queued["tokens_in"] or 0, queued["tokens_out"] or 0) == (0, 0)
        assert (key_usage()["input_tokens"], key_usage()["output_tokens"]) == (0, 0)

        occupied.pop().close()
        front.until(lambda: running() == 5)
        with front.send(body, auth, "thread-id: placed"):
            front.until(lambda: running() == 6)
        front.until(lambda: len(account_cancellations()) == 2)
        front.until(lambda: key_usage().get("requests") == 2)
        _, placed = account_cancellations()
        assert placed["node"] and placed["tokens_in"] > 0
        assert key_usage()["input_tokens"] == placed["tokens_in"]


@pytest.mark.parametrize(
    ("place", "claude_api", "credential"),
    [
        ("alone", True, "token"),
        ("alone", True, "key"),
        ("alone", False, "token"),
        ("nodes", True, "token"),
        ("nodes", True, "key"),
        ("nodes", False, "token"),
    ],
)
def test_every_answered_request_of_an_account_is_counted_once(
    signed_in, tmp_path, monkeypatch, place, claude_api, credential
):
    """#2247: one line with the engine's tokens, also where a stream reports only when asked."""
    front, secrets = signed_in(place, claude_api)
    headers = [f"Authorization: Bearer {secrets[credential]}"]
    routes = ROUTES if claude_api else PLAIN
    found = {}
    for name, (path, body, reported, _) in routes.items():
        before = [len(lines) for lines in counted_for_accounts(front)]
        sent, more = body, ["anthropic-version: 2023-06-01"] if path == MESSAGES else []
        if name.endswith("chunked"):
            data = json.dumps(body).encode()
            sent = b"%x\r\n%b\r\n0\r\n\r\n" % (len(data), data)
            more = ["Transfer-Encoding: chunked"]
        answer = front.post(sent, *headers, *more, path=path)
        assert answer.startswith(b"HTTP/1.1 200 "), (name, answer)
        assert (b"_tokens" in answer) is reported, (name, answer)
        if body.get("stream") and path in (CHAT, COMPLETIONS):
            assert answer.count(b"[DONE]") == 1, (name, answer)
        if body.get("stream") and path == RESPONSES and credential == "token":
            assert answer.endswith(b"0\r\n\r\n"), "the answer keeps its own end"
        deadline = time.monotonic() + 3
        while not any(counted_for_accounts(front, before)) and time.monotonic() < deadline:
            time.sleep(0.02)
        time.sleep(0.2)  # a second line would come as late as the first
        lines = list(chain(*counted_for_accounts(front, before)))
        tokens = [(line["tokens_in"] or 0) + (line["tokens_out"] or 0) for line in lines]
        found[name] = tokens
    assert found == {name: [route[3]] for name, route in routes.items()}

    # The same in what Admin shows.
    monkeypatch.setenv("HOME", str(tmp_path / "admin"))
    folders = {".local/share/dreamference/accounts": tmp_path, GATE_DIR_REL: front.folder}
    for name, folder in folders.items():
        link = Path.home() / name
        link.parent.mkdir(parents=True, exist_ok=True)
        link.symlink_to(folder)
    store = AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=id)
    alice = store.user_by_name("t-alice")["user_id"]
    store.db.close()
    days = sorted(line["time"][:10] for line in chain(*counted_for_accounts(front)))
    inputs = {"from": days[0], "to": days[-1], "by": "user"}
    admin = {"id": alice, "username": "t-alice"}
    shown = AdminRunner.run({"action": "node.user.usage", "inputs": inputs, "admin": admin})
    used = {row["key"]: row["tokens"] for row in shown["fields"]["rows"] if row["tokens"]}
    name = "t-carol" if credential == "token" else "t-alice"
    assert used == {name: sum(route[3] for route in routes.values())}


@pytest.mark.parametrize("place", ["alone", "nodes"])
def test_an_answer_that_an_account_left_is_counted_once_too(signed_in, place):
    """#2247: by the length of what was asked and answered until then, as for a key."""
    front, secrets = signed_in(place, True)
    engines = [front.engine]
    if place == "nodes":
        engines += [machine.engine for machine in front.others]
    for name in ("chat stream", "responses stream", "messages stream"):
        path, body, *_ = ROUTES[name]
        before = [len(lines) for lines in counted_for_accounts(front)]
        for engine in engines:
            engine.free.clear()
        headers = [f"Authorization: Bearer {secrets['token']}", "anthropic-version: 2023-06-01"]
        headers = headers if path == MESSAGES else headers[:1]
        with front.send(body, *headers, path=path) as link:
            read = b""
            # The FrontDoor holds a response back until it has words, and this one gets none.
            while b"data: " not in read and (place, path) != ("nodes", RESPONSES):
                read += link.recv(65536)
            front.until(lambda: any(engine.running for engine in engines))
        front.until(lambda seen=before: any(counted_for_accounts(front, seen)))
        time.sleep(0.2)
        (line,) = chain(*counted_for_accounts(front, before))
        assert line["tokens_in"] and line["tokens_out"] is not None, (name, line)
        for engine in engines:
            engine.free.set()


# -- a session with thinking that moves to another node (RAGON_CLAUDE_API CL-27) ------------------


def reasons(call, body):
    """An engine's answer whose model reasoned."""
    message = {"role": "assistant", "content": "Yes.", "reasoning_content": "Let me see."}
    choice = {"index": 0, "message": message, "finish_reason": "stop"}
    call.reply(200, json.dumps({"id": "c", "choices": [choice], "usage": COUNTS}).encode())


@pytest.fixture
def thinkers(chatting):
    """The machines with the Messages API on at the nodes too, and with models that reason."""
    front, *others = chatting
    for machine in chatting:
        machine.engine.answer = reasons
    for node in others:
        node.accounts = front.accounts
        known = json.loads((node.folder / "node.json").read_text())
        (node.folder / "node.json").write_text(json.dumps({**known, "claude_api": True}))
    start_all(*chatting)
    return chatting


def group_file(node):
    return node.folder / "runtime" / GROUP_FILE


def think(machine, key, *earlier):
    """One Messages turn at a machine's own gate: the answer's thinking block and what was dropped."""
    user = {"role": "user", "content": "hi"}
    said = {"role": "assistant", "content": [*earlier, {"type": "text", "text": "Yes."}]}
    turns = [user, said, user] if earlier else [user]
    body = {"model": machine.engine.model, "max_tokens": 64, "messages": turns}
    headers = (f"x-api-key: {key}", "anthropic-version: 2023-06-01")
    answer = machine.post(body, *headers, path=MESSAGES)
    head, _, text = answer.partition(b"\r\n\r\n")
    assert head.startswith(b"HTTP/1.1 200 "), answer
    return json.loads(text)["content"][0], b"ignored=thinking" in head


def reasoning_seen(machines):
    """Whether a request to one of the engines had the earlier reasoning in it."""
    return any(b"Let me see." in body for machine in machines for body in machine.engine.bodies)


def test_a_session_keeps_its_thinking_on_every_node_of_the_group(thinkers):
    front, a, b = thinkers
    front.until(lambda: group_file(a).is_file() and group_file(b).is_file())
    for first in thinkers:
        block, _ = think(first, front.key)
        assert (block["type"], block["thinking"]) == ("thinking", "Let me see.")
        for other in thinkers:
            for machine in thinkers:
                machine.engine.bodies.clear()
            assert think(other, front.key, block)[1] is False, (first.folder, other.folder)
            assert reasoning_seen(thinkers), "the model gets its reasoning back"
            assert think(other, front.key, {**block, "thinking": "Another."})[1] is True
    # The key is in the two files only their gate's user reads, and in no log.
    (row,) = json.loads((front.folder / "runtime" / KEYS_FILE).read_text())["keys"]
    assert all(row["key"] in group_file(node).read_text() for node in (a, b))
    assert not any(row["key"] in machine.log for machine in thinkers)


def test_a_node_takes_the_groups_new_key_and_loses_it_when_it_leaves(thinkers):
    front, a, _ = thinkers
    front.until(lambda: group_file(a).is_file())
    old, _ = think(a, front.key)
    # A month later, for the primary: its key is too old to sign, and still accepted.
    front.stop()
    path = front.folder / "runtime" / KEYS_FILE
    (row,) = json.loads(path.read_text())["keys"]
    path.write_text(json.dumps({"keys": [{**row, "made": row["made"] - 31 * 86400}]}))
    front.start()
    front.until(lambda: len(json.loads(group_file(a).read_text())["keys"]) == 2)
    new, dropped = think(a, front.key, old)
    assert not dropped and new["signature"] != old["signature"]
    assert think(front, front.key, new)[1] is False
    # A restarted node still has them. One that left the group has not, and says so.
    a.stop()
    a.start()
    assert think(a, front.key, new)[1] is False
    (a.certificates / "node.pem").unlink()
    a.until(lambda: not group_file(a).exists())
    own, dropped = think(a, front.key, new)
    assert dropped and think(a, front.key, own)[1] is False


def report(node, *lines, context=True):
    head = "\r\n".join(["GET /ragon/v1/load HTTP/1.1", "Host: node", *lines, "", ""])
    tls = ClusterTls.primary_client_context() if context else None
    return _raw(node.link, head.encode(), tls)


def test_only_the_primary_hands_keys_over_and_only_to_a_node_with_the_api_on(messages, tmp_path):
    front, node, _ = messages
    front.stop()  # so that only this test asks
    line = "ragon-thinking-keys: " + ThinkingKeys(str(tmp_path)).for_node([])
    # The nodes of `messages` have the API off: the report is as it was, and nothing is kept.
    assert b"thinking_keys" not in report(node, line) and not group_file(node).exists()
    known = json.loads((node.folder / "node.json").read_text())
    (node.folder / "node.json").write_text(json.dumps({**known, "claude_api": True}))
    assert b'"thinking_keys": []' in report(node)
    assert report(node, line, context=False) == b"", "without the primary's certificate"
    node.post(b"", line, path="/ragon/v1/load")  # nor at the port the clients use
    assert b'"thinking_keys": []' in report(node, "ragon-thinking-keys: e30=")
    assert not group_file(node).exists()
    held = re.search(rb'"thinking_keys": \["([0-9a-f]{8})"\]', report(node, line))
    assert held and group_file(node).is_file()
    assert held[1].decode() in (tmp_path / KEYS_FILE).read_text()


def test_a_gate_of_a_machine_that_fails_while_it_starts_is_stopped(tmp_path, monkeypatch, started):  # noqa: F811 - the fixture above
    """#2979: the machine never reaches the list its fixture closes."""

    def never(port):
        raise AssertionError("the port never opened")

    monkeypatch.setattr(Machine, "is_open", staticmethod(never))
    with pytest.raises(AssertionError, match="never opened"):
        Machine(tmp_path / "p", PRIMARY, Engine("m"))
    assert left_running(started) == [False]


def test_a_cluster_of_three_that_fails_while_it_is_set_up_leaves_no_gate(
    nodes,  # noqa: F811 - the fixture above
    tmp_path,
    monkeypatch,
    started,  # noqa: F811 - the fixture above
):
    """#2979: the `machines` fixture stops what it started when its own setup fails."""

    def broken(*_):
        raise RuntimeError("no list of nodes")

    monkeypatch.setitem(globals(), "listed", broken)
    with pytest.raises(RuntimeError, match="no list of nodes"):
        next(a_cluster_of_three(nodes, tmp_path))
    assert left_running(started) == [False, False, False]


def test_a_cluster_of_three_stops_every_gate_when_one_will_not_close(
    nodes,  # noqa: F811 - the fixture above
    tmp_path,
    monkeypatch,
    started,  # noqa: F811 - the fixture above
):
    made = a_cluster_of_three(nodes, tmp_path)
    first = next(made)[0]  # closed last
    close = first.close

    def refuses():
        close()
        raise OSError("will not close")

    monkeypatch.setattr(first, "close", refuses)
    with pytest.raises(OSError, match="will not close"):
        next(made)
    assert left_running(started) == [False, False, False]


def test_every_machine_a_test_makes_is_closed_after_it(tmp_path, primary, started):  # noqa: F811 - the fixture above
    closing = closed_after_the_test()
    next(closing)(tmp_path / "p", PRIMARY, Engine("m"))
    assert left_running(started) == [True]
    assert list(closing) == []
    assert left_running(started) == [False]
