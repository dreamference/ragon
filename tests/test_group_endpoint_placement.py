"""Tests for group endpoint placement (SINGLE_ENDPOINT §2.1 to §2.3, §3.2)."""

import pytest

from dreamference.node.group_endpoint.placement import (
    MOVED,
    NEW,
    QUEUE,
    REFUSE,
    STICKY,
    WAIT,
    place,
)


def node(node_id: str, **kw: object) -> dict[str, object]:
    base: dict[str, object] = {
        "node_id": node_id,
        "state": "ok",
        "sessions_total": 2,
        "sessions_busy": 0,
        "models": ("m",),
        "max_context": 1000,
    }
    base.update(kw)
    return base


def req(**kw: object) -> dict[str, object]:
    base: dict[str, object] = {"key": "k", "model": "m", "prompt_tokens": 100}
    base.update(kw)
    return base


A_FULL = node("a", sessions_busy=2)
A_FREE = node("a")
B_FREE = node("b")

CASES = [
    # id, request, nodes, table, action, node_id
    ("new-single", req(), [A_FREE], {}, NEW, "a"),
    ("new-more-free", req(), [node("a", sessions_busy=1), B_FREE], {}, NEW, "b"),
    ("new-lru-tiebreak", req(), [node("a", lru_age_s=10), node("b", lru_age_s=99)], {}, NEW, "b"),
    ("new-lru-none-best", req(), [node("a", lru_age_s=10), node("b")], {}, NEW, "b"),
    (
        "new-ttft-tiebreak",
        req(),
        [node("a", ttft_ms_p50=50), node("b", ttft_ms_p50=20)],
        {},
        NEW,
        "b",
    ),
    ("new-id-tiebreak", req(), [node("b"), node("a")], {}, NEW, "a"),
    ("new-skips-unhealthy", req(), [node("a", state="unhealthy"), B_FREE], {}, NEW, "b"),
    ("new-skips-loading", req(), [node("a", state="loading"), B_FREE], {}, NEW, "b"),
    ("new-skips-held", req(), [node("a", hold={"kind": "night"}), B_FREE], {}, NEW, "b"),
    ("new-skips-wrong-model", req(), [node("a", models=("x",)), B_FREE], {}, NEW, "b"),
    (
        "new-skips-small-context",
        req(prompt_tokens=900, output_tokens=200),
        [node("a"), node("b", max_context=2000)],
        {},
        NEW,
        "b",
    ),
    ("new-adapter", req(adapter="lo"), [node("a"), node("b", adapters=("lo",))], {}, NEW, "b"),
    ("sticky-holder-free", req(), [A_FREE, B_FREE], {"k": "a"}, STICKY, "a"),
    ("sticky-beats-score", req(), [node("a", sessions_busy=1), B_FREE], {"k": "a"}, STICKY, "a"),
    ("busy-holder-waits", req(holder_wait_s=2), [A_FULL, B_FREE], {"k": "a"}, WAIT, "a"),
    ("busy-holder-moves-after-5s", req(holder_wait_s=5), [A_FULL, B_FREE], {"k": "a"}, MOVED, "b"),
    (
        "down-holder-moves-now",
        req(),
        [node("a", state="unhealthy"), B_FREE],
        {"k": "a"},
        MOVED,
        "b",
    ),
    (
        "held-holder-moves",
        req(),
        [node("a", hold={"kind": "night"}), B_FREE],
        {"k": "a"},
        MOVED,
        "b",
    ),
    ("gone-holder-moves", req(), [B_FREE], {"k": "a"}, MOVED, "b"),
    ("busy-everywhere-queues", req(), [A_FULL, node("b", sessions_busy=2)], {}, QUEUE, None),
    (
        "reserve-batch-refused-last-seat",
        req(interactive=False),
        [node("a", sessions_total=3, sessions_busy=2)],
        {},
        QUEUE,
        None,
    ),
    (
        "reserve-batch-two-free",
        req(interactive=False),
        [node("a", sessions_total=3, sessions_busy=1)],
        {},
        NEW,
        "a",
    ),
    (
        "reserve-interactive-last-seat",
        req(),
        [node("a", sessions_total=3, sessions_busy=2)],
        {},
        NEW,
        "a",
    ),
    (
        "no-reserve-under-three",
        req(interactive=False),
        [node("a", sessions_total=2, sessions_busy=1)],
        {},
        NEW,
        "a",
    ),
    (
        "batch-promoted-after-60s",
        req(interactive=False, waited_s=60),
        [node("a", sessions_total=3, sessions_busy=2)],
        {},
        NEW,
        "a",
    ),
    ("refuse-model", req(model="zz"), [A_FREE], {}, REFUSE, None),
    ("refuse-context", req(prompt_tokens=5000), [A_FREE], {}, REFUSE, None),
    (
        "ineligible-holder-dropped",
        req(),
        [node("a", models=("x",)), B_FREE],
        {"k": "a"},
        MOVED,
        "b",
    ),
]


def test_group_endpoint_placement_has_at_least_twenty_states() -> None:
    assert len(CASES) >= 20


@pytest.mark.parametrize(
    ("case_id", "request_", "nodes", "table", "action", "node_id"), CASES, ids=[c[0] for c in CASES]
)
def test_group_endpoint_placement_table(case_id, request_, nodes, table, action, node_id) -> None:
    decision = place(request_, nodes, table)
    assert (decision.action, decision.node_id) == (action, node_id)


def test_group_endpoint_placement_refusal_reasons() -> None:
    assert place(req(model="zz"), [A_FREE], {}).reason == "model_not_found"
    assert place(req(prompt_tokens=5000), [A_FREE], {}).reason == "context_length_exceeded"


def test_group_endpoint_placement_wait_reports_remaining() -> None:
    assert place(req(holder_wait_s=2), [A_FULL, B_FREE], {"k": "a"}).wait_s == pytest.approx(3.0)


def test_group_endpoint_placement_sticky_key_never_moves_while_holder_active_with_free_session() -> (
    None
):
    import itertools

    for busy_a, busy_b, lru_a, lru_b, wait, interactive in itertools.product(
        (0, 1), (0, 1, 2), (None, 5.0, 500.0), (None, 5.0, 500.0), (0.0, 10.0, 100.0), (True, False)
    ):
        holder = node("a", sessions_total=3, sessions_busy=busy_a, lru_age_s=lru_a)
        other = node("b", sessions_total=3, sessions_busy=busy_b, lru_age_s=lru_b)
        request = req(interactive=interactive, holder_wait_s=wait)
        # the holder has a seat for this request class
        seat = 2 if not interactive else 1
        if holder["sessions_total"] - holder["sessions_busy"] < seat:
            continue
        for nodes in ([holder, other], [other, holder]):
            decision = place(request, nodes, {"k": "a"})
            assert (decision.action, decision.node_id) == (STICKY, "a")
