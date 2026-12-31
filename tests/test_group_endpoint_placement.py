"""The rules of the placement policy, one written case each (DREAMFERENCE_FRONTDOOR §2.4).

The random event sequences are in ``test_group_endpoint_placement_random.py``.
"""

import pytest

from dreamference.node.group_endpoint.conversation_start import ConversationStart
from dreamference.node.group_endpoint.forked_session import ForkedSession
from dreamference.node.group_endpoint.placement import (
    HOME,
    LEAST_LOADED,
    PARENT,
    PRIMARY,
    Placement,
)
from dreamference.node.group_endpoint.placement_request import BACKGROUND
from dreamference.node.group_endpoint.placement_step import PlacementStep
from dreamference.node.group_endpoint.sent_request import SentRequest
from dreamference.node.group_endpoint.sticky_table import StickyTable


class Door:
    """A policy with a settable clock and short event names."""

    def __init__(self, user_sessions: int = 99, **seats: int) -> None:
        self.now = 0.0
        self.policy = Placement("p", user_sessions=user_sessions, clock=lambda: self.now)
        for node_id, count in seats.items():
            self.ready(node_id, count)

    def ready(self, node_id: str, seats: int, max_length: int = 1000) -> PlacementStep:
        return self.policy.node_ready(node_id, seats=seats, max_length=max_length)

    def ask(self, user: str = "u", session: str | None = None, length: int = 1, **more: str) -> int:
        """A request that has to wait; returns its id."""
        request_id, step = self.policy.arrive(user, session, length, **more)
        assert step == PlacementStep(), step
        return request_id

    def send(self, user: str = "u", session: str | None = None, length: int = 1, **more: str):
        """A request that is sent at once; returns (id, node, reason)."""
        request_id, step = self.policy.arrive(user, session, length, **more)
        assert [s.request_id for s in step.sent] == [request_id], step
        return request_id, step.sent[0].node_id, step.sent[0].reason

    def at(self, now: float) -> PlacementStep:
        self.now = now
        return self.policy.tick()


def sent(*entries: tuple[int, str, str]) -> PlacementStep:
    return PlacementStep(tuple(SentRequest(*entry) for entry in entries))


def test_a_single_box_runs_everything_on_the_primary() -> None:
    door = Door(p=2)
    first, *where = door.send(session="s")
    assert where == ["p", PRIMARY]
    door.send()
    waiting = door.ask()
    assert door.policy.end(first) == sent((waiting, "p", PRIMARY))


def test_a_session_returns_to_its_home_also_when_it_is_the_most_loaded_node() -> None:
    door = Door(a=4, b=4)
    assert door.send(session="s")[1:] == ("a", LEAST_LOADED)
    assert door.send(session="s")[1:] == ("a", HOME)
    assert door.send(session="s")[1:] == ("a", HOME)
    assert door.send(session="t")[1:] == ("b", LEAST_LOADED)


def test_a_fork_goes_to_its_parents_node_while_that_has_a_seat() -> None:
    door = Door(a=5, b=4)
    door.send(session="s")
    assert door.send(session="s")[1:] == ("a", HOME)
    assert door.send(session="new")[1:] == ("b", LEAST_LOADED)
    # The parent's node is the busier one.
    assert door.send(session=ForkedSession("f", "s"))[1:] == ("a", PARENT)
    assert door.send(session=ForkedSession("f", "s"))[1:] == ("a", HOME), (
        "it is a session of its own now"
    )
    # Another user's session of that name is no parent.
    assert door.send("v", ForkedSession("g", "s"))[1:] == ("b", LEAST_LOADED)


def test_a_fork_of_a_session_on_a_full_node_goes_elsewhere_at_once_and_stays_there() -> None:
    door = Door(a=1)
    parent, *_ = door.send(session="s")
    door.ready("b", 2)
    assert door.send(session=ForkedSession("f", "s"))[1:] == ("b", LEAST_LOADED)
    door.policy.end(parent)
    assert door.send(session=ForkedSession("f", "s"))[1:] == ("b", HOME)


def test_a_fork_whose_parents_node_cannot_take_it_is_placed_like_a_new_session() -> None:
    door = Door(b=3)
    door.ready("a", 3, max_length=10)
    assert door.send(session="s")[1] == "a"
    assert door.send(session=ForkedSession("long", "s"), length=11)[1:] == ("b", LEAST_LOADED)
    failed, node, _ = door.send(session=ForkedSession("f", "s"))
    assert node == "a"
    assert door.policy.retry(failed) == sent((failed, "b", LEAST_LOADED))
    door.policy.node_out("a")
    assert door.send(session=ForkedSession("g", "s"))[1:] == ("b", LEAST_LOADED)
    waiting = door.ask(session=ForkedSession("h", "unknown"))
    assert door.policy.end(failed) == sent((waiting, "b", LEAST_LOADED))


def test_a_fork_of_a_session_on_the_primary_stays_there() -> None:
    door = Door(p=2)
    door.send(session="s")
    door.ready("a", 2)
    assert door.send(session=ForkedSession("f", "s"))[1:] == ("p", PARENT)


def test_a_home_on_the_primary_beats_a_free_back_end_node() -> None:
    door = Door(p=2)
    door.send(session="s")
    door.ready("a", 2)
    assert door.send(session="s")[1:] == ("p", HOME)
    assert door.send(session="t")[1:] == ("a", LEAST_LOADED)


def test_a_request_waits_five_seconds_for_a_busy_home_then_moves_with_its_session() -> None:
    door = Door(a=1)
    door.send(session="s")
    door.ready("b", 2)
    waiting = door.ask(session="s")
    assert door.policy.next_timer() == 5.0
    assert door.at(4.9) == PlacementStep()
    assert door.at(5.0) == sent((waiting, "b", LEAST_LOADED))
    assert door.send(session="s")[1:] == ("b", HOME)


def test_the_home_wait_ends_early_when_the_home_gets_a_seat() -> None:
    door = Door(a=1)
    first, *_ = door.send(session="s")
    door.ready("b", 1)
    waiting = door.ask(session="s")
    assert door.policy.end(first) == sent((waiting, "a", HOME))


def test_ties_go_to_most_free_seats_then_longest_without_work_then_smallest_id() -> None:
    door = Door(c=1, b=2, a=1)
    assert door.send()[1] == "b"  # most free seats
    door = Door(c=1, b=1, a=1)
    first, node, _ = door.send()
    assert node == "a"  # smallest id
    door.policy.end(first)
    assert door.send()[1] == "b"  # a was given a request last


def test_requests_that_wait_for_a_home_count_as_its_load() -> None:
    door = Door(a=3)
    for _ in range(2):
        door.send(session="s")
    door.ask(session="s", klass=BACKGROUND)  # the last seat of a is kept for interactive work
    door.ready("b", 3)
    for user in "xyz":  # b: 0, 1, 2 running against 2 running and 1 waiting on a (else z ties)
        assert door.send(user)[1] == "b"


def test_the_primary_is_used_last() -> None:
    door = Door(p=4, a=2)
    assert [door.send()[1:] for _ in range(3)] == [
        ("a", LEAST_LOADED),
        ("a", LEAST_LOADED),
        ("p", PRIMARY),
    ]


def test_a_lowered_cap_lets_running_requests_finish_and_sends_nothing_new() -> None:
    door = Door(a=3)
    running = [door.send()[0] for _ in range(3)]
    door.ready("a", 1)
    waiting = door.ask()
    assert door.policy.end(running[0]) == PlacementStep()
    assert door.policy.end(running[1]) == PlacementStep()
    assert door.policy.end(running[2]) == sent((waiting, "a", LEAST_LOADED))


def test_running_requests_of_a_node_that_was_away_still_take_its_seats() -> None:
    door = Door(a=1)
    first, *_ = door.send()
    door.policy.node_out("a")
    assert door.ready("a", 1) == PlacementStep()
    waiting = door.ask()
    assert door.policy.end(first) == sent((waiting, "a", LEAST_LOADED))


def test_background_leaves_one_seat_free_on_a_node_with_three() -> None:
    door = Door(a=2)
    door.send(klass=BACKGROUND)
    door.send(klass=BACKGROUND)
    door = Door(a=3)
    door.send(klass=BACKGROUND)
    door.send(klass=BACKGROUND)
    waiting = door.ask(klass=BACKGROUND)
    assert door.at(59.0) == PlacementStep()
    assert door.at(60.0) == sent((waiting, "a", LEAST_LOADED))


def test_the_user_cap_counts_sessions_not_requests() -> None:
    door = Door(user_sessions=2, a=9)
    door.send(session="s")
    last, *_ = door.send(session=None)
    door.send(session="s")
    third = door.ask(session="t")
    assert door.send(user="v", session="t")[1] == "a"
    assert door.policy.end(last) == sent((third, "a", LEAST_LOADED))
    fourth = door.ask(session="x")
    assert door.policy.set_user_sessions(3) == sent((fourth, "a", LEAST_LOADED))


def test_a_parent_and_its_sub_agents_are_one_session_of_the_user() -> None:
    door = Door(user_sessions=1, a=9)
    family = [door.send(session=thread, group="parent")[0] for thread in ("p", "s1", "s2")]
    family += [door.send(session=thread, group="parent")[0] for thread in ("s3", "s4")]
    other = door.ask(session="o", group="other")
    for request_id in family[:-1]:
        assert door.policy.end(request_id) == PlacementStep()
    assert door.policy.end(family[-1]) == sent((other, "a", LEAST_LOADED))


def test_without_a_group_the_history_key_counts_for_the_user_cap() -> None:
    door = Door(user_sessions=1, a=9)
    door.send(session="s", group="s")
    door.send(session="s")
    door.ask(session="t")
    door.ask()


def test_the_same_session_id_of_two_users_is_two_sessions() -> None:
    door = Door(a=2, b=2)
    assert door.send("u", "s")[1] == "a"
    assert door.send("v", "s")[1:] == ("b", LEAST_LOADED)
    assert door.send("u", "s")[1:] == ("a", HOME)


def test_a_failed_request_goes_to_another_node_and_never_back() -> None:
    door = Door(a=2)
    first, *_ = door.send(session="s")
    assert door.policy.retry(first) == PlacementStep()
    assert door.ready("b", 2) == sent((first, "b", LEAST_LOADED))
    assert door.send(session="s")[1:] == ("b", HOME)
    assert door.policy.retry(first) == PlacementStep()
    with pytest.raises(KeyError):
        door.policy.retry(first)


def test_a_session_does_not_wait_for_a_home_that_is_out() -> None:
    door = Door(a=2, b=2)
    door.send(session="s")
    door.policy.node_out("a")
    assert door.send(session="s")[1:] == ("b", LEAST_LOADED)


def test_a_session_returns_to_a_home_that_was_only_away() -> None:
    door = Door(a=2, b=2)
    door.send(session="s")
    door.policy.node_out("a")
    door.ready("a", 2)
    assert door.send(session="s")[1:] == ("a", HOME)


@pytest.mark.parametrize("how", ["dropped", "removed"])
def test_a_dropped_history_or_a_removed_node_frees_the_session(how: str) -> None:
    door = Door(a=2, b=2)
    door.send(session="s")
    if how == "dropped":
        door.policy.history_dropped("a", "u", "s")
    else:
        door.policy.node_removed("a")
        door.ready("a", 2)
    assert door.send(session="s")[1:] == ("b", LEAST_LOADED)


def test_a_dropped_history_ends_the_wait_for_it() -> None:
    door = Door(a=1)
    door.send(session="s")
    door.ready("b", 1)
    waiting = door.ask(session="s")
    assert door.policy.history_dropped("a", "u", "s") == sent((waiting, "b", LEAST_LOADED))


def test_a_request_goes_only_where_its_length_fits() -> None:
    door = Door(p=1)
    door.ready("a", 3, max_length=100)
    assert door.send(length=101)[1] == "p"
    waiting = door.ask(length=101)
    assert door.send(length=100)[1] == "a"
    assert door.ready("b", 1) == sent((waiting, "b", LEAST_LOADED))


def test_a_request_that_must_wait_does_not_block_the_ones_behind_it() -> None:
    door = Door()
    door.ready("a", 1, max_length=10)
    long = door.ask(length=11)
    assert door.send()[1] == "a"
    assert door.policy.position(long) == 1


def test_a_session_held_by_the_user_cap_has_no_place_in_the_queue() -> None:
    door = Door(user_sessions=1, a=1)
    door.send(session="s")
    capped = door.ask(session="t")
    eligible = door.ask("v", "w")
    assert (door.policy.position(capped), door.policy.position(eligible)) == (None, 1)


def test_a_request_that_waits_for_its_home_has_no_place_in_the_queue() -> None:
    door = Door(a=1, b=1)
    door.send(session="s")
    door.send()
    again = door.ask(session="s")
    behind = door.ask("v")
    assert (door.policy.position(again), door.policy.position(behind)) == (None, 1)
    door.at(5.0)
    assert sorted((door.policy.position(again), door.policy.position(behind))) == [1, 2]


def test_a_held_request_takes_no_turn_from_its_user() -> None:
    door = Door(a=1, b=1)
    door.send("u", session="s")
    running = door.send("v")[0]
    held = door.ask("u", session="s")
    eligible = door.ask("u")
    behind = door.ask("v")
    places = [door.policy.position(request) for request in (held, eligible, behind)]
    assert places == [None, 1, 2]
    assert door.policy.end(running) == sent((eligible, "b", LEAST_LOADED))


def test_the_longest_wait_ends_with_an_expiry_and_a_cancel_leaves_the_queue() -> None:
    door = Door()
    first = door.ask()
    second = door.ask("v")
    assert (door.policy.position(first), door.policy.position(second)) == (1, 2)
    assert door.policy.end(first) == PlacementStep()
    assert door.policy.position(second) == 1
    assert door.policy.next_timer() == 120.0
    assert door.at(120.0) == PlacementStep(expired=(second,))
    assert door.policy.position(second) is None
    assert door.policy.next_timer() is None


def test_a_repetition_after_the_longest_wait_goes_at_once_or_expires_at_once() -> None:
    door = Door(a=1, b=1)
    first, _ = door.policy.arrive("u", "s", 1)
    again, step = door.policy.arrive("u", "s", 1, waited_out=True)
    assert step.expired == ()
    assert [(one.request_id, one.node_id) for one in step.sent] == [(again, "b")], "not its home"
    third, step = door.policy.arrive("u", "s", 1, waited_out=True)
    assert step == PlacementStep(expired=(third,))
    assert (door.policy.position(third), door.policy.next_timer()) == (None, None)
    assert door.policy.end(first) == PlacementStep()


def test_a_repetition_whose_node_fails_does_not_wait_a_second_time() -> None:
    door = Door(a=1, b=1)
    first, *_ = door.send()
    again, step = door.policy.arrive("u", "s", 1, waited_out=True)
    assert [one.request_id for one in step.sent] == [again]
    assert door.policy.retry(again) == PlacementStep(expired=(again,)), "the other node is full"
    assert door.policy.position(again) is None
    assert door.policy.end(again) == PlacementStep()
    door.policy.end(first)
    again, step = door.policy.arrive("u", "s", 1, waited_out=True)
    failed = step.sent[0].node_id
    assert [one.node_id for one in door.policy.retry(again).sent] == [{"a": "b", "b": "a"}[failed]]


def test_a_second_end_does_not_free_a_second_seat() -> None:
    door = Door(a=2)
    first, *_ = door.send()
    door.send()
    door.policy.end(first)
    door.policy.end(first)
    door.send()
    door.ask()


def test_wrong_values_are_refused_and_change_nothing() -> None:
    door = Door(a=1)
    with pytest.raises(ValueError, match="class"):
        door.policy.arrive("u", None, 1, "batch")
    with pytest.raises(ValueError, match="seats"):
        door.ready("a", -1)
    with pytest.raises(ValueError, match="at least 1"):
        door.policy.set_user_sessions(0)
    assert door.send()[1] == "a"


def test_one_off_sessions_do_not_pile_up_and_a_running_one_keeps_its_home() -> None:
    door = Door(a=9)
    door.policy._table = StickyTable(max_entries=3)
    door.send(session="long")
    for number in range(50):
        door.policy.end(door.send(session=f"once-{number}")[0])
    assert len(door.policy._table) == 3
    door.ready("b", 9)
    assert door.send(session="long")[1:] == ("a", HOME)
    assert door.send(session="once-49")[1:] == ("a", HOME)
    assert door.send(session="once-0")[1:] == ("b", LEAST_LOADED)


def test_the_longest_request_that_any_node_takes() -> None:
    door = Door()
    assert door.policy.largest() is None
    door.ready("a", 1, max_length=10)
    door.ready("b", 0, max_length=20)
    assert door.policy.largest() == 20
    door.policy.node_out("b")
    assert door.policy.largest() == 10


def test_a_waiting_request_knows_whether_a_node_is_left_for_it() -> None:
    door = Door(a=1)
    door.ready("short", 1, max_length=5)
    request_id, *_ = door.send(length=6)
    assert door.policy.retry(request_id) == PlacementStep()
    assert not door.policy.has_node(request_id)  # a failed it, and it is too long for the other
    door.ready("b", 0)
    assert door.policy.has_node(request_id)  # it only waits for a seat
    door.policy.end(request_id)
    assert not door.policy.has_node(request_id)


def test_a_waiting_request_can_be_measured_again() -> None:
    door = Door(a=1)
    first, *_ = door.send()
    door.ready("b", 1, max_length=5)
    second = door.ask(length=6)
    assert door.policy.waiting() == (second,)
    assert door.policy.measured(second, 6) == PlacementStep()
    assert [sent.node_id for sent in door.policy.measured(second, 5).sent] == ["b"]
    assert door.policy.waiting() == ()
    assert door.policy.measured(first, 99) == PlacementStep(), "it runs"


def test_no_event_sends_to_the_primary_while_it_is_held() -> None:
    held = {"why": ""}
    events = {
        "arrive": lambda policy, _: policy.arrive("w", None, 1)[1],
        "end": lambda policy, runs: policy.end(runs),
        "retry": lambda policy, runs: policy.retry(runs),
        "ready": lambda policy, _: policy.node_ready("p", seats=9, max_length=1000),
        "out": lambda policy, _: policy.node_out("a"),
        "removed": lambda policy, _: policy.node_removed("a"),
        "dropped": lambda policy, _: policy.history_dropped("a", "u", "s"),
        "reported": lambda policy, _: policy.histories_dropped("a", None, 0)[0],
        "cap": lambda policy, _: policy.set_user_sessions(50),
        "tick": lambda policy, _: policy.tick(),
    }
    for name, event in events.items():
        held["why"] = ""
        policy = Placement("p", user_sessions=9, clock=lambda: 0.0, held=lambda: held["why"])
        policy.node_ready("a", seats=1, max_length=1000)
        runs, _ = policy.arrive("u", "s", 1)
        waits, step = policy.arrive("u", "s", 1)
        assert step == PlacementStep(), "it waits for its home"
        policy.node_ready("p", seats=9, max_length=1000)
        held["why"] = "a job runs"
        step = event(policy, runs)
        assert "p" not in [s.node_id for s in step.sent], name
        assert policy.room("p") is None, name
        held["why"] = ""
        policy.end(runs)
        policy.node_out("a")
        policy.node_ready("p", seats=9, max_length=1000)
        assert waits not in policy.waiting(), name


def test_of_two_free_nodes_the_faster_one_gets_the_request() -> None:
    door = Door(a=4, b=4)
    door.policy.set_speed("a", 20.0)
    door.policy.set_speed("b", 50.0)
    # (L + 1) / v: b at 1/50 and 2/50, then a at 1/20 before b at 3/50.
    assert [door.send()[1] for _ in range(4)] == ["b", "b", "a", "b"]


def test_a_request_that_waits_for_its_home_weighs_on_a_fast_node_too() -> None:
    door = Door(a=3, b=3)
    door.policy.set_speed("a", 20.0)
    door.policy.set_speed("b", 70.0)
    for _ in range(2):
        assert door.send(session="s", klass=BACKGROUND)[1] == "b"
    door.ask(session="s", klass=BACKGROUND)  # the last seat of b is kept free of such work
    assert door.send()[1] == "a"  # 1/20 before 4/70; without the waiting one b had 3/70


@pytest.mark.parametrize("speed", [None, 0.1, 33.3])
def test_equal_speeds_are_placed_as_without_a_reading(speed: float | None) -> None:
    """Ties too: most free seats, then the one longest without work, then the id."""
    door = Door(a=2, b=3, c=3)
    for node_id in "abc":
        door.policy.set_speed(node_id, speed)
    assert [door.send()[1] for _ in range(8)] == ["b", "c", "a", "b", "c", "a", "b", "c"]


def test_a_node_without_a_reading_counts_as_the_slowest_one() -> None:
    door = Door(a=4, b=4, c=4)
    door.policy.set_speed("b", 50.0)
    door.policy.set_speed("c", 20.0)
    assert [door.send()[1] for _ in range(4)] == ["b", "b", "a", "c"]
    door.policy.set_speed("b", None)  # its reading is gone: now all count as c does
    assert door.send()[1] == "a"


def test_speed_does_not_outrank_a_home_a_full_node_or_the_primary_last() -> None:
    door = Door(p=9, a=2, b=1)
    door.policy.set_speed("p", 900.0)
    door.policy.set_speed("a", 20.0)
    assert door.send(session="s")[1:] == ("a", LEAST_LOADED)
    door.policy.set_speed("b", 50.0)
    assert door.send(session="s")[1:] == ("a", HOME)
    assert door.send()[1:] == ("b", LEAST_LOADED)
    assert door.send()[1:] == ("p", PRIMARY)


def test_a_removed_node_loses_its_reading_and_a_drained_one_keeps_it() -> None:
    door = Door(a=4, b=4)
    door.policy.set_speed("a", 20.0)
    door.policy.set_speed("b", 50.0)
    door.policy.node_out("b")
    door.ready("b", 4)
    request_id, node_id, _ = door.send()
    assert node_id == "b"
    door.policy.end(request_id)
    door.policy.node_removed("b")
    door.ready("b", 4)
    assert door.send()[1] == "a"  # equal in all but the id


@pytest.mark.parametrize("speed", [0, -1.0, float("nan"), float("inf")])
def test_a_speed_that_is_no_positive_number_is_refused(speed: float) -> None:
    with pytest.raises(ValueError, match="speed"):
        Door().policy.set_speed("a", speed)


FIRST, LATER = (ConversationStart("begins like this", later) for later in (False, True))


def test_a_later_turn_without_a_session_id_goes_to_the_node_that_had_the_start() -> None:
    door = Door(a=3, b=3)
    door.policy.end(door.send(session=FIRST)[0])
    door.send(session="work on a")
    door.send(session="work on b")
    door.send(session="more on a")
    assert door.send(session=LATER)[1:] == ("a", HOME)
    assert door.send(user="v", session=LATER)[1:] == ("b", LEAST_LOADED), "of its own user only"


def test_first_turns_that_begin_alike_spread_over_the_nodes() -> None:
    door = Door(a=2, b=2)
    assert [door.send(session=FIRST)[1] for _ in range(4)] == ["a", "b", "a", "b"]


def test_a_later_turn_waits_for_its_node_and_then_moves() -> None:
    door = Door(a=1, b=1)
    door.send(session=FIRST)
    waiting = door.ask(session=LATER)
    assert door.at(4.9) == PlacementStep()
    assert door.at(5) == sent((waiting, "b", LEAST_LOADED))
    door.policy.end(waiting)
    assert door.send(session=LATER)[1:] == ("b", HOME)


def test_requests_that_begin_alike_are_one_session_each_for_the_user_cap() -> None:
    door = Door(user_sessions=2, a=9)
    door.send(session=FIRST)
    door.send(session=LATER)
    door.ask(session=LATER)


@pytest.mark.parametrize("how", ["all dropped", "removed"])
def test_a_node_without_histories_is_no_home_for_a_start(how: str) -> None:
    door = Door(a=2, b=2)
    door.send(session=FIRST)
    if how == "removed":
        door.policy.node_removed("a")
        door.ready("a", 2)
    else:
        door.policy.histories_dropped("a", None, door.policy.sent)
    assert door.send(session=LATER)[1:] == ("b", LEAST_LOADED)


def test_starts_that_never_come_back_push_no_session_out() -> None:
    door = Door(a=9)
    door.policy._table._max_entries = door.policy._starts._max_entries = 3
    door.policy.end(door.send(session="s")[0])
    door.send(session=ConversationStart("long", later=False))
    for number in range(50):
        door.policy.end(door.send(session=ConversationStart(f"once-{number}", later=False))[0])
    assert (len(door.policy._table), len(door.policy._starts)) == (1, 3)
    door.ready("b", 9)
    assert door.send(session="s")[1:] == ("a", HOME)
    assert door.send(session=ConversationStart("long", later=True))[1:] == ("a", HOME)
    assert door.send(session=ConversationStart("once-0", later=True))[1:] == ("b", LEAST_LOADED)


def test_the_starts_go_back_to_their_size_after_a_burst() -> None:
    door = Door(a=9)
    door.policy._starts._max_entries = 2
    burst = [door.send(session=ConversationStart(f"{n}", later=False))[0] for n in range(5)]
    assert len(door.policy._starts) == 5
    for request_id in burst:
        door.policy.end(request_id)
    assert len(door.policy._starts) == 2


def test_a_request_past_the_policy_takes_a_seat_of_the_primary() -> None:
    door = Door(user_sessions=1, p=1)
    tuned = [door.policy.occupy(), door.policy.occupy()]
    waiting = door.ask(session="s")
    assert door.policy.end(tuned[0]) == PlacementStep(), "one above the cap still runs"
    assert door.policy.end(tuned[0]) == PlacementStep(), "it is over once"
    assert door.policy.end(tuned[1]) == sent((waiting, "p", PRIMARY))
    door.policy.end(waiting)
    tuned.append(door.policy.occupy())
    door.ready("a", 1)
    assert door.send(session="t")[1:] == ("a", LEAST_LOADED), "no other node loses a seat"


def test_a_request_past_the_policy_keeps_its_seat_while_the_primary_is_away() -> None:
    door = Door(p=1)
    tuned = door.policy.occupy()
    door.policy.node_out("p")
    door.ready("p", 1)
    waiting = door.ask()
    assert door.policy.end(tuned) == sent((waiting, "p", PRIMARY))
