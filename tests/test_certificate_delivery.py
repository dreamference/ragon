"""What is sent to a node belongs to the pairing it was made for (CR-30).

A removal, or a removal and a new pairing, comes while a certificate, a trust text or the reset of
a waiting key is on its way. The machines are those of `test_certificate_clock_cluster`.
"""

import contextlib
import os
import subprocess
import sys
import threading
from collections.abc import Callable

import pytest
from certificate_clock import certificate_clock as certificate_clock

from dreamference.node.cluster_authority import ClusterAuthority
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_pairing import PAIRING_PREFIX, NodePairing
from tests.test_certificate_authority_life import DAY
from tests.test_certificate_authority_life import cluster as cluster
from tests.test_certificate_clock_cluster import House
from tests.test_certificate_clock_cluster import authority as authority
from tests.test_certificate_clock_cluster import house as house
from tests.test_certificate_revocations import _list, _lose_the_answer, _serial
from tests.test_cluster_certificates import NODE, OTHER
from tests.test_cluster_certificates import nodes as nodes
from tests.test_cluster_certificates import pairing_key as pairing_key
from tests.test_cluster_certificates import primary as primary
from tests.test_cluster_certificates import pytestmark as pytestmark
from tests.test_node_pairing import Session, answer

FIRST, SECOND = "1" * 32, "2" * 32
SET_PAIRING = "import sys; from dreamference.node.node_settings import NodeSettings as N\n"
SET_PAIRING += "N.set_pairing(sys.argv[1])"


def _pair(house: House, pairing: str) -> None:
    """The node has the new pairing's id first: `node authorize` notes it and prints it."""
    node = house.nodes[NODE]
    command = [sys.executable, "-c", SET_PAIRING, pairing]
    subprocess.run(command, env=node.environment(), check=True, timeout=60)
    session = Session(
        answer(out=f"{NODE}\nbox-{NODE[:4]}\n"), answer(out=f"{PAIRING_PREFIX}{pairing}\n")
    )
    assert NodePairing.pair_over_session(session)["node"] == NODE


def _trust(house: House, _) -> None:
    house.pair(OTHER)
    house.remove(OTHER)  # the list is another one now


def _certificate(house: House, _) -> None:
    house.clock.advance(800 * DAY)


def _waiting_key(house: House, monkeypatch) -> None:
    """Signed, not delivered, removed and added again: the node asks with a revoked key."""
    house.clock.advance(800 * DAY)
    _lose_the_answer(house, monkeypatch)
    house.remove(NODE)
    house.nodes["offline"].clear()
    with monkeypatch.context() as patch:
        patch.setattr(NodeCertificate, "after_pairing", lambda *_, **__: None)
        _pair(house, FIRST)


OWED = {"trust": _trust, "certificate": _certificate, "waiting key": _waiting_key}


def _remove(house: House) -> None:
    house.remove(NODE)


def _pair_again(house: House) -> None:
    house.remove(NODE)
    _pair(house, SECOND)


@pytest.mark.parametrize("event", [_remove, _pair_again], ids=["removed", "paired again"])
@pytest.mark.parametrize("owed", OWED)
def test_nothing_reaches_a_pairing_that_ended_while_it_was_made(house, monkeypatch, owed, event):
    _pair(house, FIRST)
    OWED[owed](house, monkeypatch)
    [record] = NodePairing.paired()
    monkeypatch.setattr(NodeCertificate, "after_pairing", lambda *_, **__: None)
    reach, sent, held = NodePairing.run, [], []

    def run(asked, request, **named):
        if held:
            sent.append(request)
        said = reach(asked, request, **named)
        if request == "certificate-read" and not held:
            event(house)
            held.append((house.kept(NODE), _noted()))
        return said

    monkeypatch.setattr(NodePairing, "run", run)
    assert NodeCertificate.ensure(record) != ""
    assert "certificate-install" not in sent
    assert (house.kept(NODE), _noted()) == held[0]


def _noted() -> list:
    return [dict(row) for row in NodeCertificate.nodes() if row["node"] == NODE]


@pytest.mark.parametrize("event", [_remove, _pair_again], ids=["removed", "paired again"])
def test_a_certificate_signed_before_the_pairing_ended_is_not_sent(house, monkeypatch, event):
    _pair(house, FIRST)
    house.clock.advance(800 * DAY)
    [record] = NodePairing.paired()
    monkeypatch.setattr(NodeCertificate, "after_pairing", lambda *_, **__: None)
    sign: Callable = NodeCertificate._sign

    def signed(*arguments):
        certificate = sign(*arguments)
        event(house)
        return certificate

    monkeypatch.setattr(NodeCertificate, "_sign", staticmethod(signed))
    before = house.kept(NODE)
    assert NodeCertificate.ensure(record) != ""
    assert house.kept(NODE) == before


@pytest.mark.parametrize("owed", OWED)
def test_a_removal_between_the_last_check_and_the_send_waits_or_wins(house, monkeypatch, owed):
    """Another process removes the node then: the send ends first, or there is none."""
    _pair(house, FIRST)
    OWED[owed](house, monkeypatch)
    [record] = NodePairing.paired()
    reach, steps, removals, kept = NodePairing.run, [], [], []

    def remove() -> None:
        _remove(house)
        steps.append("removed")

    def run(asked, request, **named):
        if request != "certificate-install":
            return reach(asked, request, **named)
        if not removals:
            removals.append(threading.Thread(target=remove))
            removals[0].start()
            removals[0].join(timeout=3)  # all the time it needs, when nothing holds it
        said = reach(asked, request, **named)
        steps.append("sent")
        with contextlib.suppress(FileNotFoundError):  # a waiting key that it let go
            kept.append(_serial(house.kept(NODE)[0]))
        return said

    monkeypatch.setattr(NodePairing, "run", run)
    NodeCertificate.ensure(record)
    removals[0].join(timeout=60)
    assert steps[-1] == "removed", "sent to a node that was removed already"
    assert set(kept) <= _list(house.trust())[1], "and the removal revoked what the node has"
    assert kept or owed == "waiting key"


def test_a_request_of_an_earlier_pairing_is_not_signed(house, monkeypatch):
    """The node has the same number in its next pairing, and is a member again."""
    _pair(house, FIRST)
    house.clock.advance(800 * DAY)
    [record] = NodePairing.paired()
    monkeypatch.setattr(NodeCertificate, "after_pairing", lambda *_, **__: None)
    reach, sign, signed = NodePairing.run, ClusterAuthority.sign_node, []

    def run(asked, request, **named):
        said = reach(asked, request, **named)
        if request == "certificate-read":
            monkeypatch.setattr(NodePairing, "run", reach)
            _pair_again(house)
        return said

    def sign_node(*arguments):
        signed.append(arguments)
        return sign(*arguments)

    monkeypatch.setattr(NodePairing, "run", run)
    monkeypatch.setattr(ClusterAuthority, "sign_node", sign_node)
    assert NodeCertificate.ensure(record) != ""
    assert signed == []


def test_a_node_refuses_what_was_made_for_its_earlier_pairing(house, monkeypatch):
    """It was under way when the node was paired again: the node itself is the last to look."""
    _pair(house, FIRST)
    house.clock.advance(800 * DAY)
    [record] = NodePairing.paired()
    monkeypatch.setattr(NodeCertificate, "after_pairing", lambda *_, **__: None)
    reach, before = NodePairing.run, house.kept(NODE)

    def run(asked, request, **named):
        if request == "certificate-install":
            monkeypatch.setattr(NodePairing, "run", reach)
            _pair_again(house)
        return reach(asked, request, **named)

    monkeypatch.setattr(NodePairing, "run", run)
    assert "pairing" in NodeCertificate.ensure(record)
    assert house.kept(NODE) == before


def test_the_removal_of_a_node_still_takes_its_certificate(house):
    """Told to delete what it has, it does, whatever pairing it has."""
    _pair(house, FIRST)
    record = {**house.nodes[NODE].record, "pairing": SECOND}
    assert NodeCertificate.withdraw(record)
    assert not os.path.lexists(house.nodes[NODE].folder / "node.pem")
