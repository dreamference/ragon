"""Tests for the response ids that lead to a session key (used by ``session_key``)."""

from dreamference.node.group_endpoint.response_keys import ResponseKeys


class Clock:
    """A settable clock."""

    def __init__(self) -> None:
        self.now = 1000.0

    def __call__(self) -> float:
        return self.now


def test_response_id_map_lives_24_hours_and_is_per_user() -> None:
    clock = Clock()
    table = ResponseKeys(clock=clock)
    table.remember("u", "resp_1", "key1")
    assert table.key_for("v", "resp_1") is None
    clock.now += 86399
    assert table.key_for("u", "resp_1") == "key1"
    clock.now += 2
    assert table.key_for("u", "resp_1") is None


def test_response_ids_are_capped_oldest_first() -> None:
    clock = Clock()
    table = ResponseKeys(clock=clock, max_entries=2, ttl_s=10.0)
    for n in ("1", "2", "3"):
        table.remember("u", "r" + n, "k" + n)
    assert table.key_for("u", "r1") is None
    assert table.key_for("u", "r3") == "k3"
    clock.now += 10
    table.remember("u", "r4", "k4")
    assert table.key_for("u", "r2") is None
