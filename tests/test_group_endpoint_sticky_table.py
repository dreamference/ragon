"""Tests for the group endpoint's sticky table (SINGLE_ENDPOINT S0.3)."""

from dreamference.node.group_endpoint.sticky_table import StickyTable


class Clock:
    """A settable clock."""

    def __init__(self) -> None:
        self.now = 1000.0

    def __call__(self) -> float:
        return self.now


def test_hit_miss_and_move() -> None:
    table = StickyTable(clock=Clock())
    assert table.get("u", "k") is None
    table.put("u", "k", "n1")
    assert table.get("u", "k") == "n1"
    table.put("u", "k", "n2")
    assert table.get("u", "k") == "n2"
    assert len(table) == 1


def test_idle_expiry_two_hours_and_use_refreshes() -> None:
    clock = Clock()
    table = StickyTable(clock=clock)
    table.put("u", "a", "n1")
    table.put("u", "b", "n1")
    clock.now += 7199
    assert table.get("u", "a") == "n1"
    clock.now += 2
    assert table.get("u", "a") == "n1"
    assert table.get("u", "b") is None
    clock.now += 7200
    assert len(table) == 0


def test_cap_evicts_least_recently_used() -> None:
    table = StickyTable(clock=Clock(), max_entries=3)
    for key in "abc":
        table.put("u", key, "n")
    table.get("u", "a")
    table.put("u", "d", "n")
    assert table.get("u", "b") is None
    assert [table.get("u", k) for k in "acd"] == ["n", "n", "n"]


def test_idle_expiry_after_clock_moves_backwards() -> None:
    clock = Clock()
    table = StickyTable(clock=clock, idle_expiry_s=10)
    table.put("u", "a", "n")
    clock.now = 1001.0
    table.put("u", "b", "n")
    clock.now = 990.0
    assert table.get("u", "a") == "n"
    clock.now = 991.0
    table.put("u", "c", "n")
    assert table.keys_of("u") == [("b", "n", 1001.0), ("a", "n", 990.0), ("c", "n", 991.0)]

    clock.now = 1000.0
    assert table.keys_of("u") == [("b", "n", 1001.0), ("c", "n", 991.0)]


def test_default_cap_is_100000() -> None:
    table = StickyTable(clock=Clock())
    for i in range(100_001):
        table.put("u", str(i), "n")
    assert len(table) == 100_000
    assert table.get("u", "0") is None
    assert table.get("u", "100000") == "n"


def test_users_never_share_an_entry() -> None:
    table = StickyTable(clock=Clock())
    table.put("alice", "k", "n1")
    assert table.get("bob", "k") is None
    table.put("bob", "k", "n2")
    assert table.get("alice", "k") == "n1"
    assert [k for k, _, _ in table.keys_of("bob")] == ["k"]


def test_drop_and_drop_node() -> None:
    table = StickyTable(clock=Clock())
    table.put("u", "a", "n1")
    table.put("u", "b", "n2")
    table.put("v", "c", "n1")
    table.drop("u", "b")
    assert table.drop_node("n1") == 2
    assert len(table) == 0


def test_response_id_map_lives_24_hours_and_is_per_user() -> None:
    clock = Clock()
    table = StickyTable(clock=clock)
    table.remember_response("u", "resp_1", "key1")
    assert table.key_for_response("v", "resp_1") is None
    clock.now += 86399
    assert table.key_for_response("u", "resp_1") == "key1"
    clock.now += 2
    assert table.key_for_response("u", "resp_1") is None
