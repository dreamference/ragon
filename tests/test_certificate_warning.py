"""What the operator is told about a cluster authority that Ragon may not issue again.

Root marked its key as copied. So it ends, and until then the helper warns on each call. The
machines and their clock are those of `test_certificate_clock_cluster`.
"""

import pytest
from certificate_clock import certificate_clock as certificate_clock
from cryptography import x509

from dreamference.cli.dreamference_cli_controller import main
from dreamference.node.cluster_authority import ClusterAuthority
from dreamference.node.cluster_certificate_timer import ClusterCertificateTimer
from dreamference.node.node_certificate import NodeCertificate
from tests.test_certificate_authority_life import DAY
from tests.test_certificate_authority_life import cluster as cluster
from tests.test_certificate_clock_cluster import House
from tests.test_certificate_clock_cluster import authority as authority
from tests.test_certificate_clock_cluster import house as house
from tests.test_cluster_certificates import NODE
from tests.test_cluster_certificates import nodes as nodes
from tests.test_cluster_certificates import pairing_key as pairing_key
from tests.test_cluster_certificates import primary as primary
from tests.test_cluster_door import until

ENDS = "the authority ends soon and is not issued again"


@pytest.fixture
def marked(house) -> House:
    """Its authority is marked and ends in 500 days; the link to its node works."""
    house.pair(NODE)
    (house.cluster.made.ca / "ca.copied").touch()
    end = x509.load_pem_x509_certificate(house.trust().encode()).not_valid_after_utc
    house.clock.set(end - 500 * DAY)
    return house


def _asked(house: House) -> str:
    house.capsys.readouterr()
    with pytest.raises(SystemExit) as ended:
        main(["node", "certificates"])
    assert not ended.value.code
    return house.capsys.readouterr().out


def test_the_helpers_warning_reaches_the_timers_log_once_a_day_and_admin_always(marked):
    for _ in range(2):
        run = marked.daily_run()
        assert run.code == 0, "it is not a failure: everything works"
        assert run.err.count(ENDS) == 1
        assert marked.daily_run().err == "", "once a day at most"
        assert ENDS in _asked(marked) and ENDS in _asked(marked)
        marked.clock.advance(DAY)


def test_the_warning_ends_with_its_reason(marked):
    assert ENDS in marked.daily_run().err
    assert ENDS in _asked(marked)
    (marked.cluster.made.ca / "ca.copied").unlink()
    marked.clock.advance(DAY)
    assert marked.daily_run().err == ""
    assert ENDS not in _asked(marked)


def test_a_certificate_that_ends_with_its_authority_is_not_signed_again_on_every_run(
    marked, monkeypatch
):
    """Within the last 60 days no new one would last longer."""
    marked.clock.advance(460 * DAY)
    assert marked.daily_run().code == 0
    assert marked.refusal(NODE) == ""
    held = marked.files()
    for _ in range(3):
        marked.clock.advance(DAY)
        assert marked.daily_run().code == 0
    assert marked.files() == held
    looked, contact = [], NodeCertificate.first_contact
    monkeypatch.setattr(NodeCertificate, "first_contact", lambda: looked.append(contact()))
    with marked.door():
        assert until(lambda: looked), "after the door's own look"
    assert marked.files() == held


def test_a_warning_belongs_to_the_operation_that_got_it(marked, monkeypatch):
    """Another one, without a warning, ends between this one's answer and its note."""
    marked.daily_run()
    marked.clock.advance(DAY)
    ask = ClusterAuthority.ensure

    def then_another():
        said = ask()
        (marked.cluster.made.ca / "ca.copied").unlink()
        ask()
        return said

    monkeypatch.setattr(ClusterAuthority, "ensure", then_another)
    NodeCertificate.ensure_primary()
    assert ENDS in ClusterCertificateTimer.warning()
