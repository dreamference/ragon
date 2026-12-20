"""Tests for dreamference.node.group_endpoint.placement (pure decision logic)."""

from dreamference.node.group_endpoint import placement as placement_mod


def node(node_id="node-a", **over):
    n = {
        "node_id": node_id,
        "state": placement_mod.STATE_OK,
        "sessions_total": 8,
        "sessions_busy": 1,
        "lru_age_s": 10.0,
        "ttft_ms_p50": 100.0,
        "models": ("model-m",),
        "adapters": ("ad-a",),
        "max_context": 4096,
        "hold": None,
    }
    n.update(over)
    return n


def request(**over):
    r = {
        "key": "k1",
        "model": "model-m",
        "prompt_tokens": 100,
        "output_tokens": 50,
        "waited_s": 0.0,
        "holder_wait_s": 0.0,
    }
    r.update(over)
    return r


def test_free_sessions_never_negative():
    assert placement_mod.free_sessions(node(sessions_busy=0)) == 8
    assert placement_mod.free_sessions(node(sessions_total=2, sessions_busy=5)) == 0
    assert placement_mod.free_sessions({}) == 0


def test_usable_and_serves():
    assert placement_mod.usable(node())
    assert not placement_mod.usable(node(state="draining"))
    assert not placement_mod.usable(node(hold={"until_s": 1}))
    assert placement_mod.serves(node(), request())
    assert not placement_mod.serves(node(), request(model="other-m"))
    assert not placement_mod.serves(node(), request(adapter="ad-x"))
    assert placement_mod.serves(node(), request(adapter="ad-a"))
    assert not placement_mod.serves(node(), request(prompt_tokens=4096, output_tokens=1))
    assert placement_mod.serves(node(), request(prompt_tokens=4096, output_tokens=0))
    assert placement_mod.serves(node(models=[]), request()) is False
    assert placement_mod.serves(node(models=None, adapters=None), request(adapter="ad-a")) is False


def test_is_interactive_and_batch_promotion():
    assert placement_mod.is_interactive(request())
    assert not placement_mod.is_interactive(request(interactive=False))
    assert placement_mod.is_interactive(
        request(interactive=False, waited_s=placement_mod.BATCH_PROMOTION_S)
    )
    assert not placement_mod.is_interactive(
        request(interactive=False, waited_s=placement_mod.BATCH_PROMOTION_S - 1)
    )


def test_can_take_reserve_for_batch():
    assert placement_mod.can_take(node(sessions_busy=7), request())
    assert placement_mod.can_take(
        node(sessions_total=2, sessions_busy=1), request(interactive=False)
    )
    assert placement_mod.can_take(
        node(sessions_busy=7), request(interactive=False, waited_s=placement_mod.BATCH_PROMOTION_S)
    )
    assert not placement_mod.can_take(node(sessions_busy=7), request(interactive=False))
    assert not placement_mod.can_take(node(state="draining"), request())


def test_best_node_scores():
    busy = node("n-busy", sessions_busy=4, ttft_ms_p50=10.0, lru_age_s=100.0)
    free = node("n-free", sessions_busy=0, ttft_ms_p50=999.0, lru_age_s=0.0)
    none_lru = node("n-none", lru_age_s=None, ttft_ms_p50=None, sessions_busy=0)
    assert placement_mod.best_node([busy, free, none_lru], request())["node_id"] in (
        "n-free",
        "n-none",
    )
    assert placement_mod.best_node([busy], request())["node_id"] == "n-busy"
    assert placement_mod.best_node([node(state="bad")], request()) is None


def test_refusal_reasons():
    d = placement_mod.place(request(model="ghost-m"), [node()], {})
    assert d.action == placement_mod.REFUSE and d.reason == "model_not_found"
    d = placement_mod.place(request(adapter="ghost-a"), [node()], {})
    assert d.action == placement_mod.REFUSE and d.reason == "model_not_found"
    d = placement_mod.place(request(prompt_tokens=99999), [node()], {})
    assert d.action == placement_mod.REFUSE and d.reason == "context_length_exceeded"


def test_place_new_and_moved():
    d = placement_mod.place(request(), [node()], {})
    assert (d.action, d.node_id, d.reason) == (placement_mod.NEW, "node-a", "best_score")
    d = placement_mod.place(request(), [node(), node(state="bad")], {"k1": "node-bad"})
    assert (d.action, d.node_id, d.reason) == (placement_mod.MOVED, "node-a", "holder_unavailable")


def test_place_sticky_wait_queue():
    d = placement_mod.place(request(), [node()], {"k1": "node-a"})
    assert (d.action, d.node_id, d.reason) == (placement_mod.STICKY, "node-a", "holder")
    busy_holder = node(sessions_busy=8)
    other = node("node-b")
    d = placement_mod.place(request(), [busy_holder, other], {"k1": "node-a"})
    assert (d.action, d.node_id, d.reason, d.wait_s) == (
        placement_mod.WAIT,
        "node-a",
        "holder_busy",
        placement_mod.BUSY_HOLDER_WAIT_S,
    )
    d = placement_mod.place(
        request(holder_wait_s=placement_mod.BUSY_HOLDER_WAIT_S),
        [busy_holder, other],
        {"k1": "node-a"},
    )
    assert (d.action, d.node_id, d.reason) == (placement_mod.MOVED, "node-b", "holder_unavailable")
    no_seat = node("node-b", state="bad")
    d = placement_mod.place(
        request(holder_wait_s=placement_mod.BUSY_HOLDER_WAIT_S),
        [busy_holder, no_seat],
        {"k1": "node-a"},
    )
    assert (d.action, d.node_id, d.reason, d.wait_s) == (placement_mod.QUEUE, None, "no_seat", 0.0)
