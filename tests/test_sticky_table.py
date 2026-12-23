"""Tests for the group endpoint's sticky table."""

from dreamference.node.group_endpoint.sticky_table import StickyTable


class Clock:
    """A fake seconds source."""

    def __init__(self) -> None:
        self.now = 1000.0

    def __call__(self) -> float:
        return self.now


def make(**kwargs: float) -> tuple[StickyTable, Clock]:
    clock = Clock()
    return StickyTable(clock=clock, **kwargs), clock


def test_put_get_and_user_scoping() -> None:
    table, _ = make()
    table.put("user-a", "k1", "node-a")
    assert table.get("user-a", "k1") == "node-a"
    assert table.get("user-b", "k1") is None
    assert len(table) == 1


def test_idle_expiry_and_refresh_on_get() -> None:
    table, clock = make(idle_expiry_s=10.0)
    table.put("u", "k", "node-a")
    clock.now += 9
    assert table.get("u", "k") == "node-a"
    clock.now += 9
    assert table.get("u", "k") == "node-a"
    clock.now += 10
    assert table.get("u", "k") is None
    assert len(table) == 0


def test_lru_eviction_past_cap() -> None:
    table, _ = make(max_entries=2)
    table.put("u", "a", "node-a")
    table.put("u", "b", "node-a")
    table.get("u", "a")
    table.put("u", "c", "node-a")
    assert table.get("u", "b") is None
    assert table.get("u", "a") == "node-a"
    assert len(table) == 2


def test_drop_and_drop_node() -> None:
    table, _ = make()
    table.put("u", "a", "node-a")
    table.put("u", "b", "node-b")
    table.put("v", "c", "node-a")
    table.drop("u", "b")
    table.drop("u", "missing")
    assert table.get("u", "b") is None
    assert table.drop_node("node-a") == 2
    assert table.drop_node("node-a") == 0
    assert len(table) == 0


def test_keys_of_lists_oldest_first() -> None:
    table, clock = make()
    table.put("u", "a", "node-a")
    clock.now += 1
    table.put("u", "b", "node-b")
    table.put("v", "z", "node-a")
    assert table.keys_of("u") == [("a", "node-a", 1000.0), ("b", "node-b", 1001.0)]


def test_backwards_clock_still_expires() -> None:
    table, clock = make(idle_expiry_s=10.0)
    clock.now = 1000.0
    table.put("u", "a", "node-a")
    clock.now = 500.0
    table.put("u", "b", "node-a")
    clock.now = 1011.0
    assert table.keys_of("u") == []


def test_nan_clock_does_not_raise() -> None:
    table, clock = make()
    clock.now = float("nan")
    table.put("u", "a", "node-a")
    table.put("u", "b", "node-a")
    assert table.get("u", "a") == "node-a"


def test_response_ids_map_expire_and_cap() -> None:
    table, clock = make(response_ttl_s=10.0, max_entries=2)
    table.remember_response("u", "r1", "k1")
    assert table.key_for_response("u", "r1") == "k1"
    assert table.key_for_response("v", "r1") is None
    table.remember_response("u", "r2", "k2")
    table.remember_response("u", "r3", "k3")
    assert table.key_for_response("u", "r1") is None
    clock.now += 10
    assert table.key_for_response("u", "r3") is None
    table.remember_response("u", "r4", "k4")
    assert table.key_for_response("u", "r2") is None
