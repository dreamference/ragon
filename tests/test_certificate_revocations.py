"""The revocation list past its end, and what stays refused (CT-21).

First the root helper's part, then what the primary does with it. The machines and their clock are
those of `test_certificate_clock_cluster`.
"""

import subprocess
from datetime import timedelta

import pytest
from certificate_clock import certificate_clock as certificate_clock
from cryptography import x509

from dreamference.node.cluster_authority import ClusterAuthority, ClusterAuthorityError
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_certificate_receiver import NodeCertificateReceiver
from dreamference.node.node_pairing import NodePairing
from tests.test_certificate_authority_life import DAY, Cluster
from tests.test_certificate_authority_life import cluster as cluster
from tests.test_certificate_clock_cluster import House
from tests.test_certificate_clock_cluster import authority as authority
from tests.test_certificate_clock_cluster import house as house
from tests.test_cluster_certificates import NODE, OTHER
from tests.test_cluster_certificates import nodes as nodes
from tests.test_cluster_certificates import pairing_key as pairing_key
from tests.test_cluster_certificates import primary as primary
from tests.test_cluster_certificates import pytestmark as pytestmark
from tests.test_cluster_door import until

LIST_LIFE = "'36500 days'"
NEW_KEY = NodeCertificateReceiver.new_key
REQUEST = NodeCertificateReceiver.request_for


def _list(trust: str) -> tuple[int, set[int], x509.CertificateRevocationList]:
    made = NodeCertificateReceiver.parse_trust(trust)[1]
    return NodeCertificateReceiver.list_number(made), {row.serial_number for row in made}, made


def _serial(leaf: str) -> int:
    return x509.load_pem_x509_certificate(leaf.encode()).serial_number


def _restore_elsewhere(cluster: Cluster) -> str:
    """Backs the authority up and puts it on a new machine, as a restore does."""
    opener = cluster.folder / "opener"
    opener.write_bytes(NEW_KEY())
    command = ["openssl", "req", "-x509", "-key", str(opener), "-subj", "/CN=backup"]
    made = subprocess.run(command, capture_output=True, text=True, check=True).stdout
    ClusterAuthority.backup_key(made)
    sealed = ClusterAuthority.export()
    cluster.move("restored")
    ClusterAuthority.ensure()  # its own, that no node knows; root marked it as copied
    (cluster.made.ca / "ca.copied").touch()
    return ClusterAuthority.restore(opener.read_text(), sealed)


def test_past_the_old_lists_end_a_member_connects_and_a_removed_one_is_refused(cluster):
    member = cluster.sign(NEW_KEY())
    removed = ClusterAuthority.sign_node(OTHER, REQUEST(NEW_KEY()))
    with cluster.earlier_helper(LIST_LIFE, "'400 days'"):
        old = ClusterAuthority.revoke_node(OTHER)

    cluster.clock.advance(401 * DAY)  # the machine was off
    assert "CRL has expired" in cluster.refusal(old, member)
    new = ClusterAuthority.ensure()
    assert cluster.refusal(new, member) == ""
    assert "certificate revoked" in cluster.refusal(new, removed)
    assert _list(new)[0] > _list(old)[0]
    assert ClusterAuthority.ensure() == new, "a list that is good is not made again"


def test_the_list_is_made_again_before_its_end_and_keeps_every_revocation(cluster):
    """Nobody was removed since. The row stays long after the certificate itself has ended."""
    removed = ClusterAuthority.sign_node(OTHER, REQUEST(NEW_KEY()))
    old = ClusterAuthority.revoke_node(OTHER)
    number, serials, made = _list(old)
    assert serials == {_serial(removed)}
    cluster.clock.set(made.next_update_utc - 1001 * DAY)
    assert _list(ClusterAuthority.ensure())[0] == number
    for left in (999 * DAY, -100 * DAY):
        cluster.clock.set(made.next_update_utc - left)
        new = ClusterAuthority.ensure()
        before, (number, serials, made) = number, _list(new)
        assert number > before and serials == {_serial(removed)}
        assert made.next_update_utc > cluster.clock.now + 1000 * DAY
        assert cluster.refusal(new, cluster.sign(NEW_KEY())) == ""


def test_the_mark_of_a_copied_authority_goes_aside_with_it(cluster):
    _restore_elsewhere(cluster)
    assert [path.parent.parent for path in cluster.made.ca.rglob("ca.copied")] == [cluster.made.ca]


def test_nothing_is_signed_while_a_revoked_certificate_is_missing(cluster):
    """Its key can then not be told from a new one."""
    ClusterAuthority.sign_node(NODE, REQUEST(NEW_KEY()))
    (issued,) = (cluster.made.ca / "issued").iterdir()
    ClusterAuthority.revoke_node(NODE)
    issued.unlink()
    with pytest.raises(ClusterAuthorityError, match="missing"):
        cluster.sign(NEW_KEY())


def test_a_serial_that_is_not_one_never_becomes_a_file_name(cluster):
    ClusterAuthority.sign_node(NODE, REQUEST(NEW_KEY()))
    ClusterAuthority.revoke_node(NODE)
    ca = cluster.made.ca
    (issued,) = (ca / "issued").iterdir()
    issued.rename(ca / "outside.pem")
    index = ca / "index.txt"
    index.write_text(index.read_text().replace(issued.stem, "../outside"))
    with pytest.raises(ClusterAuthorityError, match="index is damaged"):
        cluster.sign(NEW_KEY())


@pytest.mark.parametrize("where", ["here", "renewed", "restored"])
def test_a_revoked_key_gets_no_new_certificate(cluster, where):
    """Whatever name it asks for, and in whatever form it is written."""
    node, primary = NEW_KEY(), NEW_KEY()
    ClusterAuthority.sign_node(NODE, REQUEST(node))
    ClusterAuthority.sign_primary(["ragon.local"], REQUEST(primary))
    ClusterAuthority.revoke_node(NODE)
    trust = ClusterAuthority.revoke_primary()
    if where == "renewed":
        cluster.clock.advance(timedelta(days=29 * 365))
        assert ClusterAuthority.ensure() != trust
    if where == "restored":
        restored = _restore_elsewhere(cluster)
        assert _list(restored)[0] > _list(trust)[0] and _list(restored)[1] == _list(trust)[1]

    for key in (node, primary):
        (cluster.folder / "key").write_bytes(key)
        short = cluster.folder / "short"
        files = ["-in", str(cluster.folder / "key"), "-out", str(short)]
        command = ["openssl", "ec", *files, "-conv_form", "compressed"]
        subprocess.run(command, capture_output=True, check=True)
        compressed = subprocess.run(
            ["openssl", "req", "-new", "-key", str(short), "-subj", "/CN=x"],
            capture_output=True,
            text=True,
            check=True,
        ).stdout
        for request in (REQUEST(key), compressed):
            with pytest.raises(ClusterAuthorityError, match="revoked"):
                ClusterAuthority.sign_node(NODE, request)
            with pytest.raises(ClusterAuthorityError, match="revoked"):
                ClusterAuthority.sign_primary(["ragon.local"], request)
    # A member that was removed may be added again: it makes a new key.
    assert cluster.refusal(ClusterAuthority.ensure(), cluster.sign(NEW_KEY())) == ""


def test_the_number_never_falls_when_the_clock_does(cluster):
    numbers = [_list(ClusterAuthority.ensure())[0]]
    for days in (40000, -40000, -365, 365):
        cluster.clock.advance(days * DAY)
        numbers.append(_list(ClusterAuthority.ensure())[0])
        cluster.sign(NEW_KEY())
        numbers.append(_list(ClusterAuthority.revoke_node(NODE))[0])
    assert numbers == sorted(numbers) and numbers[-1] > numbers[0]


def test_a_node_that_was_off_gets_the_new_list_at_its_first_contact(house):
    """Its certificate is good for long, so nothing but the list is due."""
    house.pair(NODE)
    house.pair(OTHER)
    removed, _ = house.kept(OTHER)
    house.nodes["offline"].update((NODE, OTHER))
    house.remove(OTHER)
    assert house.daily_run().code == 1, "one node has not got the latest revocations"
    assert house.cluster.refusal(house.kept(NODE)[1], removed) == ""
    with house.door():
        house.nodes["offline"].clear()
        assert until(
            lambda: "certificate revoked" in house.cluster.refusal(house.kept(NODE)[1], removed)
        )
    assert house.refusal(NODE) == ""


def test_a_renewed_list_and_a_renewed_authority_reach_every_node(house):
    """Long before the old ones end, by the daily run."""
    house.pair(NODE)
    house.pair(OTHER)
    house.nodes["offline"].add(OTHER)
    old = house.trust()
    house.clock.advance(timedelta(days=29 * 365))
    house.daily_run()
    new = house.trust()
    assert _list(new)[0] >= _list(old)[0] and new != old
    assert house.kept(NODE)[1] == new and house.refusal(NODE) == ""
    with house.door():
        house.nodes["offline"].clear()
        assert until(lambda: house.kept(OTHER)[1] == new and house.refusal(OTHER) == "")


def test_a_renewed_authority_reaches_a_node_at_its_first_contact(house):
    """The revocation list ends later here, so its number says nothing."""
    house.pair(NODE)
    house.pair(OTHER)
    house.clock.advance(timedelta(days=5 * 365))
    house.remove(OTHER)
    house.clock.advance(timedelta(days=25 * 365 - 1000))
    assert house.daily_run().code == 0
    old = house.trust()
    house.clock.advance(timedelta(days=20))
    with house.door():
        assert until(lambda: house.kept(NODE)[1] == house.trust() != old)
    assert _list(house.trust())[0] == _list(old)[0]
    assert house.refusal(NODE) == ""


def _lose_the_answer(house: House, monkeypatch) -> None:
    """Has the next certificate for NODE signed, but not delivered."""
    reach = NodePairing.run

    def run(record, request, **named):
        if request == "certificate-install":
            house.nodes["offline"].add(NODE)
        return reach(record, request, **named)

    with monkeypatch.context() as patch:
        patch.setattr(NodePairing, "run", run)
        [record] = [row for row in NodePairing.paired() if row["node"] == NODE]
        session_problem = NodeCertificate.ensure(record)
    assert "no route" in session_problem


def test_a_node_added_again_makes_a_new_key_when_its_waiting_one_was_revoked(house, monkeypatch):
    """Signed, not delivered, removed while it was off: its request is refused for ever."""
    house.pair(NODE)
    old = house.kept(NODE)[0]
    house.clock.advance(800 * DAY)
    _lose_the_answer(house, monkeypatch)
    house.remove(NODE)
    house.nodes["offline"].clear()
    house.pair(NODE)
    assert house.refusal(NODE) == ""
    assert house.kept(NODE)[0] != old
    assert house.daily_run().code == 0


def test_a_removed_node_that_was_not_added_again_gets_nothing(house, monkeypatch):
    house.pair(NODE)
    house.clock.advance(800 * DAY)
    _lose_the_answer(house, monkeypatch)
    house.remove(NODE)
    house.nodes["offline"].clear()
    held = house.kept(NODE)
    issued = sorted((house.cluster.made.ca / "issued").iterdir())
    house.daily_run()
    with house.door():
        house.daily_run()
    assert house.kept(NODE) == held
    primary_only = {path.name for path in (house.cluster.made.ca / "issued").iterdir()}
    assert len(primary_only) <= len(issued) + 1, "at most the primary's own"
