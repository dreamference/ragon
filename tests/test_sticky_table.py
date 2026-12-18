"""Tests for dreamference.node.group_endpoint.sticky_table.StickyTable."""

import math

from dreamference.node.group_endpoint.sticky_table import StickyTable


class FakeClock:
    """A manually advanced clock source."""

    def __init__(self, start: float = 0.0) -> None:
        self.now = start

    def __call__(self) -> float:
        return self.now


def make(**kw) -> tuple[StickyTable, FakeClock]:
    clock = kw.pop("clock", FakeClock())
    table = StickyTable(clock=clock, **kw)
    return table, clock


def test_put_get_and_missing() -> None:
    table, _ = make()
    assert table.get("u", "k") is None
    table.put("u", "k", "node-a")
    assert table.get("u", "k") == "node-a"
    assert len(table) == 1


def test_get_refreshes_idle_clock() -> None:
    table, clock = make(idle_expiry_s=100.0)
    table.put("u", "k", "node-a")
    clock.now = 60.0
    assert table.get("u", "k") == "node-a"
    clock.now = 160.0
    assert table.get("u", "k") is None
    assert len(table) == 0


def test_idle_expiry_is_lazily_enforced() -> None:
    table, clock = make(idle_expiry_s=100.0)
    table.put("u", "k", "node-a")
    clock.now = 200.0
    assert len(table) == 0
    assert table.get("u", "k") is None


def test_user_scoping() -> None:
    table, _ = make()
    table.put("u1", "k", "node-a")
    assert table.get("u2", "k") is None
    assert table.keys_of("u2") == []


def test_lru_eviction_past_cap() -> None:
    table, _ = make(max_entries=2)
    table.put("u", "a", "node-a")
    table.put("u", "b", "node-a")
    assert table.get("u", "a") == "node-a"
    table.put("u", "c", "node-a")
    assert len(table) == 2
    assert table.get("u", "b") is None
    assert table.get("u", "a") == "node-a"
    assert table.get("u", "c") == "node-a"


def test_put_updates_existing_without_growing() -> None:
    table, _ = make(max_entries=1)
    table.put("u", "k", "node-a")
    table.put("u", "k", "node-a")
    assert len(table) == 1


def test_drop_and_drop_node() -> None:
    table, _ = make()
    table.put("u1", "k1", "node-a")
    table.put("u1", "k2", "node-a")
    table.put("u2", "k3", "example.invalid")
    table.drop("u1", "k1")
    table.drop("u1", "gone")
    assert table.get("u1", "k1") is None
    assert table.drop_node("node-a") == 1
    assert len(table) == 1


def test_keys_of_lists_only_that_user_oldest_first() -> None:
    table, clock = make()
    table.put("u1", "k1", "node-a")
    clock.now = 5.0
    table.put("u1", "k2", "node-a")
    clock.now = 9.0
    table.put("u2", "k3", "node-a")
    assert table.keys_of("u1") == [("k1", "node-a", 0.0), ("k2", "node-a", 5.0)]


def test_remember_response_and_ttl() -> None:
    table, clock = make(response_ttl_s=100.0)
    table.remember_response("u", "r1", "k1")
    assert table.key_for_response("u", "r1") == "k1"
    clock.now = 100.0
    assert table.key_for_response("u", "r1") is None
    assert table.key_for_response("u", "missing") is None
    assert table.key_for_response("other", "r1") is None


def test_response_map_bounded_by_cap() -> None:
    table, _ = make(max_entries=2)
    table.remember_response("u", "r1", "k1")
    table.remember_response("u", "r2", "k2")
    table.remember_response("u", "r3", "k3")
    assert table.key_for_response("u", "r1") is None
    assert table.key_for_response("u", "r3") == "k3"


def test_backwards_clock_falls_back_to_full_scan() -> None:
    clock = FakeClock(0.0)
    table, _ = make(clock=clock, idle_expiry_s=100.0)
    table.put("u", "old", "node-a")
    clock.now = 50.0
    table.put("u", "new", "node-a")
    clock.now = 140.0
    assert len(table) == 1
    assert table.get("u", "old") is None
    assert table.get("u", "new") == "node-a"


def test_nan_timestamp_disables_fast_path() -> None:
    clock = FakeClock(math.nan)
    table, _ = make(clock=clock)
    table.put("u", "k", "node-a")
    assert table.get("u", "k") == "node-a"
    assert len(table) == 1
