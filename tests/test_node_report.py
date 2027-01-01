"""A node reports load, state, version and dropped histories to its primary (FRONTDOOR R66, R67).

The gate runs as its container runs it: the files `ModelGate.start` copies, isolated, in a process
of its own. The certificates come from the real authority and the real pairing. The engine is a
stand-in, because no engine keeps a journal of dropped histories yet: it holds a few histories,
drops the one that has been idle longest, and lists each drop with a number.

With RAGON_CLUSTER_NODE (see test_cluster_certificates.py) the tests of the report run a second time
against the node without Python, whose service holds the same port.
"""

import asyncio
import http.server
import json
import socket
import ssl
import subprocess
import sys
import threading
import time

import pytest

from dreamference import __version__
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.hardware import seat_caps
from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.group_endpoint.node_report_error import (
    NOT_A_REPORT,
    REFUSED,
    UNREACHABLE,
    NodeReportError,
)
from dreamference.node.group_endpoint.placement import HOME, LEAST_LOADED, Placement
from dreamference.node.group_endpoint.report_reader import ReportReader
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_pairing import KEY_COMMENT, NodePairing
from dreamference.node.node_remove import NodeRemove
from dreamference.node.removed_nodes import RemovedNodes
from dreamference.vllm_server import model_gate
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.model_gate_report import FOLLOW_S
from tests.port_claims import claim_port
from tests.test_cluster_certificates import (  # noqa: F401 - fixtures
    NODE,
    OTHER,
    authority,
    nodes,
    primary,
    pytest_generate_tests,
    pytestmark,
)

REPORT = b"GET /ragon/v1/load HTTP/1.1\r\nhost: node\r\n\r\n"
KEYS = [f"{number:064x}" for number in range(9)]
SLOTS = 2


class Engine:
    """ragon-serve as the gate sees it, with room for two histories."""

    def __init__(self, journal=True):
        self.journal, self.loading, self.hang = journal, False, False
        self.metrics = "told"
        self.meanwhile = None  # runs once, while the primary's question is on its way
        self.owner = "ragon-engine"
        self.server = None
        self.target = None  # of the last generation
        self.port = 0
        self.start()

    def start(self):
        self.boot, self.held, self.dropped, self.last, self.first = (
            str(time.time_ns()),
            [],
            [],
            0,
            1,
        )
        engine = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                if engine.hang:
                    time.sleep(3)
                answer = engine.answer(self.path)
                self.send_response(200 if answer is not None else 404)
                self.end_headers()
                self.wfile.write((answer or "").encode())

            def do_POST(self):
                engine.target = self.path
                asked = json.loads(self.rfile.read(int(self.headers["content-length"])))
                self.send_response(200)
                self.end_headers()
                self.wfile.write(f"generated for {asked['model']}".encode())

            def log_message(self, *_):
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", self.port), Handler)
        self.port = self.server.server_port
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def stop(self):
        self.server.shutdown()
        self.server.server_close()

    def use(self, key):
        """A request of the history `key` ran."""
        self.dropped = [(number, name) for number, name in self.dropped if name != key]
        if key in self.held:
            self.held.remove(key)
        elif len(self.held) == SLOTS:
            self.last += 1
            self.dropped.append((self.last, self.held.pop(0)))
        self.held.append(key)

    def answer(self, path):
        model = {"id": "m", "owned_by": self.owner, "max_model_len": 65536}
        if path == "/v1/models":
            adapter = {**model, "id": "m+a", "parent": "m"}
            return json.dumps({"data": [] if self.loading else [model, adapter]})
        if path == "/metrics" and self.metrics == "refused":
            return None
        if path == "/metrics":
            if self.metrics == "empty":
                return ""
            if self.metrics == "late":
                time.sleep(3)
            gauges = {"sglang:num_running_reqs": 1, "sglang:num_queue_reqs": 3}
            gauges |= {"ragon:sessions": 12, "ragon:batch": 8}
            return "".join(
                f'# TYPE {name} gauge\n{name}{{model_name="m"}} {value}.000000\n'
                for name, value in gauges.items()
            )
        if path == "/histories" and self.journal:
            if self.meanwhile is not None:
                meanwhile, self.meanwhile = self.meanwhile, None
                meanwhile()
            record = {"boot": self.boot, "first": self.first, "last": self.last}
            return json.dumps({**record, "dropped": self.dropped})
        return None


# Hold each cooperative claim through all starts and stops of its rig.
RESERVED = {}


def _free_port():
    """Claim a port that a server in this rig can bind."""
    claim = claim_port()
    port = claim.__enter__()
    RESERVED[port] = claim
    return port


def release(*ports):
    """Release the rig's claims at teardown."""
    for port in ports:
        if port in RESERVED:
            RESERVED.pop(port).__exit__(None, None, None)


def end_process(process, wait_s=10):
    """Ends a process of a test, by force if it does not end when asked; what its pipes held."""
    process.terminate()
    try:
        return process.communicate(timeout=wait_s)
    except subprocess.TimeoutExpired:  # a gate that will not end must not outlive the run
        process.kill()
        return process.communicate()


def spied_processes(monkeypatch):
    """Every process started from here on."""
    made, real = [], subprocess.Popen

    def spied(*args, **kwargs):  # a function: the run's guards may have wrapped `Popen` in one
        made.append(real(*args, **kwargs))
        return made[-1]

    monkeypatch.setattr(subprocess, "Popen", spied)
    return made


@pytest.fixture
def started(monkeypatch):
    """The processes a test starts; the ones it leaves behind are killed after it."""
    made = spied_processes(monkeypatch)
    yield made
    for process in made:
        process.kill()
        process.wait()


def left_running(started, script="model_gate_service"):
    """Of the started processes that name `script`: whether each still runs."""
    return [p.poll() is None for p in started if script in " ".join(map(str, p.args))]


class Rig:
    """One node (gate and engine) and its primary."""

    def __init__(self, node, folder):
        self.node, self.folder = node, folder
        self.engine = Engine()
        self.port, self.link = _free_port(), _free_port()
        self.process = None
        self.policy = Placement("p")
        self.policy.node_ready(NODE, seats=9, max_length=99)
        self.reader = ReportReader(self.policy)
        self.start()

    def start(self):
        # As in its container: no installed `dreamference`, so the files of the folder count (#3691).
        command = [sys.executable, "-I", "-S", str(self.folder / "model_gate_service.py")]
        command += ["--listen", f"127.0.0.1:{self.port}", "--state", str(self.folder)]
        command += ["--upstream", f"127.0.0.1:{self.engine.port}"]
        command += ["--link", f"127.0.0.1:{self.link}", "--cluster-tls", str(self.node.folder)]
        if self.node.program:
            ports = [str(port) for port in (self.port, self.link, self.engine.port)]
            command = [self.node.program, str(self.node.kept), "doors", *ports]
            command += [__version__, "org/model@abc123"]
        self.process = subprocess.Popen(command, cwd=self.folder)
        self.opened()

    def opened(self):
        """Waits for the gate's port; a start that fails leaves neither gate nor engine (#2979)."""
        try:
            self.until(lambda: self.is_open(self.port))
        except BaseException:
            self.close()
            raise

    def stop(self):
        end_process(self.process)

    def close(self):
        try:
            self.stop()
        finally:
            release(self.port, self.link)
            self.engine.stop()

    def until(self, done):
        deadline = time.time() + 20
        while not done():
            assert self.process.poll() is None and time.time() < deadline
            time.sleep(0.05)

    @staticmethod
    def is_open(port):
        with socket.socket() as probe:
            return probe.connect_ex(("127.0.0.1", port)) == 0

    def pair(self):
        assert self.node.certify() == ""
        NodeCertificate.ensure_primary()
        self.until(lambda: self.is_open(self.link))

    def turn(self, key):
        """The primary sends a request of the session `key`, and the engine runs it to its end."""
        request_id, step = self.policy.arrive("someone", key, 1)
        self.engine.use(key)
        self.policy.end(request_id)
        return step.sent[0].reason

    def read(self, node_id=NODE, port=None):
        return asyncio.run(self.reader.read(node_id, "127.0.0.1", port or self.link))[0]

    def fails(self, **asked):
        with pytest.raises(NodeReportError) as error:
            self.read(**asked)
        return error.value.reason


@pytest.fixture
def unpaired(nodes, tmp_path):  # noqa: F811 - the fixture above
    folder = tmp_path / "gate"
    with pytest.MonkeyPatch.context() as patched:
        patched.setattr(model_gate, "GATE_DIR", folder)
        for name in ("stage_tls", "app_server_launcher"):
            patched.setattr(ModelGate, name, classmethod(lambda cls: None))
        patched.setattr(ModelGate, "remove", classmethod(lambda cls, port: None))
        patched.setattr(model_gate.subprocess, "run", lambda *_, **__: None)
        ModelGate.write_served("org/model", "abc123")
        assert ModelGate.start(8000, "image") is False  # no container here: files only
    (folder / "node.json").write_text(json.dumps({"node_id": NODE}))
    made = Rig(nodes[NODE], folder)
    yield made
    made.close()


@pytest.fixture
def rig(unpaired):
    unpaired.pair()
    return unpaired


@pytest.fixture
def linux(nodes):  # noqa: F811 - the fixture above
    """For what only the Linux node has: its gate's files and holds, and Python on the node."""
    if nodes[NODE].program:
        pytest.skip("the node without Python has none")


def _raw(port, request, context=None):
    """What a caller reads from the port, with or without TLS; b"" when it is refused."""
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=20) as link:
            if context is not None:
                name = ClusterTls.node_name(NODE)
                link = context.wrap_socket(link, server_hostname=name)
            link.sendall(request)
            return b"".join(iter(lambda: link.recv(65536), b""))
    except OSError:
        return b""


def test_no_engine_promises_progress_marks(rig):
    """ragon-serve too: it is silent while it writes a tool call, so no stall limit may apply."""
    for rig.engine.owner in ("ragon-engine", "sglang", "vllm"):
        assert rig.read().marks_every_s is None


def test_a_node_reports_itself_and_the_history_it_dropped(rig):
    for key in KEYS[:3]:  # the third needs the room of the first, which has been idle longest
        rig.turn(key)
    report = rig.read()
    assert (report.state, report.version, report.hold) == ("ok", __version__, None)
    assert (report.node_id, report.build) == (NODE, "org/model@abc123")
    assert (report.running, report.queued, report.cap, report.max_length) == (1, 3, 8, 65536)
    assert report.dropped is None  # the first report the primary reads says nothing of before

    assert rig.turn(KEYS[3]) == LEAST_LOADED
    assert rig.read().dropped == {KEYS[1]}  # after "all", only what was dropped since
    assert rig.turn(KEYS[3]) == HOME
    assert rig.turn(KEYS[1]) == LEAST_LOADED


def test_a_node_names_the_version_of_a_gate_that_was_replaced_alone(linux, rig):
    """`updates:restart` starts no engine, so the start that wrote the file was the version before."""
    (rig.folder / "served.json").write_text(json.dumps({"version": "1", "build": "m"}))
    (rig.folder / "gate-version.json").write_text(json.dumps({"version": "2"}))
    assert rig.read().version == "2"


def test_a_node_ignores_a_non_string_gate_version(linux, rig):
    (rig.folder / "served.json").write_text(json.dumps({"version": "1", "build": "m"}))
    (rig.folder / "gate-version.json").write_text(json.dumps({"version": 2}))
    assert rig.read().version == "1"


def test_a_node_offers_no_more_seats_than_its_tier_has(linux, rig, monkeypatch):
    """The engine here runs 8 at once; its machine's cap, from the one table, counts when lower."""
    monkeypatch.setattr(model_gate, "GATE_DIR", rig.folder)
    monkeypatch.setenv("DREAMFERENCE_PLATFORM", "gb10")
    for cap, seats in ((5, 5), (20, 8)):
        monkeypatch.setattr(seat_caps, "SEAT_CAPS", {"gb10": cap})
        ModelGate.write_served("org/model", "abc123")
        assert rig.read().cap == seats
    (rig.folder / "served.json").write_text('{"version": "1", "build": "m"}')
    assert rig.read().cap == 8, "an earlier start named no cap"


def test_the_table_loses_the_dropped_session_and_no_other(rig):
    rig.read()
    for key in KEYS[:3]:
        rig.turn(key)
    assert rig.read().dropped == {KEYS[0]}
    reasons = [rig.policy.arrive("someone", key, 1)[1].sent[0].reason for key in KEYS[:3]]
    assert reasons == [LEAST_LOADED, HOME, HOME]


def test_a_drop_is_told_until_it_is_acknowledged_and_then_never_again(rig):
    rig.read()
    for key in KEYS[:3]:
        rig.turn(key)
    # The node answers a question, and the primary never reads the answer.
    seen = f"ragon-histories-seen: {rig.engine.boot} 0\r\n\r\n".encode()
    lost = _raw(rig.link, REPORT[:-2] + seen, ClusterTls.primary_client_context())
    assert KEYS[0].encode() in lost
    assert rig.read().dropped == {KEYS[0]}
    assert rig.read().dropped == frozenset()


def test_a_restarted_engine_has_dropped_everything_and_a_restarted_gate_nothing(rig):
    rig.read()
    for key in KEYS[:3]:
        rig.turn(key)
    rig.stop()
    assert rig.fails() == UNREACHABLE
    rig.start()
    rig.until(lambda: rig.is_open(rig.link))
    assert rig.read().dropped == {KEYS[0]}

    rig.engine.stop()
    down = rig.read()
    assert (down.state, down.dropped, down.seen) == ("unhealthy", frozenset(), "")
    rig.engine.start()
    for key in KEYS[3:6]:  # as many drops as before the restart: the number alone tells nothing
        rig.engine.use(key)
    assert rig.read().dropped is None
    assert rig.turn(KEYS[2]) == LEAST_LOADED
    assert rig.read().dropped == {KEYS[4]}
    assert rig.read().dropped == frozenset()


def test_drops_that_are_not_listed_any_more_count_as_all(rig):
    rig.read()
    for key in KEYS[:5]:
        rig.turn(key)
    rig.engine.first, rig.engine.dropped = 3, rig.engine.dropped[2:]
    assert rig.read().dropped is None
    assert rig.read().dropped == frozenset()


@pytest.mark.parametrize("comes_back", [True, False])
def test_a_history_that_came_and_went_during_the_question_is_not_lost(rig, comes_back):
    rig.read()
    rig.read()
    # All three are sent after the primary asked, and the first is evicted before the node answers.
    rig.engine.meanwhile = lambda: [rig.turn(key) for key in KEYS[:3]]
    assert rig.read().dropped == {KEYS[0]}
    if comes_back:
        assert rig.turn(KEYS[0]) == HOME  # the engine holds it again, and drops the second
        assert rig.read().dropped == {KEYS[1]}
        assert rig.turn(KEYS[0]) == HOME
        assert rig.turn(KEYS[1]) == LEAST_LOADED
    else:
        assert rig.read().dropped == {KEYS[0]}
        assert rig.read().dropped == frozenset()
        assert rig.turn(KEYS[2]) == HOME
        assert rig.turn(KEYS[0]) == LEAST_LOADED


@pytest.mark.parametrize("later", [0, 300])
def test_all_dropped_is_applied_to_a_crossing_session_too(rig, later):
    """The answer says "all", so no home may stay that a later report would not name again."""

    def meanwhile():
        rig.turn(KEYS[0])  # sent after the question
        for number in range(later + SLOTS):  # evicts it, and many more after it
            rig.engine.use(f"{number + 100:064x}")

    rig.engine.meanwhile = meanwhile
    assert rig.read().dropped is None
    assert rig.turn(KEYS[0]) == LEAST_LOADED
    rig.read()
    assert rig.turn(KEYS[0]) == HOME  # the homes are not wiped again at each question


def test_an_engine_without_a_journal_names_nothing_but_its_restart_is_seen(rig):
    rig.engine.journal = False
    assert rig.read().dropped is None
    for key in KEYS[:3]:
        rig.turn(key)
    assert rig.read().dropped == frozenset()
    rig.engine.stop()
    assert rig.read().state == "unhealthy"
    rig.engine.start()
    assert rig.read().dropped is None
    assert rig.read().dropped == frozenset()


def test_the_history_of_a_client_of_the_node_itself_is_not_named(rig):
    rig.read()
    for key in ("a-thread-id", *KEYS[:3]):
        rig.engine.use(key)
    assert rig.read().dropped == {KEYS[0]}


def test_only_the_primary_gets_a_report_and_never_over_plain_http(rig, nodes):  # noqa: F811
    primary_context = ClusterTls.primary_client_context()
    assert b"sessions_busy" in _raw(rig.link, REPORT, primary_context)
    assert b" 404 " in _raw(rig.link, REPORT.replace(b"load", b"other"), primary_context)
    assert b"HTTP/" not in _raw(rig.link, REPORT)  # at most a TLS alert
    nobody = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    nobody.load_verify_locations(ClusterTls.directory() / "trust.pem")
    assert _raw(rig.link, REPORT, nobody) == b""
    assert nodes[OTHER].certify() == ""
    nobody.load_cert_chain(nodes[OTHER].folder / "node.pem")
    assert _raw(rig.link, REPORT, nobody) == b""
    public = _raw(rig.port, REPORT.replace(b"\r\n\r\n", b"\r\nconnection: close\r\n\r\n"))
    assert public and b"sessions_busy" not in public
    assert rig.fails(node_id=OTHER) == REFUSED  # this node is not the one that was asked for


def test_a_node_that_serves_only_its_primary_still_works_for_it(linux, rig):
    follows = {"node_id": NODE, "secondary": True, "follows_name": "alpha"}
    (rig.folder / "node.json").write_text(json.dumps(follows))
    body = b'{"model": "m", "messages": []}'
    ask = b"POST /v1/chat/completions HTTP/1.1\r\nhost: node\r\nconnection: close\r\n"
    ask += b"content-type: application/json\r\ncontent-length: %d\r\n" % len(body)
    # `x-ragon-peer`: a relay on the node passes on what another machine asked.
    refused = _raw(rig.port, ask + b"x-ragon-peer: 192.0.2.9\r\n\r\n" + body)
    assert b" 403 " in refused and b"primary_only" in refused and b"alpha" in refused
    # A client that sends all before it reads gets the message too, not a reset connection.
    large = b"x" * (8 << 20)
    head = b"POST /v1/responses HTTP/1.1\r\nhost: node\r\nx-ragon-peer: 192.0.2.9\r\n"
    head += b"content-length: %d\r\n\r\n" % len(large)
    assert b"primary_only" in _raw(rig.port, head + large)
    answer = _raw(rig.link, ask + b"\r\n" + body, ClusterTls.primary_client_context())
    assert b" 200 " in answer and b"generated for m" in answer
    assert b"sessions_busy" in _raw(rig.link, REPORT, ClusterTls.primary_client_context())


def test_the_engine_of_a_node_gets_the_path_that_was_judged(linux, rig):
    body = b'{"model": "m", "messages": []}'
    ask = b"POST http://node/v1/%%63hat/completions HTTP/1.1\r\nhost: node\r\n"
    ask = (ask + b"content-length: %d\r\n\r\n") % len(body) + body
    assert b" 200 " in _raw(rig.link, ask, ClusterTls.primary_client_context())
    assert rig.engine.target == "/v1/chat/completions"


def test_the_port_opens_with_the_pairing_and_closes_with_the_removal(unpaired):
    time.sleep(0.5)  # a gate that opens the port unpaired would have done so by now
    assert unpaired.is_open(unpaired.port) and not unpaired.is_open(unpaired.link)
    unpaired.pair()
    assert unpaired.read().state == "ok"
    (unpaired.node.folder / "node.pem").unlink()
    unpaired.until(lambda: not unpaired.is_open(unpaired.link))
    assert unpaired.fails() == UNREACHABLE
    unpaired.pair()
    assert unpaired.read().state == "ok"


def _authorize_the_primary(node):
    keys = node.home / ".ssh/authorized_keys"
    keys.parent.mkdir(exist_ok=True)
    tag = "a" * 16  # the key `Node.serve` connects with
    keys.write_text(f'command="ragon-admin node serve-job --key {tag}" ssh-x AAAA {KEY_COMMENT}\n')


def _detach(node, tmp_path):
    NodePairing._save(node.record)
    store = AccountsStore(tmp_path / "a.db", primary_name="box", audit_sink=lambda _line: None)
    return NodeRemove.remove(node.record["name"], store)


def test_a_detached_node_closes_its_port_and_keeps_it_closed(linux, rig, tmp_path):
    _authorize_the_primary(rig.node)
    detached = _detach(rig.node, tmp_path)
    assert detached["removed"] and detached["unconfirmed"] == [], detached["message"]
    rig.until(lambda: not rig.is_open(rig.link))
    assert NodeCertificate.renew_all() == []  # the daily run
    time.sleep(FOLLOW_S + 1)
    assert not rig.is_open(rig.link) and rig.fails() == UNREACHABLE
    rig.node.follow()  # the removal took its pin
    rig.pair()
    assert rig.read().state == "ok"


def test_only_the_primary_closes_the_port(linux, rig):
    _authorize_the_primary(rig.node)
    assert rig.node.serve("unpair").returncode == 0  # another machine that had paired with it
    time.sleep(FOLLOW_S + 1)
    assert rig.read().state == "ok"


def test_a_node_that_leaves_its_primary_itself_closes_the_port(linux, rig):
    code = "from dreamference.node.node_admin_runtime import NodeAdminRuntime\n"
    code += f"assert NodeAdminRuntime.choose_primary({OTHER!r})"
    subprocess.run([sys.executable, "-c", code], env=rig.node.environment(), check=True)
    rig.until(lambda: not rig.is_open(rig.link))


def test_a_node_that_is_off_when_it_is_detached_is_out_and_asked_later(linux, rig, nodes, tmp_path):  # noqa: F811
    nodes["offline"].add(NODE)
    detached = _detach(rig.node, tmp_path)
    assert detached["removed"] and detached["unconfirmed"] == ["cluster-secrets"]
    assert not NodePairing.record_path(NODE).exists()
    assert RemovedNodes.fitting(rig.node.record["name"]), "a later try closes its port"


@pytest.mark.parametrize("metrics", ["late", "refused", "empty"])
def test_a_load_that_is_not_told_is_unknown_and_never_zero(rig, metrics):
    rig.read()
    rig.read()
    for key in KEYS[:3]:
        rig.turn(key)
    rig.engine.metrics = metrics
    report = rig.read()
    assert (report.state, report.running, report.queued) == ("unhealthy", None, None)
    assert report.dropped == {KEYS[0]}
    rig.engine.metrics = "told"
    report = rig.read()
    assert (report.state, report.running, report.queued) == ("ok", 1, 3)


def test_a_loading_and_a_hanging_engine_are_told_apart_from_a_silent_node(rig):
    rig.engine.loading = True
    assert rig.read().state == "loading"
    rig.engine.loading = False
    assert rig.read().state == "ok"
    rig.engine.hang = True
    report = rig.read()  # within the 2 s of a check
    assert (report.state, report.dropped, report.seen) == ("unhealthy", frozenset(), "")


def test_maintenance_and_a_benchmark_hold_the_node(linux, rig):
    run = {"run": "r", "heartbeat": time.time(), "networks": ["10.0.0.0/8"], "until": 5}
    (rig.folder / "run.json").write_text(json.dumps(run))
    assert rig.read().hold == {"kind": "bench", "until": 5}
    (rig.folder / "maintenance.json").write_text(json.dumps({"active": True}))
    assert rig.read().hold == {"kind": "operator", "until": None}


def test_an_answer_that_is_no_report_is_named_as_such():
    from dreamference.node.group_endpoint.node_report import NodeReport

    for body in (b"", b"[]", b"{}", b'{"histories": {}}'):
        with pytest.raises(NodeReportError) as error:
            NodeReport.parse(body)
        assert error.value.reason == NOT_A_REPORT


def _policy(*sessions):
    policy = Placement("p")
    policy.node_ready("a", seats=9, max_length=99)
    for session in sessions:
        policy.end(policy.arrive("u", session, 1)[0])
    policy.node_ready("b", seats=9, max_length=99)
    return policy


def _next(policy, session):
    return policy.arrive("u", session, 1)[1].sent[0].reason


def test_all_dropped_leaves_no_home_not_even_of_a_running_request():
    policy = _policy("s")
    asked_at = policy.sent
    policy.node_out("b")
    assert _next(policy, "running") == LEAST_LOADED  # it runs on "a" until the end
    policy.node_ready("b", seats=9, max_length=99)
    _, kept = policy.histories_dropped("a", None, asked_at)
    assert not kept
    assert [_next(policy, s) for s in ("s", "running")] == [LEAST_LOADED, LEAST_LOADED]


def test_a_request_that_crosses_the_report_keeps_its_home():
    dropped = {"s"}
    policy = _policy("s", "other")
    asked_at = policy.sent
    policy.end(policy.arrive("u", "s", 1)[0])  # sent after the question: its history is new
    policy.histories_dropped("a", dropped, asked_at)
    assert _next(policy, "s") == HOME
    policy.histories_dropped("a", dropped, policy.sent)  # it runs there now
    assert _next(policy, "s") == HOME
    assert _next(policy, "other") == HOME


def test_a_session_that_moved_away_keeps_its_new_home():
    policy = _policy("s")
    policy.node_out("a")
    policy.end(policy.arrive("u", "s", 1)[0])
    policy.node_ready("a", seats=9, max_length=99)
    policy.histories_dropped("a", {"s"}, policy.sent)
    policy.histories_dropped("a", None, policy.sent)
    assert _next(policy, "s") == HOME


def test_the_gate_container_gets_the_link_and_the_certificates_folder():
    command = ModelGate.run_command(8000, "image")
    assert command[command.index("--link") + 1] == "0.0.0.0:18200"
    inside = command[command.index("--cluster-tls") + 1]
    assert f"{ClusterTls.directory()}:{inside}:ro" in command
    assert ModelGate.link_port(60000) == 49800


def test_a_gate_that_never_opens_its_port_is_stopped_with_its_engine(
    nodes,  # noqa: F811
    tmp_path,
    monkeypatch,
    started,
):
    """#2979: a rig that fails while it starts returns nothing that a fixture could close."""
    stopped, stop = [], Engine.stop
    monkeypatch.setattr(Engine, "stop", lambda self: stopped.append(self) or stop(self))

    def never(port):
        raise AssertionError("the port never opened")

    monkeypatch.setattr(Rig, "is_open", staticmethod(never))
    folder = tmp_path / "gate"
    folder.mkdir()
    (folder / "model_gate_service.py").write_text("import time\ntime.sleep(60)\n")
    node = nodes[NODE]
    with pytest.raises(AssertionError, match="never opened"):
        Rig(node, folder)
    gate = f"{node.program} {node.kept} doors" if node.program else "model_gate_service"
    assert left_running(started, gate) == [False]
    assert len(stopped) == 1


def test_a_process_that_ignores_the_request_to_end_is_killed(started):
    code = "import signal, time\nsignal.signal(signal.SIGTERM, signal.SIG_IGN)\n"
    code += "print(flush=True)\ntime.sleep(60)\n"
    process = subprocess.Popen([sys.executable, "-c", code], stdout=subprocess.PIPE)
    process.stdout.readline()
    end_process(process, 0.2)
    process.stdout.close()
    assert process.poll() is not None
