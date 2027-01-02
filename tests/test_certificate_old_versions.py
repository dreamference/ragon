"""One half of an update: root's helper and this program are never replaced in the same moment.

The other half is the text of release 0.9.12 in `fixtures/certificates-v0.9.12`: its helper as it
writes it, and the two modules that call it. The machines and their clock are those of
`test_certificate_clock_cluster`.
"""

import sys
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from types import ModuleType

import pytest
from certificate_clock import certificate_clock as certificate_clock

from dreamference.node.cluster_authority import ClusterAuthority
from dreamference.node.node_certificate import NodeCertificate
from dreamference.vllm_server.host_root_helper import STATE_DIR
from tests.test_certificate_authority_life import DAY
from tests.test_certificate_authority_life import cluster as cluster
from tests.test_certificate_clock_cluster import House
from tests.test_certificate_clock_cluster import authority as authority
from tests.test_certificate_clock_cluster import house as house
from tests.test_cluster_certificates import NODE, OTHER, REAL_ASK
from tests.test_cluster_certificates import nodes as nodes
from tests.test_cluster_certificates import pairing_key as pairing_key
from tests.test_cluster_certificates import primary as primary

RELEASE = Path(__file__).parent / "fixtures/certificates-v0.9.12"


def _last_helper(house: House) -> None:
    """Root has the helper of the last release still, or again."""
    made = house.cluster.made
    text = (RELEASE / "ragon-node-root.txt").read_text()
    assert STATE_DIR in text
    text = text.replace(STATE_DIR, str(made.state))
    shim = made.script.parent / "shim"
    made.script.write_text(house.clock.helper_copy(text.replace("\nPATH=", f"\nPATH={shim}:", 1)))


def _module(name: str, **instead: type) -> ModuleType:
    made = ModuleType(f"release_{name}")
    source = (RELEASE / f"{name}.py.txt").read_text()
    sys.modules[made.__name__] = made
    exec(compile(source, f"{name}.py.txt", "exec"), made.__dict__)
    made.__dict__.update(instead)
    return made


@contextmanager
def _last_program() -> Iterator[None]:
    """Every caller here uses the two classes of the last release."""
    asks = _module("cluster_authority").ClusterAuthority
    asks.helper, asks._ask = ClusterAuthority.helper, REAL_ASK
    certificates = _module("node_certificate", ClusterAuthority=asks, RETRY_AFTER_PAIRING_S=())
    swapped = {ClusterAuthority: asks, NodeCertificate: certificates.NodeCertificate}
    ours = [
        module
        for name, module in list(sys.modules.items())
        if name.startswith("dreamference.") and module
    ]
    with pytest.MonkeyPatch.context() as patch:
        for new, old in swapped.items():
            for module in (each for each in ours if vars(each).get(new.__name__) is new):
                patch.setattr(module, new.__name__, old)
        yield


def _a_life(house: House) -> None:
    """Pairs, renews, removes and adds again, all by what runs on its own."""
    house.pair(NODE)
    house.pair(OTHER)
    first = house.kept(OTHER)[0]
    assert house.daily_run().code == 0
    house.clock.advance(800 * DAY)
    assert house.daily_run().code == 0
    assert house.refusal(NODE) == "" and house.refusal(OTHER) == ""
    gone = house.kept(OTHER)[0]
    assert gone != first
    house.remove(OTHER)
    assert "certificate revoked" in house.cluster.refusal(house.trust(), gone)
    house.clock.advance(DAY)
    assert house.daily_run().code == 0
    assert "certificate revoked" in house.cluster.refusal(house.kept(NODE)[1], gone)
    house.pair(OTHER)
    assert house.refusal(OTHER) == ""


def test_the_last_releases_helper_beside_this_program(house):
    _last_helper(house)
    _a_life(house)
    house.clock.advance(900 * DAY)
    with house.door() as shown:
        assert house.cluster.refusal(house.trust(), shown) == ""
    assert house.daily_run().code == 0
    assert house.refusal(NODE) == "" and house.refusal(OTHER) == ""


def test_this_helper_beside_the_last_releases_program_and_then_its_update(house):
    with _last_program():
        _a_life(house)
    held = house.files()
    house.clock.advance(DAY)
    run = house.daily_run()
    assert (run.code, run.err) == (0, "")
    assert house.files() == held, "nothing was due"
    house.clock.advance(900 * DAY)
    assert house.daily_run().code == 0
    assert house.refusal(NODE) == "" and house.refusal(OTHER) == ""
