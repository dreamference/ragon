"""The advisor front's port for its primary, and how the primary finds it (FRONTDOOR R34, #1122).

The real listener with real certificates over a stand-in generator; `ragon-admin node check` looks
for it as it does each minute.
"""

import contextlib
import http.client
import json
import select
import shutil
import socket
import ssl
import threading
import time
from types import SimpleNamespace

import pytest

from dreamference.advisor import advisor_link_server
from dreamference.advisor.advisor_http_server import AdvisorHttpServer
from dreamference.advisor.advisor_link_server import AdvisorLinkServer
from dreamference.advisor.http_constants import LINK_PORT
from dreamference.advisor.serve_only import AdvisorServeOnly
from dreamference.advisor.stage_layout import MAC_CHAIN, PAIR
from dreamference.audit.cluster_connections import ClusterConnections
from dreamference.node import node_pool_check
from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.door_node_list import DoorNodeList
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_first_model import ADVISOR_HALF, NodeFirstModel
from dreamference.node.node_pool_check import NodePoolCheck
from tests.test_cluster_certificates import (  # noqa: F401 - fixtures
    NODE,
    OTHER,
    authority,
    nodes,
    primary,
    pytestmark,
)
from tests.test_front_door_advisor import QUESTION, advice, ask, info
from tests.test_front_door_gate import CHAT
from tests.test_node_pool_check import cluster  # noqa: F401 - fixture


class Generator:
    """Answers when it is let, and notes a client that left."""

    def __init__(self):
        self.asked, self.go, self.left = [], threading.Event(), threading.Event()
        self.go.set()

    def complete(self, messages, _max_tokens, _client):
        self.asked.append(messages)
        self.go.wait(20)
        return "advice"

    def stream(self, _messages, _max_tokens, client):
        yield "adv"
        # As `StageGenerator._watch_request`, which then stops the stage.
        if select.select([client], [], [], 10)[0]:
            self.left.set()


@pytest.fixture
def certified(nodes):  # noqa: F811 - the fixture above
    if shutil.which("flock", path="/usr/sbin:/usr/bin:/sbin:/bin") is None:
        pytest.skip("the cluster root helper requires flock")
    for node_id in (NODE, OTHER):
        assert nodes[node_id].certify() == ""
    NodeCertificate.ensure_primary()
    return nodes


def certificates_of(monkeypatch, node):
    """The listener finds this node's certificates, not those of the primary that the test is."""
    context = lambda: ClusterTls.node_server_context(node.folder)  # noqa: E731
    monkeypatch.setattr(
        advisor_link_server, "ClusterTls", SimpleNamespace(node_server_context=context)
    )


class Front:
    """The front of half 0: its loopback server, and its port for the primary."""

    def __init__(self, root, ready=True, model=PAIR.model, **more):
        (root / "state.json").write_text(json.dumps({"half": 0, "peer_node": NODE}))
        self.generator = Generator()
        self.loopback = AdvisorHttpServer(self.generator, lambda: ready, 0, model, **more)
        self.link = AdvisorLinkServer(self.loopback.httpd, root, 0)
        self.port = self.link.server_address[1]
        self.servers = [self.loopback.httpd, self.link]
        for server in self.servers:
            threading.Thread(target=server.serve_forever, daemon=True).start()

    def close(self):
        self.generator.go.set()
        for server in self.servers:
            server.shutdown()
            server.server_close()


@pytest.fixture
def front(certified, tmp_path, monkeypatch):
    certificates_of(monkeypatch, certified[OTHER])
    root = tmp_path / "advisor"
    root.mkdir()
    made = Front(root)
    yield made
    made.close()


def call(front, method="GET", path="/v1/models", body=None, context=None):
    """One call as the primary makes it: status and answer."""
    context = context or ClusterTls.primary_client_context()
    with (
        contextlib.closing(
            http.client.HTTPSConnection("127.0.0.1", front.port, timeout=10)
        ) as link,
        socket.create_connection(("127.0.0.1", front.port), timeout=10) as plain,
    ):
        link.sock = context.wrap_socket(plain, server_hostname=ClusterTls.node_name(OTHER))
        link.request(method, path, body and json.dumps(body))
        answer = link.getresponse()
        return answer.status, json.loads(answer.read())


def test_the_primary_gets_the_routes_of_the_loopback_port_and_the_other_half(front):
    status, said = call(front)
    row = {"id": PAIR.model, "object": "model", "state": "ready"}
    assert (status, said) == (200, {"data": [row], "peer": NODE})
    status, said = call(front, "POST", CHAT, QUESTION)
    assert (status, said["choices"][0]["message"]["content"]) == (200, "advice")
    direct = http.client.HTTPConnection("127.0.0.1", front.loopback.port, timeout=10)
    with contextlib.closing(direct):
        direct.request("GET", "/v1/models")
        assert json.loads(direct.getresponse().read()) == {"data": [row]}, "as before"


def test_the_primary_reads_the_model_of_a_chain_of_macs(certified, tmp_path, monkeypatch):
    """Tracker #214: the port for the primary names the model that the machines hold."""
    certificates_of(monkeypatch, certified[OTHER])
    made = Front(tmp_path, model=MAC_CHAIN.model)
    try:
        assert MAC_CHAIN.model != PAIR.model
        assert [row["id"] for row in call(made)[1]["data"]] == [MAC_CHAIN.model]
        assert call(made, "POST", CHAT, QUESTION)[1]["model"] == MAC_CHAIN.model
    finally:
        made.close()


@pytest.mark.parametrize("check", ["refusal", "known"])
@pytest.mark.parametrize("stream", [False, True])
def test_the_primary_too_is_told_why_the_halves_refuse_a_question(
    certified, tmp_path, monkeypatch, stream, check
):
    certificates_of(monkeypatch, certified[OTHER])
    made = Front(tmp_path, **{check: lambda: "the halves differ"})
    try:
        for _ in range(2):  # the first refusal gives the one place free again
            answer = call(made, "POST", CHAT, {**QUESTION, "stream": stream})
            assert answer == (503, {"error": "the halves differ"})
        assert made.generator.asked == []
    finally:
        made.close()


def test_nobody_but_the_primary_gets_in(front, certified):
    another = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    another.load_verify_locations(certified[NODE].folder / "trust.pem")
    with pytest.raises(OSError):
        call(front, "POST", CHAT, QUESTION, another)  # no certificate
    another.load_cert_chain(certified[NODE].folder / "node.pem")
    with pytest.raises(OSError):
        call(front, "POST", CHAT, QUESTION, another)  # a node's
    with socket.create_connection(("127.0.0.1", front.port), timeout=10) as plain:
        plain.sendall(b"GET /v1/models HTTP/1.1\r\nHost: a\r\n\r\n")
        with contextlib.suppress(ConnectionResetError):
            assert b"200" not in plain.recv(1000)
    assert front.generator.asked == []


def test_both_ports_answer_one_question_at_a_time(front):
    front.generator.go.clear()
    first = threading.Thread(target=call, args=(front, "POST", CHAT, QUESTION))
    first.start()
    while not front.generator.asked:
        time.sleep(0.01)
    direct = http.client.HTTPConnection("127.0.0.1", front.loopback.port, timeout=10)
    with contextlib.closing(direct):
        direct.request("POST", CHAT, json.dumps(QUESTION))
        assert direct.getresponse().status == 429
    assert call(front, "POST", CHAT, QUESTION)[0] == 429
    front.generator.go.set()
    first.join(10)


def test_a_caller_that_says_nothing_holds_up_no_other(front):
    with socket.create_connection(("127.0.0.1", front.port), timeout=10):
        assert call(front)[0] == 200


def test_the_port_opens_once_the_machine_joins_a_cluster(claim, certified, tmp_path, monkeypatch):
    monkeypatch.setattr(advisor_link_server, "FOLLOW_S", 0.05)
    waiting = SimpleNamespace(folder=tmp_path / "joins-later")
    certificates_of(monkeypatch, waiting)
    port = claim()
    checked_again = threading.Event()
    opened = AdvisorLinkServer._opened

    def track_open(cls, *args):
        outcome = opened(*args)
        if threading.current_thread() is not threading.main_thread():
            checked_again.set()
        return outcome

    monkeypatch.setattr(AdvisorLinkServer, "_opened", classmethod(track_open))
    loopback = AdvisorHttpServer(Generator(), lambda: True, 0)
    AdvisorLinkServer.follow(loopback.httpd, tmp_path, port)
    assert checked_again.wait(10)
    with pytest.raises(ConnectionRefusedError):
        socket.create_connection(("127.0.0.1", port), timeout=1)
    waiting.folder = certified[OTHER].folder
    until = time.monotonic() + 10
    while True:
        try:
            assert call(SimpleNamespace(port=port))[0] == 200
            break
        except ConnectionRefusedError:
            assert time.monotonic() < until
            time.sleep(0.05)
    loopback.httpd.server_close()


def test_the_ports_are_apart():
    assert LINK_PORT == 18930


# ---- the primary finds it --------------------------------------------------------------------


@pytest.fixture
def pair(cluster, tmp_path, monkeypatch):  # noqa: F811 - the fixture above
    """OTHER runs half 0 and NODE half 1; both were just paired. Only OTHER has a coder's server."""
    certificates_of(monkeypatch, cluster.nodes[OTHER])
    root = tmp_path / "advisor"
    root.mkdir()
    made = Front(root)
    monkeypatch.setattr(node_pool_check, "LINK_PORT", made.port)
    cluster.node(OTHER, "a")
    for node_id in (NODE, OTHER):
        DoorNodeList.welcome(node_id)
    cluster.pair(NODE, OTHER)
    yield cluster, made
    made.close()


def test_the_node_check_lists_the_advisor_and_gives_the_pair_no_coder_request(
    pair, monkeypatch, capsys
):
    cluster, front = pair  # noqa: F811
    sent = []
    monkeypatch.setattr(node_pool_check.NodePoolTimer, "send_model", sent.append)
    assert NodePoolCheck.run() == 0
    assert DoorNodeList.advisors() == {
        OTHER: {"host": "127.0.0.1", "port": front.port, "peer": NODE}
    }
    assert DoorNodeList.rows() == {} and sent == []
    assert capsys.readouterr().out.count("runs the advisor") == 2
    assert ClusterConnections._door_places() == {f"127.0.0.1:{front.port}": OTHER}
    # A client's question goes the whole way, and the coder's turn to the primary's own engine.
    assert info(cluster.front)["advisor"] is True
    assert advice(ask(cluster.front, "POST", CHAT, QUESTION)) == "advice"
    assert cluster.answered() == "m"
    assert cluster.machines[OTHER].engine.bodies == []


def test_a_client_that_leaves_ends_a_streamed_answer_at_the_advisor(pair):
    from tests.test_front_door_advisor import sent

    cluster, front = pair  # noqa: F811
    NodePoolCheck().look()
    with sent(cluster.front, "POST", CHAT, {**QUESTION, "stream": True}) as link:
        seen, until = b"", time.monotonic() + 8  # the head and the text may come in one piece
        while b"adv" not in seen:
            link.settimeout(max(0.1, until - time.monotonic()))
            more = link.recv(65536)
            assert more, seen
            seen += more
        assert not front.generator.left.is_set(), "it writes for a client that is there"
    assert front.generator.left.wait(10)


def test_an_advisor_that_is_silent_stays_listed_and_one_that_is_gone_does_not(pair, monkeypatch):
    del pair
    NodePoolCheck().look()
    with socket.create_server(("127.0.0.1", 0)) as silent:
        monkeypatch.setattr(node_pool_check, "LINK_PORT", silent.getsockname()[1])
        NodePoolCheck().look()
        assert set(DoorNodeList.advisors()) == {OTHER} and DoorNodeList.rows() == {}
    NodePoolCheck().look()  # nothing listens there now
    assert DoorNodeList.advisors() == {} and "advisors" not in DoorNodeList.read()
    assert set(DoorNodeList.rows()) <= {NODE, OTHER}


def names(front, peer):
    """What half 0 says of its peer from now on."""
    (front.link._root / "state.json").write_text(json.dumps({"half": 0, "peer_node": peer}))


def test_a_wrong_peer_takes_no_healthy_node_out(pair, monkeypatch, capsys):
    """#3643: what one machine says never takes another one out."""
    cluster, front = pair  # noqa: F811
    names(front, "")
    cluster.node(NODE, "a")
    NodePoolCheck().look()
    assert DoorNodeList.rows()[NODE]["tested"]
    names(front, NODE)
    for _ in range(2):
        NodePoolCheck().look()
        assert DoorNodeList.advisors()[OTHER]["peer"] == NODE
        assert DoorNodeList.rows()[NODE]["tested"]
    assert NodePoolCheck.run() == 0
    said = capsys.readouterr().out
    assert said.count("runs the advisor") == 1 and "passed its self-test" in said
    cluster.front.until(lambda: cluster.answered() == "a")
    # The same with half 0 switched off afterwards.
    with socket.create_server(("127.0.0.1", 0)) as silent:
        monkeypatch.setattr(node_pool_check, "LINK_PORT", silent.getsockname()[1])
        NodePoolCheck().look()
        assert DoorNodeList.advisors()[OTHER]["peer"] == NODE
        assert DoorNodeList.rows()[NODE]["tested"]


def test_a_former_half_is_a_coder_node_again_while_its_id_is_stale(pair, monkeypatch, capsys):
    """The halves changed, and half 0 is off and still listed with the old id."""
    cluster, _front = pair  # noqa: F811
    NodePoolCheck().look()
    assert DoorNodeList.rows() == {} and NODE in DoorNodeList.read()["new"]
    with socket.create_server(("127.0.0.1", 0)) as silent:
        monkeypatch.setattr(node_pool_check, "LINK_PORT", silent.getsockname()[1])
        cluster.node(NODE, "a")
        assert NodePoolCheck.run() == 0
        assert DoorNodeList.advisors()[OTHER]["peer"] == NODE
        assert DoorNodeList.rows()[NODE]["tested"]
        assert capsys.readouterr().out.count("runs the advisor") == 1


def on_the_network(cluster, monkeypatch):  # noqa: F811
    """NODE is found, and serves nothing; return the nodes that get a first model."""
    sent = []
    monkeypatch.setattr(node_pool_check.NodePoolTimer, "send_model", sent.append)
    browse = cluster.browse
    monkeypatch.setattr(
        node_pool_check.NodePairing,
        "model_probe_addresses",
        classmethod(lambda cls, ids: {**browse(cls, ids), NODE: ["127.0.0.1:1"]}),
    )
    return sent


def test_a_real_second_half_gets_no_request_and_no_first_model(pair, monkeypatch, capsys):
    cluster, _front = pair  # noqa: F811
    sent = on_the_network(cluster, monkeypatch)
    cluster.used = ADVISOR_HALF
    for _ in range(2):
        assert NodePoolCheck.run() == 0
        assert capsys.readouterr().out.count("runs the advisor") == 2
        # No row either: with one, the primary would schedule and cap its users' sessions.
        assert DoorNodeList.rows() == {} and sent == []
    assert cluster.answered() == "m"


def test_a_coder_node_that_becomes_the_second_half_leaves_by_its_own_word(pair, monkeypatch):
    cluster, _front = pair  # noqa: F811
    node = cluster.node(NODE, "a")
    NodePoolCheck().look()
    assert DoorNodeList.rows()[NODE]["tested"]
    node.close()
    cluster.off.add(NODE)
    NodePoolCheck().look()
    assert DoorNodeList.rows()[NODE]["tested"], "silent, as while it starts again"
    cluster.off.clear()
    cluster.used = ADVISOR_HALF
    NodePoolCheck().look()
    assert DoorNodeList.rows() == {}


def test_a_new_node_with_a_stale_peers_id_gets_its_first_model(pair, monkeypatch):
    cluster, _front = pair  # noqa: F811
    sent = on_the_network(cluster, monkeypatch)
    NodePoolCheck().look()
    assert DoorNodeList.advisors()[OTHER]["peer"] == NODE and sent == [NODE]


def test_the_node_check_lists_every_other_stage_of_a_chain_as_a_half_to_leave_alone(pair):
    """Bug #4074: the third Mac is no ordinary node when it is silent."""
    _cluster, front = pair
    third = "c" * 32
    machines = [
        {"name": "mini-a", "node": "", "key": ""},
        {"name": "mini-b", "node": NODE, "key": "k"},
        {"name": "mini-c", "node": third, "key": "k"},
    ]
    state = {"half": 0, "peer_node": NODE, "machines": machines}
    (front.link._root / "state.json").write_text(json.dumps(state))
    NodePoolCheck().look()
    assert DoorNodeList.advisor_peers() == {NODE, third}


def test_an_advisor_that_is_removed_from_the_cluster_leaves_the_list(pair):
    NodePoolCheck().look()
    DoorNodeList.forget(OTHER)
    assert DoorNodeList.advisors() == {}


def test_a_machine_with_a_half_takes_no_first_model(tmp_path):
    root = AdvisorServeOnly.home()
    root.mkdir(parents=True)
    (root / "state.json").write_text(json.dumps({"half": 1}))
    assert NodeFirstModel.in_use() == ADVISOR_HALF
