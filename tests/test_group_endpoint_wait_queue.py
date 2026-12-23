"""Tests for the FrontDoor's queue order, waits and positions (DREAMFERENCE_FRONTDOOR §2.4.3)."""

from dreamference.node.group_endpoint.placement_limits import PlacementLimits
from dreamference.node.group_endpoint.placement_request import (
    BACKGROUND,
    INTERACTIVE,
    PlacementRequest,
)
from dreamference.node.group_endpoint.wait_queue import WaitQueue


def queue_of(*users: str, klass: str = INTERACTIVE) -> WaitQueue:
    queue = WaitQueue(PlacementLimits())
    for n, user in enumerate(users, 1):
        queue.add(PlacementRequest(n, user, None, klass, 1), 0.0)
    return queue


def drain(queue: WaitQueue, now: float = 0.0) -> list[int]:
    """Serve the first request in order until the queue is empty."""
    served = []
    while len(queue):
        first = queue.in_order(now)[0]
        queue.serve(first, now)
        served.append(first.request_id)
    return served


def test_users_take_turns_and_one_user_leaves_oldest_first() -> None:
    assert drain(queue_of("a", "a", "a", "b", "c")) == [1, 4, 5, 2, 3]


def test_the_user_served_longest_ago_goes_first() -> None:
    queue = queue_of("a", "b")
    assert drain(queue) == [1, 2]
    queue.add(PlacementRequest(3, "b", None, INTERACTIVE, 1), 1.0)
    queue.add(PlacementRequest(4, "a", None, INTERACTIVE, 1), 1.0)
    queue.add(PlacementRequest(5, "new", None, INTERACTIVE, 1), 1.0)
    assert drain(queue, 1.0) == [5, 4, 3]


def test_background_waits_behind_interactive_until_it_is_promoted() -> None:
    queue = queue_of("a", klass=BACKGROUND)
    queue.add(PlacementRequest(2, "b", None, INTERACTIVE, 1), 0.0)
    assert [r.request_id for r in queue.in_order(59.0)] == [2, 1]
    assert [r.request_id for r in queue.in_order(60.0)] == [1, 2]


def test_each_class_has_its_longest_wait() -> None:
    queue = queue_of("a")
    queue.add(PlacementRequest(2, "a", None, BACKGROUND, 1), 0.0)
    assert queue.expire(119.0) == []
    assert [r.request_id for r in queue.expire(120.0)] == [1]
    assert queue.expire(1799.0) == []
    assert [r.request_id for r in queue.expire(1800.0)] == [2]
    assert len(queue) == 0


def test_a_retry_keeps_the_time_it_waited_but_not_the_time_it_ran() -> None:
    queue = queue_of("a")
    request = queue.remove(1, 100.0)
    assert request is not None
    assert queue.remove(1, 100.0) is None
    queue.add(request, 5000.0)
    assert queue.expire(5019.0) == []
    assert queue.expire(5020.0) == [request]


def test_position_counts_turns_not_the_backlog_of_one_user() -> None:
    queue = queue_of("a", "a", "a", "b")
    assert [queue.position(n, 0.0) for n in (1, 2, 3, 4)] == [1, 3, 4, 2]
    assert queue.position(9, 0.0) is None
    order = drain(queue)
    assert order == [1, 4, 2, 3]


def test_next_deadline_names_every_kind_of_wait() -> None:
    queue = WaitQueue(PlacementLimits())
    assert queue.next_deadline(0.0) is None
    request = PlacementRequest(1, "a", "s", BACKGROUND, 1)
    queue.add(request, 0.0)
    request.home_until = 5.0
    assert [queue.next_deadline(t) for t in (0.0, 5.0, 60.0, 1800.0)] == [5.0, 60.0, 1800.0, None]
