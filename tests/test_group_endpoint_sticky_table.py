"""Tests for the FrontDoor's session table (DREAMFERENCE_FRONTDOOR §2.4.4)."""

from dreamference.node.group_endpoint.sticky_table import StickyTable


class Clock:
    """A settable clock."""

    def __init__(self) -> None:
        self.now = 1000.0

    def __call__(self) -> float:
        return self.now


def test_hit_miss_and_move() -> None:
    table = StickyTable()
    assert table.get("u", "s") is None
    table.put("u", "s", "a")
    assert table.get("u", "s") == "a"
    table.put("u", "s", "b")
    assert table.get("u", "s") == "b"
    assert len(table) == 1


def test_users_never_share_an_entry() -> None:
    table = StickyTable()
    table.put("u", "s", "a")
    table.put("v", "s", "b")
    assert (table.get("u", "s"), table.get("v", "s")) == ("a", "b")
    assert table.drop("u", "s", "a")
    assert (table.get("u", "s"), table.get("v", "s")) == (None, "b")


def test_an_entry_has_no_age() -> None:
    clock = Clock()
    table = StickyTable(clock=clock)
    table.put("u", "s", "a")
    clock.now += 30 * 24 * 3600
    assert table.get("u", "s") == "a"


def test_a_late_report_of_the_old_home_does_not_drop_the_new_one() -> None:
    table = StickyTable()
    table.put("u", "s", "a")
    table.put("u", "s", "b")
    assert not table.drop("u", "s", "a")
    assert table.get("u", "s") == "b"
    assert not table.drop("u", "unknown", "a")


def test_drop_node_forgets_only_its_sessions() -> None:
    table = StickyTable()
    table.put("u", "s1", "a")
    table.put("u", "s2", "b")
    table.put("v", "s1", "a")
    assert table.drop_node("a") == 2
    assert table.drop_node("a") == 0
    assert (len(table), table.get("u", "s2")) == (1, "b")


def test_response_id_map_lives_24_hours_and_is_per_user() -> None:
    clock = Clock()
    table = StickyTable(clock=clock)
    table.remember_response("u", "resp_1", "key1")
    assert table.key_for_response("v", "resp_1") is None
    clock.now += 86399
    assert table.key_for_response("u", "resp_1") == "key1"
    clock.now += 2
    assert table.key_for_response("u", "resp_1") is None


def test_response_ids_are_capped_oldest_first() -> None:
    clock = Clock()
    table = StickyTable(clock=clock, max_response_ids=2, response_ttl_s=10.0)
    for n in ("1", "2", "3"):
        table.remember_response("u", "r" + n, "k" + n)
    assert table.key_for_response("u", "r1") is None
    assert table.key_for_response("u", "r3") == "k3"
    clock.now += 10
    table.remember_response("u", "r4", "k4")
    assert table.key_for_response("u", "r2") is None
