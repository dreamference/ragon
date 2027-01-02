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
from contextlib import contextmanager
from datetime import timedelta
from pathlib import Path
from types import SimpleNamespace

import pytest
from certificate_clock import certificate_clock as certificate_clock

from dreamference.cli.dreamference_cli_controller import main
from dreamference.node import cluster_door, node_certificate
from dreamference.node.cluster_authority import ClusterAuthority, ClusterAuthorityError
from dreamference.node.cluster_certificate_timer import SERVICE_UNIT, TIMER_UNIT
from dreamference.node.cluster_door import ClusterDoor
from dreamference.node.cluster_name import ClusterName
from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_monitor_service import NodeMonitorService
from dreamference.node.node_pairing import NodePairing
from dreamference.node.removed_nodes import RemovedNodes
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
        loop = Loop()
        try:
            asyncio.run_coroutine_threadsafe(
                ClusterDoor(1).serve([listener], publish=False), loop.loop
            )
            # Python reads with the time of this machine, so `openssl` judges it afterwards.
            reader = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
            reader.check_hostname, reader.verify_mode = False, ssl.CERT_NONE
            try:
                with reader.wrap_socket(first, server_hostname="ragon.local") as link:
                    shown = ssl.DER_cert_to_PEM_cert(link.getpeercert(binary_form=True))
            except ssl.SSLError as error:
                shown = f"no certificate: {error}"
            yield shown
        finally:
            loop.stop()
            listener.close()
            # In a process of its own they end with it; here they would work in the next test's home.
            for thread in set(threading.enumerate()) - others:
                thread.join(timeout=60)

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


def test_a_node_off_for_900_days_is_linked_again_by_the_daily_run(house):
    house.pair(NODE)
    house.nodes["offline"].add(NODE)
    for _ in range(9):
        house.clock.advance(OFF / 9)
        house.daily_run()
    _ended(house, NODE)
    house.nodes["offline"].clear()
    assert house.daily_run().code == 0
    assert house.refusal(NODE) == ""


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
        assert "BEGIN CERTIFICATE" in shown


def test_a_start_without_a_helper_opens_the_door_and_asks_no_node(house, monkeypatch):
    house.pair(NODE)
    asked = []
    monkeypatch.setattr(NodeCertificate, "ensure", lambda record: asked.append(record) or "")

    def fails(*_):
        raise ClusterAuthorityError("no root helper")

    monkeypatch.setattr(ClusterAuthority, "ensure", fails)
    house.clock.advance(timedelta(days=100))
    with house.door() as shown:
        assert house.cluster.refusal(house.trust(), shown) == ""
        time.sleep(3 * CONTACT_S)
    assert asked == []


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
