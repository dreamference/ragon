"""The wait queue: per-user round-robin, interactive before batch, batch promoted."""

import pytest

from dreamference.node.group_endpoint.wait_queue import BATCH, INTERACTIVE, WaitQueue


def _drain(q, now):
    out = []
    while (t := q.pop(now)) is not None:
        out.append(t)
    return out


def test_group_endpoint_wait_queue_two_users_alternate():
    q = WaitQueue()
    for _ in range(3):
        q.add("a", INTERACTIVE, 0)
    for _ in range(3):
        q.add("b", INTERACTIVE, 0)
    assert [t.user for t in _drain(q, 1)] == ["a", "b", "a", "b", "a", "b"]


def test_group_endpoint_wait_queue_heavy_user_does_not_starve_late_user():
    q = WaitQueue()
    for _ in range(5):
        q.add("a", INTERACTIVE, 0)
    assert q.pop(1).user == "a"
    q.add("b", INTERACTIVE, 2)
    assert q.pop(3).user == "b"


def test_group_endpoint_wait_queue_one_user_leaves_oldest_first():
    q = WaitQueue()
    first = q.add("a", INTERACTIVE, 0)
    q.add("a", INTERACTIVE, 1)
    assert q.pop(2) == first


def test_group_endpoint_wait_queue_interactive_before_batch():
    q = WaitQueue()
    q.add("a", BATCH, 0)
    q.add("b", INTERACTIVE, 5)
    assert [t.klass for t in _drain(q, 10)] == [INTERACTIVE, BATCH]


def test_group_endpoint_wait_queue_batch_promoted_after_sixty_seconds():
    q = WaitQueue()
    old = q.add("a", BATCH, 0)
    q.add("b", INTERACTIVE, 59)
    assert q.pop(60) == old


def test_group_endpoint_wait_queue_expired_and_remove():
    q = WaitQueue()
    t = q.add("a", INTERACTIVE, 0)
    q.add("b", INTERACTIVE, 50)
    assert q.expired(60, 60) == [t]
    assert q.remove(t) is True
    assert q.remove(t) is False
    assert len(q) == 1


def test_group_endpoint_wait_queue_empty_pop_and_bad_class():
    q = WaitQueue()
    assert q.pop(0) is None
    with pytest.raises(ValueError):
        q.add("a", "other", 0)
