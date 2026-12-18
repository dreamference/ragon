"""Tests for the writer's own rate limits, LogSampler (LOGGING §6.2)."""

from dreamference.config.log_sampler import (
    CLOSING_BUDGET,
    PER_MESSAGE,
    PER_PROCESS_INFO,
    SUMMARY_EVERY_S,
    LogSampler,
)


def test_closing_messages_pass_through_to_budget():
    s = LogSampler()
    assert s.admit(2, "request done")
    assert s.admit(2, "request refused")
    assert s.closing == 2
    assert s.total == 0
    assert s.admit(2, "request done", ms=1.0)
    for _ in range(CLOSING_BUDGET - s.closing - 1):
        assert s.admit(2, "request done")
    assert s.closing == CLOSING_BUDGET - 1
    assert s.admit(2, "request done")
    assert s.closing == CLOSING_BUDGET
    assert not s.admit(2, "request done", ms=2.0)
    assert s.pending_requests == 1
    assert s.pending_errors == 0
    assert s.pending_ms == [2.0]
    assert not s.admit(2, "request refused", ms=3.0)
    assert s.pending_errors == 1
    assert s.pending_ms == [2.0, 3.0]


def test_per_message_cap_suppresses_then_reports_lost():
    s = LogSampler()
    admitted = sum(s.admit(2, "tick") for _ in range(PER_MESSAGE + 4))
    assert admitted == PER_MESSAGE
    assert s.lost == {(2, "tick"): 4}


def test_process_cap_drops_beyond_per_process_info():
    s = LogSampler()
    admitted = sum(s.admit(2, f"m{i}") for i in range(PER_PROCESS_INFO + 3))
    assert admitted == PER_PROCESS_INFO
    assert s.dropped == 3


def test_errors_always_pass_and_are_not_recounted():
    s = LogSampler()
    assert s.admit(0, "boom")
    assert s.total == 1
    assert "boom" in s.errors_seen
    assert s.admit(0, "boom")
    assert "boom" in s.errors_seen
    assert s.admit(0, "boom")
    assert "boom" in s.errors_seen


def test_roll_releases_the_second_and_recounts():
    s = LogSampler()
    assert s.admit(2, "tick")
    assert s.admit(2, "tick")
    s.roll(100)
    assert s.admit(2, "tick")
    assert s.admit(2, "tick")
    assert s.admit(2, "tick")


def test_roll_is_quiet_when_nothing_happened():
    s = LogSampler()
    s.roll(100)
    assert s.roll(100) == []
    assert s.roll(99) == []


def test_roll_closes_lost_and_dropped_and_keeps_summary_window():
    s = LogSampler()
    s.roll(0)
    for _ in range(PER_MESSAGE + 2):
        s.admit(2, "tick")
    for i in range(PER_PROCESS_INFO + 2):
        s.admit(2, f"n{i}")
    assert s.roll(130) == [
        (1, "log lines suppressed", "tick", {"count": 2}),
        (1, "log lines dropped", "", {"count": 12}),
    ]


def test_roll_emits_summary_and_resets_window():
    s = LogSampler()
    s.roll(100)
    for _ in range(CLOSING_BUDGET):
        s.admit(2, "request done")
    s.admit(2, "request done", ms=4.0)
    s.admit(2, "request refused", ms=2.0)
    notes = s.roll(110)
    assert (
        2,
        "requests summary",
        "",
        {"count": 2, "errors": 1, "p50_ms": 4.0, "p95_ms": 4.0},
    ) in notes
    assert s.pending_requests == 0
    assert s.summary_since == 110
    for _ in range(CLOSING_BUDGET):
        s.admit(2, "request done")
    s.admit(2, "request done", ms=1.0)
    assert s.pending_requests == 1
    assert s.roll(115) == []
    assert s.roll(110 + SUMMARY_EVERY_S) == [
        (2, "requests summary", "", {"count": 1, "errors": 0, "p50_ms": 1.0, "p95_ms": 1.0})
    ]
