"""What a machine keeps for a clock that returns (CR-14), and what it never keeps (CR-30).

Key, certificate and trust are one generation, and one step makes it the current one (CR-12). The
machines and their clock are those of `test_certificate_clock_cluster`.
"""

import asyncio
import os
import shutil
import socket
from collections.abc import Callable
from contextlib import nullcontext
from itertools import count
from pathlib import Path

import pytest
from certificate_clock import certificate_clock as certificate_clock

from dreamference.node.cluster_door import ClusterDoor
from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_certificate_receiver import NodeCertificateReceiver
from tests.test_certificate_authority_life import DAY, LIFE
from tests.test_certificate_authority_life import cluster as cluster
from tests.test_certificate_clock_cluster import House
from tests.test_certificate_clock_cluster import authority as authority
from tests.test_certificate_clock_cluster import house as house
from tests.test_certificate_revocations import LIST_LIFE, _list
from tests.test_certificate_wrong_clock import _holds, _works
from tests.test_cluster_certificates import NODE, OTHER, Authority, Port
from tests.test_cluster_certificates import nodes as nodes
from tests.test_cluster_certificates import pairing_key as pairing_key
from tests.test_cluster_certificates import primary as primary
from tests.test_cluster_certificates import pytestmark as pytestmark

# What the jump changes beside the certificates: the text of the helper then, and each jump's length.
CHANGES = {
    "nothing": (None, 800 * DAY),
    "the authority's text": ((LIFE, "'3650 days'"), 1350 * DAY),
    "the list's text": ((LIST_LIFE, "'400 days'"), 800 * DAY),
}


@pytest.fixture(params=CHANGES)
def jump(request, house):
    """Two paired nodes, and how far the clock jumps, twice."""
    earlier, length = CHANGES[request.param]
    with house.cluster.earlier_helper(*earlier) if earlier else nullcontext():
        house.pair(NODE)
        house.pair(OTHER)
        _works(house)
    return length


def _port(house: House, port: Port) -> str:
    return house.shown(socket.create_connection(("127.0.0.1", port.port), timeout=60))


def test_what_runs_goes_back_with_its_clock_before_any_look(house, jump, monkeypatch):
    """Neither the door nor the node's port may wait for a look, or for the other machine."""

    async def no_look(_):
        await asyncio.sleep(3600)  # a timer: nothing else would keep the door's task alive

    monkeypatch.setattr(ClusterDoor, "keep_certificate", no_look)
    here, there = house.trust(), house.kept(NODE)[1]
    port = Port(house.nodes[NODE])
    try:
        with house.door():
            for _ in range(2):
                house.clock.advance(jump)
                _works(house)
                assert house.cluster.refusal(house.kept(NODE)[1], house.shown()) == ""
                assert house.cluster.refusal(house.trust(), _port(house, port)) == ""
            house.nodes["offline"].update((NODE, OTHER))
            house.clock.advance(DAY - 2 * jump)
            assert house.cluster.refusal(there, house.shown()) == ""
            assert house.cluster.refusal(here, _port(house, port)) == ""
    finally:
        port.close()
    with house.door() as shown:
        assert house.cluster.refusal(there, shown) == "", "after a restart"
    port = Port(house.nodes[NODE])
    try:
        assert house.cluster.refusal(here, _port(house, port)) == "", "after the node's restart"
    finally:
        port.close()
    house.nodes["offline"].clear()
    _holds(house)
    house.clock.advance(DAY)
    _works(house)


@pytest.mark.parametrize("when", ["before the jump", "in the jump", "after the return"])
def test_a_removed_node_stays_refused_by_every_trust_text(house, jump, when):
    removed = house.kept(OTHER)[0]
    newest, gone = 0, False

    def look(at: str, check: Callable[[House], None]) -> None:
        nonlocal newest, gone
        if at == when:
            house.remove(OTHER)
            gone = True
        check(house)
        folders = [ClusterTls.directory(), house.nodes[NODE].folder]
        if check is _holds:
            folders.pop()  # a wrong clock sends nothing
        for folder in folders:
            texts = [path.read_text() for path in folder.rglob("trust.pem")]
            numbers = {_list(text)[0] for text in texts}
            assert len(numbers) == 1 and min(numbers) >= newest, "one list, and never an older one"
            newest = max(numbers)
            assert not gone or all(
                "certificate revoked" in house.cluster.refusal(text, removed)
                for text in [(folder / "trust.pem").read_text(), *texts]
                if house.cluster.refusal(text, house.kept(NODE)[0]) == ""
            )
        assert not gone or "certificate revoked" in house.cluster.refusal(house.trust(), removed)

    look("before the jump", _works)
    house.clock.advance(jump)
    look("in the jump", _works)
    house.clock.advance(jump)
    look("still in the jump", _works)
    house.clock.advance(DAY - 2 * jump)
    look("after the return", _holds)
    house.clock.advance(DAY)
    look("at last", _works)


class _Stopped(BaseException):
    """The machine lost its power here."""


def _stop_at_each_step(monkeypatch, home: Path, work: Callable[[], object], check) -> None:
    """Does `work` again and again, each time stopped one file later, until it comes to its end."""
    saved, real = home.with_name("saved"), {name: getattr(os, name) for name in ("replace", "link")}
    shutil.copytree(home, saved, symlinks=True)
    left = [0]

    def step(name: str) -> Callable:
        def stopping(*arguments, **named):
            left[0] -= 1
            if not left[0]:
                raise _Stopped
            return real[name](*arguments, **named)

        return stopping

    for stop in count(1):
        left[0] = stop
        with monkeypatch.context() as patch:
            for name in real:
                patch.setattr(os, name, step(name))
            try:
                work()
                done = True
            except _Stopped:
                done = False
        check()
        if done:
            assert stop > 1
            return
        shutil.rmtree(home)
        shutil.copytree(saved, home, symlinks=True)


def test_a_primary_that_stops_while_it_is_replaced_has_a_working_pair(house, monkeypatch):
    NodeCertificate.ensure_primary()
    home = ClusterTls.directory()
    copied = (home / "primary.pem").read_bytes()[:400]

    def check():
        trust, held = house.trust(), house.files()[home / "primary.pem"].decode()
        assert house.cluster.refusal(trust, held[held.index("-----BEGIN CERTIFICATE") :]) == ""
        ClusterTls.door_server_context().load_cert_chain(home / "primary.pem")

    _stop_at_each_step(monkeypatch, home, NodeCertificate.replace_primary, check)
    texts = [path.read_bytes() for path in home.rglob("*") if path.is_file()]
    assert not any(copied in text for text in texts), "the key that somebody may have copied"


def test_a_node_that_stops_while_its_authority_changes_has_a_working_pair(
    house, monkeypatch, tmp_path
):
    """Key, certificate and trust of two authorities are never mixed."""
    house.pair(NODE)
    node = house.nodes[NODE]
    other = Authority(tmp_path / "another", edit=house.clock.helper_copy)
    trust = other.run("init").stdout
    monkeypatch.setenv("HOME", str(node.home))
    monkeypatch.setattr(NodeCertificateReceiver, "_close_if_paired", lambda *_: None)

    def work():
        asked = NodeCertificateReceiver.request()
        signed = other.run("sign-node", NODE, request=asked).stdout
        NodeCertificateReceiver.install(signed, trust)

    def check():
        leaf, held = house.kept(NODE)
        assert house.cluster.refusal(held, leaf) == ""
        ClusterTls.node_server_context().load_cert_chain(node.folder / "node.pem")

    _stop_at_each_step(monkeypatch, node.folder, work, check)
    assert house.kept(NODE)[1] == trust


def test_a_node_that_leaves_keeps_no_key_of_any_generation(house):
    house.pair(NODE)
    for _ in range(2):
        house.clock.advance(800 * DAY)
        _works(house)
    assert NodeCertificate.withdraw(house.nodes[NODE].record)
    left = [path for path in house.nodes[NODE].folder.rglob("*") if path.is_file()]
    assert not [path for path in left if b"PRIVATE KEY" in path.read_bytes()]
