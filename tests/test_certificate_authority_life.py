"""The life of an authority that Ragon makes (CT-1): here the cluster's (C-1), by the root helper.

The helper is a copy of the real one with the real `openssl`; the shared clock moves its `date`.
It is started as the primary's service starts it, through `ClusterAuthority`.
"""

import subprocess
from collections.abc import Iterator
from contextlib import contextmanager
from datetime import UTC, datetime, timedelta
from pathlib import Path
from types import SimpleNamespace

import pytest
from certificate_clock import CertificateClock
from certificate_clock import certificate_clock as certificate_clock
from cryptography import x509

from dreamference.node.cluster_authority import ClusterAuthority, ClusterAuthorityError
from dreamference.node.node_certificate_receiver import NodeCertificateReceiver
from tests.test_cluster_certificates import NODE, REAL_ASK, Authority
from tests.test_cluster_certificates import pytestmark as pytestmark

DAY = timedelta(days=1)
LEAF_LIFE = 825 * DAY
LIFE = "'30 years'"


class Cluster:
    """A primary's authority at the time of the shared clock."""

    def __init__(self, clock: CertificateClock, folder: Path, monkeypatch: pytest.MonkeyPatch):
        self.clock, self.folder, self.monkeypatch = clock, folder, monkeypatch
        environment = clock.helper_env()
        for name in ("TZ", "CERTIFICATE_TEST_CLOCK"):
            monkeypatch.setenv(name, environment[name])
        monkeypatch.setattr(ClusterAuthority, "_ask", REAL_ASK)
        self.move("first")

    def move(self, name: str) -> None:
        """Another machine, with an authority folder of its own."""
        self.made = Authority(self.folder / name, edit=self.clock.helper_copy)
        self.monkeypatch.setattr(ClusterAuthority, "helper", self.made.helper)

    @contextmanager
    def earlier_helper(self, written: str, earlier: str) -> Iterator[None]:
        """The helper with another life in its text, as one of an earlier release."""
        text = self.made.script.read_text()
        self.made.script.write_text(text.replace(written, earlier))
        yield
        self.made.script.write_text(text)

    def sign(self, key: bytes) -> str:
        return ClusterAuthority.sign_node(NODE, NodeCertificateReceiver.request_for(key))

    def refusal(self, trust: str, leaf: str) -> str:
        """What a strict reader with the revocation list says now; empty when it accepts."""
        (self.folder / "trust.pem").write_text(trust)
        (self.folder / "leaf.pem").write_text(leaf)
        command = ["openssl", "verify", "-x509_strict", "-crl_check", "-purpose", "sslserver"]
        files = ["-CAfile", str(self.folder / "trust.pem"), str(self.folder / "leaf.pem")]
        read = subprocess.run(
            [*command, *self.clock.verify_time, *files], capture_output=True, text=True, check=False
        )
        return "" if read.returncode == 0 else read.stdout + read.stderr


@pytest.fixture
def cluster(certificate_clock, tmp_path, monkeypatch) -> Cluster:
    return Cluster(certificate_clock, tmp_path, monkeypatch)


def _read(trust: str) -> SimpleNamespace:
    """The parts that a renewal keeps, and the dates."""
    made = x509.load_pem_x509_certificate(trust.encode())
    kept = (
        made.public_key(),
        made.subject,
        made.issuer,
        {(item.oid, item.critical, item.value) for item in made.extensions},
    )
    return SimpleNamespace(kept=kept, start=made.not_valid_before_utc, end=made.not_valid_after_utc)


def _number(trust: str) -> int:
    return NodeCertificateReceiver.list_number(NodeCertificateReceiver.parse_trust(trust)[1])


def _end(leaf: str) -> datetime:
    return x509.load_pem_x509_certificate(leaf.encode()).not_valid_after_utc


def test_a_new_authority_ends_thirty_years_after_it_was_made(cluster):
    made = _read(ClusterAuthority.ensure())
    assert made.start == cluster.clock.now - DAY
    assert made.end == cluster.clock.now.replace(year=cluster.clock.now.year + 30)


def test_it_is_issued_again_while_it_outlives_all_it_signed(cluster):
    old = ClusterAuthority.ensure()
    end = _read(old).end
    cluster.clock.set(end - 1001 * DAY)
    leaf = cluster.sign(NodeCertificateReceiver.new_key())
    assert ClusterAuthority.ensure() == old

    cluster.clock.set(end - 999 * DAY)
    new = ClusterAuthority.ensure()
    assert new != old and _read(new).kept == _read(old).kept
    assert _read(new).end == cluster.clock.now.replace(year=cluster.clock.now.year + 30)
    assert cluster.refusal(new, leaf) == "", "what it signed before carries on"

    # The old text is refused after its end; the new one works at the same time.
    cluster.clock.set(end + DAY)
    later = cluster.sign(NodeCertificateReceiver.new_key())
    assert "certificate has expired" in cluster.refusal(old, later)
    assert cluster.refusal(ClusterAuthority.ensure(), later) == ""


def test_an_authority_whose_key_was_copied_is_not_issued_again_and_signs_to_its_end(cluster):
    """Root's own mark; the service cannot set it. It also shows a leaf when little is left."""
    trust = ClusterAuthority.ensure()
    end = _read(trust).end
    (cluster.made.ca / "ca.copied").touch()
    for left in (LEAF_LIFE + DAY, 100 * DAY, 2 * DAY):
        cluster.clock.set(end - left)
        leaf = cluster.sign(NodeCertificateReceiver.new_key())
        assert _end(leaf) == min(cluster.clock.now + LEAF_LIFE, end)
        assert cluster.refusal(ClusterAuthority.ensure(), leaf) == ""
    assert _read(ClusterAuthority.ensure()).end == end
    assert "copied" in cluster.made.run("init").stderr

    cluster.clock.set(end + DAY)
    with pytest.raises(ClusterAuthorityError, match="copied"):
        ClusterAuthority.ensure()


def test_a_ten_year_authority_stays_and_then_renews_itself_for_thirty(cluster):
    """Of an earlier release. Its clients compare its text, so nothing changes before it must."""
    cluster.clock.set(datetime(2026, 7, 1, tzinfo=UTC))
    with cluster.earlier_helper(LIFE, "'3650 days'"):
        old = ClusterAuthority.ensure()
    end = _read(old).end
    assert end == cluster.clock.now + 3650 * DAY
    for left in (3649, 2000, 1001):
        cluster.clock.set(end - left * DAY)
        assert _end(cluster.sign(NodeCertificateReceiver.new_key())) <= end
        assert ClusterAuthority.ensure() == old
    cluster.clock.set(end - 999 * DAY)
    new = ClusterAuthority.ensure()
    assert _read(new).kept == _read(old).kept
    assert _read(new).end == cluster.clock.now.replace(year=cluster.clock.now.year + 30)


def test_dates_after_2049_are_read_and_written(cluster):
    """A certificate writes the year with two digits up to 2049 and with four after it."""
    cluster.clock.set(datetime(2049, 12, 31, tzinfo=UTC))
    trust = ClusterAuthority.ensure()
    leaf = cluster.sign(NodeCertificateReceiver.new_key())
    assert _read(trust).end == datetime(2079, 12, 31, tzinfo=UTC)
    assert _end(leaf) == cluster.clock.now + LEAF_LIFE
    cluster.clock.advance(700 * DAY)
    assert ClusterAuthority.ensure() == trust and cluster.refusal(trust, leaf) == ""
    cluster.clock.set(datetime(2079, 1, 1, tzinfo=UTC))
    assert _read(ClusterAuthority.ensure()).end == datetime(2109, 1, 1, tzinfo=UTC)


@pytest.mark.parametrize("wrong", [40 * 365 * DAY, -365 * DAY], ids=["ahead", "behind"])
def test_a_clock_that_jumps_and_comes_back_leaves_a_working_authority(cluster, wrong):
    """An authority that starts in the future would refuse everybody until that day."""
    first = ClusterAuthority.ensure()
    number = _number(first)
    for jump in (wrong, -wrong):
        cluster.clock.advance(jump)
        trust = ClusterAuthority.ensure()
        leaf = cluster.sign(NodeCertificateReceiver.new_key())
        assert cluster.refusal(trust, leaf) == ""
        assert _read(trust).kept == _read(first).kept
        before, number = number, _number(trust)
        assert number >= before
