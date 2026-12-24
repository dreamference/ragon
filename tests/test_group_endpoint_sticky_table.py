"""Tests for the FrontDoor's session table (DREAMFERENCE_FRONTDOOR §2.4.4)."""

from dreamference.node.group_endpoint.placement import Placement
from dreamference.node.group_endpoint.sticky_table import StickyTable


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


def test_a_full_table_loses_the_longest_idle_session_that_has_no_running_request() -> None:
    table = StickyTable(max_entries=3)
    for session in ("s1", "s2", "s3"):
        table.put("u", session, "a")
    table.put("u", "s1", "a")  # used again
    table.touch("u", "s2")  # its request ended just now
    table.put("u", "s4", "a", running={("u", "s3")})
    assert [table.get("u", f"s{n}") for n in (1, 2, 3, 4)] == [None, "a", "a", "a"]
    table.put("u", "s4", "b")  # known already: no other has to leave
    assert (len(table), table.get("u", "s4")) == (3, "b")


def test_a_full_table_of_running_sessions_loses_none() -> None:
    table = StickyTable(max_entries=1)
    table.put("u", "s1", "a")
    table.put("u", "s2", "a", running={("u", "s1")})
    assert len(table) == 2


def test_a_table_over_its_size_goes_back_when_the_requests_finish() -> None:
    table = StickyTable(max_entries=2)
    running = {("u", f"s{number}") for number in range(5)}
    for number in range(5):
        table.put("u", f"s{number}", "a", running=running)
    assert len(table) == 5
    for number in range(5):
        running.discard(("u", f"s{number}"))
        table.touch("u", f"s{number}", running)
    assert len(table) == 2
    assert [table.get("u", f"s{number}") for number in (3, 4)] == ["a", "a"]


def test_placement_brings_the_table_back_to_its_size_after_a_burst() -> None:
    policy = Placement("p", user_sessions=10)
    policy._table = StickyTable(max_entries=2)
    policy.node_ready("a", seats=9, max_length=99)
    running = [policy.arrive("u", f"s{number}", 1)[0] for number in range(5)]
    for request_id in running:
        policy.end(request_id)
    assert len(policy._table) == 2
