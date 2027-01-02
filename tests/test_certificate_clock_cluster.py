"""The cluster's certificates past their end (CT-7), renewed by what runs on its own.

Each test moves the shared clock while the machines are off, shows that the old chain is refused
at that time, starts what a machine starts by itself (the installed timer's own command, or the
door), and has `openssl` read what is then served and held at the same time.
"""

import asyncio
import os
import socket
import ssl
import threading
import time
from collections.abc import Callable, Iterator
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from datetime import timedelta
from pathlib import Path
from types import SimpleNamespace

import pytest
from certificate_clock import certificate_clock as certificate_clock

from dreamference.cli.dreamference_cli_controller import main
from dreamference.node import cluster_authority, cluster_door, node_certificate
from dreamference.node.cluster_authority import ClusterAuthority, ClusterAuthorityError
from dreamference.node.cluster_certificate_timer import SERVICE_UNIT, TIMER_UNIT
from dreamference.node.cluster_door import ClusterDoor
from dreamference.node.cluster_name import ClusterName
from dreamference.node.cluster_tls import ClusterTls, ClusterTlsError
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_monitor_service import NodeMonitorService
from dreamference.node.node_pairing import NodePairing
from dreamference.node.removed_nodes import RemovedNodes
from dreamference.vllm_server.model_gate_tls import ModelGateTls
from tests.test_certificate_authority_life import DAY, LIFE, Cluster
from tests.test_certificate_authority_life import cluster as cluster
from tests.test_cluster_certificates import NODE, OTHER, Node
from tests.test_cluster_certificates import nodes as nodes
from tests.test_cluster_certificates import pairing_key as pairing_key
from tests.test_cluster_certificates import primary as primary
from tests.test_cluster_door import Loop, until
from tests.test_node_pairing import Session, answer

OFF = 900 * DAY
CONTACT_S = 0.3
COMMAND = "ExecStart=%h/.local/bin/ragon-admin "
# A node is a process of its own, which reads the shared clock as well.
NODE_CLOCK = """\
import os, time
from datetime import datetime, timezone


def now():
    with open(os.environ["CERTIFICATE_TEST_CLOCK"]) as written:
        return datetime.fromisoformat(written.read()).replace(tzinfo=timezone.utc).timestamp()


time.time = now
"""


class House:
    """A primary with its door and its timer, and two nodes, all at the time of one clock."""

    def __init__(self, cluster: Cluster, nodes: dict, systemctl: list, capsys):
        self.cluster, self.nodes, self.systemctl, self.capsys = cluster, nodes, systemctl, capsys
        self.clock = cluster.clock
        self.address: tuple[str, int] = ("", 0)  # of the door that is open

    def pair(self, node_id: str) -> None:
        session = Session(answer(out=f"{node_id}\nbox-{node_id[:4]}\n"))
        assert NodePairing.pair_over_session(session)["node"] == node_id

    def remove(self, node_id: str) -> None:
        """`ragon-admin node remove` of a node that does not answer."""
        [record] = [row for row in NodePairing.paired() if row["node"] == node_id]
        RemovedNodes.detach(RemovedNodes.begin(record, ask_node=False))

    def daily_run(self) -> SimpleNamespace:
        """What systemd starts once a day, and after the start when it missed a day."""
        folder = NodeMonitorService.unit_dir()
        assert "Persistent=true" in (folder / TIMER_UNIT).read_text()
        assert ("enable", "--now", TIMER_UNIT) in self.systemctl
        lines = (folder / SERVICE_UNIT).read_text().splitlines()
        [command] = [line.removeprefix(COMMAND) for line in lines if line.startswith("ExecStart=")]
        self.capsys.readouterr()
        with pytest.raises(SystemExit) as ended:
            main(command.split())
        said = self.capsys.readouterr()
        return SimpleNamespace(code=ended.value.code or 0, out=said.out, err=said.err)

    @contextmanager
    def door(self) -> Iterator[str]:
        """The door from its start to its end; gives what its very first connection was shown.

        systemd listens before it starts the door, so that connection is there already.
        """
        others = set(threading.enumerate())
        listener = socket.create_server(("127.0.0.1", 0))
        first = socket.create_connection(listener.getsockname(), timeout=60)
        listener.setblocking(False)
        self.address = listener.getsockname()
        loop = Loop()
        try:
            asyncio.run_coroutine_threadsafe(
                ClusterDoor(1).serve([listener], publish=False), loop.loop
            )
            yield self.shown(first)
        finally:
            loop.stop()
            listener.close()
            # In a process of its own they end with it; here they would work in the next test's home.
            for thread in set(threading.enumerate()) - others:
                thread.join(timeout=60)

    def shown(self, link: socket.socket | None = None, name: str = "ragon.local") -> str:
        """What the open door, or the port at `link`, shows to a client that asks for `name`."""
        # Python reads with the time of this machine, so `openssl` judges it afterwards.
        reader = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        reader.check_hostname, reader.verify_mode = False, ssl.CERT_NONE
        raw = link or socket.create_connection(self.address, timeout=60)
        try:
            with reader.wrap_socket(raw, server_hostname=name) as read:
                return ssl.DER_cert_to_PEM_cert(read.getpeercert(binary_form=True))
        except ssl.SSLError as error:
            return f"no certificate: {error}"

    @staticmethod
    def trust() -> str:
        return (ClusterTls.directory() / "trust.pem").read_text()

    def kept(self, node_id: str) -> tuple[str, str]:
        """The certificate and the trust that a node has now."""
        return _leaf(self.nodes[node_id].folder / "node.pem"), (
            self.nodes[node_id].folder / "trust.pem"
        ).read_text()

    def refusal(self, node_id: str) -> str:
        """Why one side of the link to a node refuses the other; empty when both accept."""
        leaf, trust = self.kept(node_id)
        own = _leaf(ClusterTls.directory() / "primary.pem")
        return self.cluster.refusal(self.trust(), leaf) + self.cluster.refusal(trust, own)

    def files(self) -> dict[Path, bytes]:
        """Every certificate that is in use here and on the nodes."""
        folders = [ClusterTls.directory(), *(self.nodes[each].folder for each in (NODE, OTHER))]
        paths = [folder / name for folder in folders for name in ("primary.pem", "node.pem")]
        return {path: path.read_bytes() for path in paths if path.is_file()}


def _leaf(path: Path) -> str:
    held = path.read_text()
    return held[held.index("-----BEGIN CERTIFICATE") :]


@pytest.fixture
def authority(cluster):
    """The one whose helper has the shared clock."""
    return cluster.made


@pytest.fixture
def house(cluster, nodes, primary, pairing_key, monkeypatch, capsys) -> House:
    folder = cluster.clock.timestamp_file.with_name("node-clock")
    folder.mkdir()
    (folder / "sitecustomize.py").write_text(NODE_CLOCK)
    plain = Node.environment

    def environment(self):
        made = plain(self)
        made["PYTHONPATH"] = os.pathsep.join((str(folder), made["PYTHONPATH"]))
        return made

    monkeypatch.setattr(Node, "environment", environment)
    monkeypatch.setattr(time, "time", lambda: float(cluster.clock.epoch))
    # The names of the machine that runs the tests would be a reason of their own to sign again.
    monkeypatch.setattr(ClusterName, "names", lambda: [ClusterName.host()])
    monkeypatch.setattr(cluster_door, "CONTACT_S", CONTACT_S, raising=False)
    monkeypatch.setattr(cluster_door, "RETRY_S", CONTACT_S)
    monkeypatch.setattr(node_certificate, "RETRY_AFTER_PAIRING_S", ())
    return House(cluster, nodes, primary, capsys)


def _ended(house: House, *node_ids: str) -> None:
    for node_id in node_ids:
        assert "certificate has expired" in house.refusal(node_id)


def test_a_node_off_for_900_days_is_linked_again_by_the_daily_run(house, monkeypatch):
    def unexpected_contact(*_):
        pytest.fail("the timer alone should reach the node")

    monkeypatch.setattr(ClusterDoor, "contact_nodes", unexpected_contact, raising=False)
    house.pair(NODE)
    old_leaf, _ = house.kept(NODE)
    house.nodes["offline"].add(NODE)
    for _ in range(9):
        house.clock.advance(OFF / 9)
        house.daily_run()
    _ended(house, NODE)
    house.nodes["offline"].clear()
    assert house.daily_run().code == 0
    assert house.refusal(NODE) == ""
    assert house.kept(NODE)[0] != old_leaf


def test_a_node_off_for_900_days_is_linked_again_by_its_first_contact(house):
    """Nobody waits for the next day, and nobody types a command."""
    house.pair(NODE)
    house.nodes["offline"].add(NODE)
    house.clock.advance(OFF)
    with house.door():
        assert until(lambda: "offline" in NodeCertificate.nodes()[0]["problem"])
        _ended(house, NODE)
        house.nodes["offline"].clear()
        assert until(lambda: house.refusal(NODE) == "")


def test_a_primary_off_for_900_days_shows_a_new_certificate_at_its_first_connection(house):
    house.pair(NODE)
    house.clock.advance(OFF)
    _ended(house, NODE)
    with house.door() as shown:
        assert house.cluster.refusal(house.trust(), shown) == ""
        assert until(lambda: house.refusal(NODE) == ""), "then its nodes"


def test_an_authority_that_ended_is_issued_again_by_the_doors_start(house):
    with house.cluster.earlier_helper(LIFE, "'3650 days'"):
        house.pair(NODE)
    old = house.trust()
    house.clock.advance(3651 * DAY)
    assert "certificate has expired" in house.cluster.refusal(old, house.kept(NODE)[0])
    with house.door() as shown:
        assert "certificate has expired" in house.cluster.refusal(old, shown)
        assert house.cluster.refusal(house.trust(), shown) == ""
        assert until(lambda: house.refusal(NODE) == ""), "the node has the new text"


def test_a_list_that_ended_is_sent_again_and_the_removed_node_stays_refused(house):
    house.pair(OTHER)
    with house.cluster.earlier_helper("'36500 days'", "'400 days'"):
        house.pair(NODE)
        house.remove(OTHER)
        assert house.daily_run().code == 0
    removed, _ = house.kept(OTHER)
    leaf, old = house.kept(NODE)
    house.clock.advance(401 * DAY)
    assert "CRL has expired" in house.cluster.refusal(old, leaf)
    with house.door():
        assert until(lambda: house.refusal(NODE) == "")
        assert house.kept(NODE)[0] == leaf, "only the list was old"
        assert "certificate revoked" in house.cluster.refusal(house.kept(NODE)[1], removed)


def test_a_helper_that_hangs_does_not_keep_the_door_shut(house, monkeypatch):
    """The start waits for a new certificate, but not for ever."""
    house.pair(NODE)
    house.clock.advance(OFF)
    monkeypatch.setattr(cluster_door, "FIRST_LOOK_S", 0.5, raising=False)
    monkeypatch.setattr(ClusterAuthority, "ensure", lambda: time.sleep(5))
    began = time.monotonic()
    with house.door() as shown:
        assert time.monotonic() - began < 4
        assert shown.startswith("no certificate"), "a pair that ended is not served"
        assert house.shown().startswith("no certificate"), "also not when the door is open"


def _hello(name: str) -> bytes:
    """The first message of a client that asks for `name`."""
    asked = ssl.MemoryBIO()
    client = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT).wrap_bio(ssl.MemoryBIO(), asked, False, name)
    with pytest.raises(ssl.SSLWantReadError):
        client.do_handshake()
    return asked.read()


def _closed(links: list[socket.socket]) -> int:
    """How many of the connections the other side has closed by now."""
    closed = 0
    for link in links:
        link.setblocking(False)
        try:
            closed += link.recv(1) == b""
        except BlockingIOError:
            pass
        except ConnectionResetError:
            closed += 1
    return closed


@pytest.mark.parametrize("says", ["ragon.local", ""], ids=["the cluster's name", "nothing"])
def test_connections_that_wait_for_the_first_look_are_limited(house, monkeypatch, says):
    """The gate runs in the same process, and a quarter of its files is 256 by default."""
    house.pair(NODE)
    ModelGateTls.ensure(names=["spark-1.local", "localhost"])
    house.clock.advance(OFF)
    ensure, entered, release = ClusterAuthority.ensure, threading.Event(), threading.Event()

    def slow():
        entered.set()
        release.wait(60)
        return ensure()

    def crowd() -> tuple[bool, str]:
        links = []
        try:
            assert entered.wait(30)
            for _ in range(300):
                links.append(socket.create_connection(house.address, timeout=5))
                links[-1].sendall(_hello(says) if says else b"")
            few = until(lambda: 300 - _closed(links) < 256)
            link = socket.create_connection(house.address, timeout=5)
            return few, house.shown(link, "localhost")
        finally:
            for link in links:
                link.close()
            release.set()

    monkeypatch.setattr(ClusterAuthority, "ensure", slow)
    with ThreadPoolExecutor(1) as beside:
        asked = beside.submit(crowd)
        with house.door() as shown:
            few, page = asked.result()
            assert few, "one more than the limit is closed at once"
            assert page.startswith("-----BEGIN"), "a model request is answered"
            if says:
                assert house.cluster.refusal(house.trust(), shown) == "", "the first one waited"
            assert house.cluster.refusal(house.trust(), house.shown()) == ""


def test_only_the_clusters_names_wait_for_the_first_look(house, monkeypatch):
    """The door has other pages, with a certificate of their own, and they need no helper."""
    house.pair(NODE)
    ModelGateTls.ensure(names=["spark-1.local", "localhost"])
    house.clock.advance(OFF)
    ensure, entered, release = ClusterAuthority.ensure, threading.Event(), threading.Event()
    answers: list[str] = []

    def slow():
        entered.set()
        release.wait(30)
        return ensure()

    def other_page():
        try:
            assert entered.wait(30)
            link = socket.create_connection(house.address, timeout=5)
            answers.append(house.shown(link, "localhost"))
        finally:
            release.set()

    monkeypatch.setattr(ClusterAuthority, "ensure", slow)
    page = threading.Thread(target=other_page)
    page.start()
    with house.door() as shown:
        page.join()
        assert house.cluster.refusal(house.trust(), shown) == "", "the first client waited"
        assert [answer[:10] for answer in answers] == ["-----BEGIN"]
        assert answers != [shown]


def test_the_first_look_has_the_time_that_the_helper_may_take():
    """It is asked for the trust and for the certificate."""
    assert cluster_door.FIRST_LOOK_S >= 2 * cluster_authority.TIMEOUT_S


def test_a_working_door_answers_while_the_helper_is_blocked(house, monkeypatch):
    house.pair(NODE)
    entered, release = threading.Event(), threading.Event()
    ensure = ClusterAuthority.ensure

    def blocked():
        entered.set()
        if not release.wait(5):
            raise ClusterAuthorityError("fixture helper timed out")
        return ensure()

    monkeypatch.setattr(cluster_door, "FIRST_LOOK_S", 15, raising=False)
    monkeypatch.setattr(ClusterAuthority, "ensure", blocked)
    began = time.monotonic()
    with house.door() as shown:
        try:
            assert time.monotonic() - began < 4
            assert entered.wait(1)
            assert house.cluster.refusal(house.trust(), shown) == ""
        finally:
            release.set()


def test_a_start_without_a_helper_opens_the_door_and_asks_no_node(house, monkeypatch):
    house.pair(NODE)
    asked = []
    monkeypatch.setattr(NodeCertificate, "ensure", lambda record: asked.append(record) or "")

    def fails(*_):
        raise ClusterAuthorityError("no root helper")

    ensure = ClusterAuthority.ensure
    monkeypatch.setattr(ClusterAuthority, "ensure", fails)
    house.clock.advance(timedelta(days=800))
    with house.door() as shown:
        assert house.cluster.refusal(house.trust(), shown) == ""
        time.sleep(3 * CONTACT_S)
        assert asked == []
        monkeypatch.setattr(ClusterAuthority, "ensure", ensure)
        assert until(lambda: any(record["node"] == NODE for record in asked))


def test_first_contact_asks_only_a_node_that_is_owed_something(house, monkeypatch):
    house.pair(NODE)
    house.pair(OTHER)
    house.remove(OTHER)
    assert house.daily_run().code == 0
    asked: list[str] = []
    reach: Callable = NodePairing.run

    def run(record, *arguments, **named):
        asked.append(record["node"])
        return reach(record, *arguments, **named)

    monkeypatch.setattr(NodePairing, "run", run)
    with house.door():
        time.sleep(4 * CONTACT_S)
    assert asked == []
    house.clock.advance(OFF)
    with house.door():
        assert until(lambda: house.refusal(NODE) == "")
    assert set(asked) == {NODE}, "a removed node gets nothing"


def test_nodes_that_hang_do_not_hold_the_one_that_answers(house, monkeypatch):
    """Sixteen that hang, and the one that answers is the last: each has a limit of its own."""
    house.pair(NODE)
    house.clock.advance(OFF)
    [record] = NodePairing.paired()
    hanging = [
        {**record, "node": f"{number:032x}", "name": f"hangs-{number}"} for number in range(16)
    ]
    for row in hanging:
        NodePairing._save(row)
    rows = [*hanging, record]
    monkeypatch.setattr(NodePairing, "paired", lambda: rows)
    reach: Callable = NodePairing.run
    now, most, lock = 0, 0, threading.Lock()

    def run(asked, *arguments, **named):
        nonlocal now, most
        if asked["node"] == NODE:
            return reach(asked, *arguments, **named)
        with lock:
            now += 1
            most = max(most, now)
        time.sleep(1)  # its limit
        with lock:
            now -= 1
        raise ClusterTlsError("it did not answer in time")

    monkeypatch.setattr(NodePairing, "run", run)
    NodeCertificate.ensure_primary()
    began = time.monotonic()
    ended: list[float] = []
    first = threading.Thread(target=NodeCertificate.first_contact)
    first.start()
    if until(lambda: house.refusal(NODE) == ""):
        ended.append(time.monotonic() - began)
    first.join()
    assert ended and ended[0] < 8, "16 after each other take 16"
    assert 1 < most <= 8, "a fixed number at the same time"
    problems = {row["node"]: row["problem"] for row in NodeCertificate.nodes()}
    assert all("in time" in problems[row["node"]] for row in hanging) and not problems[NODE]
