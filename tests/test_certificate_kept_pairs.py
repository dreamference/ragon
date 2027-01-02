"""What a machine keeps for a clock that returns (CR-14), and what it never keeps (CR-30).

Key, certificate and trust are one generation, and one step makes it the current one (CR-12). The
machines and their clock are those of `test_certificate_clock_cluster`.
"""

import asyncio
import os
import shutil
import socket
import ssl
import sys
from collections.abc import Callable
from contextlib import nullcontext
from datetime import UTC, datetime
from itertools import count
from pathlib import Path
from typing import NamedTuple

import pytest
from certificate_clock import certificate_clock as certificate_clock

from dreamference.node.cluster_authority import ClusterAuthority
from dreamference.node.cluster_door import ClusterDoor
from dreamference.node.cluster_generations import ClusterGenerations
from dreamference.node.cluster_tls import (
    CRL_BEGIN,
    NODE_FILE,
    TRUST_FILE,
    ClusterTls,
    ClusterTlsError,
)
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_certificate_receiver import NodeCertificateReceiver
from tests.test_certificate_authority_life import DAY, LIFE
from tests.test_certificate_authority_life import cluster as cluster
from tests.test_certificate_clock_cluster import House, _leaf
from tests.test_certificate_clock_cluster import authority as authority
from tests.test_certificate_clock_cluster import house as house
from tests.test_certificate_revocations import LIST_LIFE, NEW_KEY, REQUEST, _list, _serial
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


class _Used(NamedTuple):
    """What one side of the link works with at this moment."""

    own: str  # its certificate
    trust: str  # the authority's texts and the list
    number: int  # of the list
    revoked: set[int]


def _used(folder: Path) -> _Used:
    """What the context of the side in `folder` was given, read where Python's `ssl` gets it."""
    own, trust = [], []
    chain, verify = ssl.SSLContext.load_cert_chain, ssl.SSLContext.load_verify_locations

    def load_chain(self, certfile, *others):
        own.append(_leaf(Path(certfile)))
        chain(self, certfile, *others)

    def load_trust(self, cafile=None, capath=None, cadata=None):
        trust.append((cadata or "") + Path(cafile).read_text())
        verify(self, cafile, capath, cadata)

    node = folder != ClusterTls.directory()
    with pytest.MonkeyPatch.context() as patch:
        patch.setattr(ssl.SSLContext, "load_cert_chain", load_chain)
        patch.setattr(ssl.SSLContext, "load_verify_locations", load_trust)
        (ClusterTls.node_server_context if node else ClusterTls.primary_client_context)(folder)
    assert trust[0].count("BEGIN X509 CRL") == 1, "two lists: openssl would take either"
    authority, begin, listed = trust[0].partition("-----BEGIN X509 CRL")
    last = authority[authority.rindex("-----BEGIN CERTIFICATE") :]
    return _Used(own[0], trust[0], *_list(last + begin + listed)[:2])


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
    removed, start = house.kept(OTHER)[0], house.clock.now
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
            used, now = [], house.clock.now
            for when_used in (start, now):
                house.clock.set(when_used)
                used.append(_used(folder))
            numbers = {each.number for each in used}
            assert len(numbers) == 1 and min(numbers) >= newest, "one list, and never an older one"
            newest = max(numbers)
            for text in (used[-1].trust, (folder / "trust.pem").read_text()):
                assert not gone or "certificate revoked" in house.cluster.refusal(text, removed)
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
    """Does `work` again and again, each time stopped one step later, until it comes to its end."""
    saved = home.with_name("saved")
    real = {name: getattr(os, name) for name in ("replace", "link", "fsync")}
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


def _jumped(house: House):
    """The two machines after a jump, each with an earlier pair; returns a time of each pair."""
    house.pair(NODE)
    _works(house)
    back = house.clock.now + DAY
    house.clock.advance(800 * DAY)
    _works(house)
    return back, house.clock.now + 30 * DAY  # the earlier pair has ended


def _removed(house: House) -> tuple[int, str]:
    """Another node's certificate that the authority revokes: its number and the new trust."""
    leaf = ClusterAuthority.sign_node(OTHER, REQUEST(NEW_KEY()))
    return _serial(leaf), ClusterAuthority.revoke_node(OTHER)


@pytest.mark.parametrize("side", ["primary", "node"])
def test_a_stop_inside_a_new_list_and_a_clock_that_returns_bring_no_list_back(
    house, monkeypatch, side
):
    """Whatever step was the last one, both times of the clock have the same list."""
    back, late = _jumped(house)
    node = house.nodes[NODE].folder
    folder = ClusterTls.directory() if side == "primary" else node
    first, trust = _removed(house)
    ClusterGenerations.publish(node, trust)
    earlier = shutil.copytree(folder, folder.with_name("earlier"), symlinks=True)
    second, trust = _removed(house)
    shutil.rmtree(folder)
    earlier.rename(folder)
    seen = []

    def both_times() -> None:
        used = []
        for when in (back, late, back):
            house.clock.set(when)
            used.append(_used(folder))
            assert first in used[-1].revoked
            other = _used(node if side == "primary" else ClusterTls.directory()).own
            assert house.cluster.refusal(used[-1].trust, other) == "", "the pair works"
        assert used[0].own != used[1].own, "each time has its own pair"
        assert len({each.number for each in used}) == 1, "a list that was in use went back"
        assert len({second in each.revoked for each in used}) == 1
        seen.append(second in used[0].revoked)

    def check() -> None:
        both_times()
        ClusterGenerations.recover(folder)  # the clock has returned
        both_times()
        assert seen[-1] == seen[-2], "the look after the return changes no list"
        house.clock.set(late)

    _stop_at_each_step(
        monkeypatch, folder, lambda: ClusterGenerations.publish(folder, trust), check
    )
    assert seen[-1] and not seen[0]


def test_a_stop_while_the_primary_is_replaced_never_selects_a_revoked_pair(house, monkeypatch):
    """Somebody may have copied the key, so it does not come back with the clock either."""
    back, late = _jumped(house)
    folder = ClusterTls.directory()

    def check() -> None:
        used = []
        for when in (back, late):
            house.clock.set(when)
            used.append(_used(folder))
        newest = max(used, key=lambda each: each.number)
        assert all(_serial(each.own) not in newest.revoked for each in used)

    _stop_at_each_step(monkeypatch, folder, NodeCertificate.replace_primary, check)


def test_a_pair_that_the_list_in_use_revokes_is_not_used(house):
    """Its node was removed, and only the list came; there is no other pair."""
    house.pair(NODE)
    folder = house.nodes[NODE].folder
    context = ClusterTls.node_server_context(folder)
    ClusterGenerations.publish(folder, ClusterAuthority.revoke_node(NODE))
    with pytest.raises(ClusterTlsError, match="revoked"):
        ClusterTls.node_server_context(folder)
    answers = _handshake(ClusterTls.primary_client_context(), context, NODE)
    assert "internal error" in answers, "the port that is open already"


def test_a_pair_that_the_list_in_use_revokes_is_not_used_with_flat_files(
    house, monkeypatch, tmp_path
):
    """The list also controls selection when the pair has no generation marker."""
    house.pair(NODE)
    pair = (house.nodes[NODE].folder / NODE_FILE).read_bytes()
    monkeypatch.setattr("dreamference.node.cluster_generations.LINKS", False)
    ClusterGenerations.publish(tmp_path, house.trust(), NODE_FILE, pair)
    assert ClusterTls.used(tmp_path, NODE_FILE)[0] == tmp_path / NODE_FILE

    ClusterGenerations.publish(tmp_path, ClusterAuthority.revoke_node(NODE))
    with pytest.raises(ClusterTlsError, match="revoked"):
        ClusterTls.used(tmp_path, NODE_FILE)


def test_flat_files_are_judged_with_the_standard_library_alone(house, monkeypatch, tmp_path):
    """The model gate's container has this module and Python, and no other library."""
    house.pair(NODE)
    house.pair(OTHER)
    pair = (house.nodes[NODE].folder / NODE_FILE).read_bytes()
    monkeypatch.setattr("dreamference.node.cluster_generations.LINKS", False)
    ClusterGenerations.publish(tmp_path, ClusterAuthority.revoke_node(OTHER), NODE_FILE, pair)
    with monkeypatch.context() as bare:
        bare.setitem(sys.modules, "cryptography", None)
        assert ClusterTls.used(tmp_path, NODE_FILE)[0] == tmp_path / NODE_FILE

    ClusterGenerations.publish(tmp_path, ClusterAuthority.revoke_node(NODE))
    monkeypatch.setitem(sys.modules, "cryptography", None)
    with pytest.raises(ClusterTlsError, match="revoked"):
        ClusterTls.used(tmp_path, NODE_FILE)


@pytest.mark.parametrize("listed", ["", CRL_BEGIN + "\nnot a list\n"], ids=["none", "damaged"])
def test_flat_files_without_a_readable_list_are_selected_as_before(house, tmp_path, listed):
    house.pair(NODE)
    (tmp_path / NODE_FILE).write_bytes((house.nodes[NODE].folder / NODE_FILE).read_bytes())
    authority = house.trust().partition(CRL_BEGIN)[0]
    (tmp_path / TRUST_FILE).write_text(authority + listed, "ascii")
    assert ClusterTls.used(tmp_path, NODE_FILE)[0] == tmp_path / NODE_FILE


def test_a_list_whose_end_is_cut_off_is_left_to_openssl(house, tmp_path):
    """It is as unreadable as a damaged one, also when its rows are all there."""
    house.pair(NODE)
    (tmp_path / NODE_FILE).write_bytes((house.nodes[NODE].folder / NODE_FILE).read_bytes())
    text, end, _ = ClusterAuthority.revoke_node(NODE).partition("-----END X509 CRL-----")
    (tmp_path / TRUST_FILE).write_text(text, "ascii")
    assert ClusterTls.used(tmp_path, NODE_FILE)[0] == tmp_path / NODE_FILE
    (tmp_path / TRUST_FILE).write_text(text + end + "\n", "ascii")
    with pytest.raises(ClusterTlsError, match="revoked"):
        ClusterTls.used(tmp_path, NODE_FILE)


def _handshake(client: ssl.SSLContext, server: ssl.SSLContext, node_id: str) -> str:
    """A real handshake at the time of this machine; empty when both sides accept."""
    up, down = ssl.MemoryBIO(), ssl.MemoryBIO()
    ends = [
        client.wrap_bio(down, up, server_hostname=ClusterTls.node_name(node_id)),
        server.wrap_bio(up, down, server_side=True),
    ]
    said = []
    for end in ends * 4:
        try:
            end.do_handshake()
        except ssl.SSLWantReadError:
            continue
        except ssl.SSLError as error:
            said.append(str(error).lower())
    return "\n".join(said)


def test_a_pair_of_the_time_before_is_accepted_with_the_list_of_now(house):
    """The two machines of today come back from a jump in which the authority's text changed."""
    now = datetime.now(UTC).replace(microsecond=0)
    house.clock.set(now)
    with house.cluster.earlier_helper(LIFE, "'3650 days'"):
        house.pair(NODE)
        house.pair(OTHER)
        _works(house)
    before = house.trust()
    for _ in range(2):
        house.clock.advance(1350 * DAY)
        _works(house)
    house.remove(OTHER)
    _works(house)
    assert before.partition("-----BEGIN X509")[0] not in house.trust()
    house.clock.set(now)
    client = ClusterTls.primary_client_context()
    ports = [ClusterTls.node_server_context(house.nodes[each].folder) for each in (NODE, OTHER)]
    assert _handshake(client, ports[0], NODE) == ""
    assert "certificate revoked" in _handshake(client, ports[1], OTHER)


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
