"""A primary whose clock is wrong (CT-10): nothing is renewed by it, and nobody has to help.

The machines and their clock are those of `test_certificate_clock_cluster`.
"""

import json
from datetime import timedelta

import pytest
from certificate_clock import certificate_clock as certificate_clock

from dreamference.node import cluster_certificate_timer
from dreamference.node.cluster_tls import ClusterTls
from tests.test_certificate_authority_life import DAY
from tests.test_certificate_authority_life import cluster as cluster
from tests.test_certificate_clock_cluster import House
from tests.test_certificate_clock_cluster import authority as authority
from tests.test_certificate_clock_cluster import house as house
from tests.test_cluster_certificates import NODE, OTHER
from tests.test_cluster_certificates import nodes as nodes
from tests.test_cluster_certificates import pairing_key as pairing_key
from tests.test_cluster_certificates import primary as primary
from tests.test_cluster_door import until

YEAR = 365 * DAY
JUMP = 800 * DAY


def _works(house: House) -> None:
    """A scheduled look that has nothing to complain about, and a link that both sides accept."""
    run = house.daily_run()
    assert (run.code, run.err) == (0, "")
    assert house.refusal(NODE) == ""


def _holds(house: House) -> None:
    """A look that renews nothing: it says why, and what worked last works still."""
    run = house.daily_run()
    assert run.code == 1
    [line] = run.err.splitlines()
    assert line.startswith("❌ primary: ") and "clock" in line and "certificate" not in line
    assert house.refusal(NODE) == ""


@pytest.mark.parametrize("before", ["the last look", "the build"])
def test_a_clock_that_is_behind_renews_nothing_and_is_named(house, monkeypatch, before):
    start = house.clock.now
    house.pair(NODE)
    house.pair(OTHER)
    house.nodes["offline"].add(OTHER)
    house.clock.set(start + 766 * DAY)  # all but OTHER get a new one
    _works(house)
    last = start + 1150 * DAY
    house.clock.set(last)
    house.daily_run()
    if before == "the build":
        built = (last - DAY).timestamp()
        monkeypatch.setattr(cluster_certificate_timer, "BUILT", built, raising=False)

    # By this clock OTHER's certificate is good for a few weeks, so it would be due.
    house.clock.set(last - YEAR)
    house.nodes["offline"].clear()
    held = house.files()
    _holds(house)
    assert house.files() == held
    with house.door() as shown:
        assert house.cluster.refusal(house.trust(), shown) == ""
    assert house.files() == held

    house.clock.set(last + DAY)
    _works(house)
    assert house.refusal(OTHER) == "", "renewed as soon as the clock was right"


def test_two_looks_close_together_are_one(house):
    """A start and the daily run beside it do not make a wrong clock the right one."""
    house.clock.advance(YEAR)
    house.pair(NODE)
    house.clock.advance(YEAR)
    _works(house)
    house.clock.advance(-YEAR)
    _holds(house)
    house.clock.advance(timedelta(minutes=10))
    _holds(house)


def test_a_record_that_is_itself_wrong_blocks_one_look_only(house):
    """The clock was ahead, and every certificate was renewed by it; then it was put right."""
    house.pair(NODE)
    house.clock.advance(DAY)
    _works(house)
    before = house.files()
    house.clock.advance(JUMP)
    _works(house)
    ahead = house.files()
    assert all(ahead[path] != before[path] for path in before), "renewal goes on"

    house.clock.advance(DAY - JUMP)
    _holds(house)  # with the pair from before the jump
    for _ in range(2):
        house.clock.advance(DAY)
        _works(house)
    # As good as new: a later renewal is what it always was.
    house.clock.advance(780 * DAY)
    _works(house)


def test_a_node_paired_during_the_jump_gets_another_certificate(house):
    """It has none from before; so the second look makes it one."""
    house.pair(NODE)
    house.clock.advance(JUMP)
    _works(house)
    house.pair(OTHER)
    assert house.refusal(OTHER) == ""
    house.clock.advance(DAY - JUMP)
    _holds(house)
    assert "not yet valid" in house.refusal(OTHER)
    house.clock.advance(DAY)
    _works(house)
    assert house.refusal(OTHER) == ""


def test_the_doors_start_after_a_jump_shows_the_pair_from_before_it(house):
    house.pair(NODE)
    house.clock.advance(JUMP)
    _works(house)
    house.clock.advance(DAY - JUMP)
    with house.door() as shown:
        assert house.cluster.refusal(house.trust(), shown) == ""
        assert until(lambda: house.refusal(NODE) == ""), "and the node is told at once"


def test_a_primary_without_a_working_pair_says_that_it_is_the_clock(house, monkeypatch):
    """The first start of a machine whose clock was never set."""
    built = (house.clock.now + DAY).timestamp()
    monkeypatch.setattr(cluster_certificate_timer, "BUILT", built, raising=False)
    house.pair(NODE)
    assert not (ClusterTls.directory() / "primary.pem").exists()
    run = house.daily_run()
    assert run.code == 1 and "clock" in run.err
    house.clock.advance(2 * DAY)
    assert house.daily_run().code == 0, "the node says here that it is linked now"
    _works(house)


@pytest.mark.parametrize("start_first", [False, True])
def test_two_renewals_during_a_jump_keep_a_working_pair(house, start_first):
    house.pair(NODE)
    before = house.files()
    for _ in range(2):
        previous = house.files()
        house.clock.advance(JUMP)
        _works(house)
        assert all(house.files()[path] != value for path, value in previous.items())
    house.clock.advance(DAY - 2 * JUMP)
    if not start_first:
        _holds(house)
    with house.door() as shown:
        assert house.cluster.refusal(house.trust(), shown) == ""
        assert until(lambda: house.refusal(NODE) == "")
        assert house.files() == before
    house.clock.advance(DAY)
    _works(house)


def test_a_damaged_record_of_the_last_look_is_none(house):
    house.pair(NODE)
    _works(house)
    record = ClusterTls.directory() / "renewal.json"
    for text in ("", "[]", '{"look": "x"}', '{"look": null, "held": {}}', '{"look": 1e300}'):
        record.write_text(text)
        _works(house)
        saved = json.loads(record.read_text())
        assert saved["look"] == house.clock.epoch
        assert saved["held"] is None
