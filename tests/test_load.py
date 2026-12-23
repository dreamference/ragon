"""Group endpoint: load signals, placement ordering, unhealthy handling."""

from dreamference.node.group_endpoint.load import (
    advertised_sidecars,
    load_header,
    load_snapshot,
)
from dreamference.node.group_endpoint.placement import Decision, best_node, place


def node(**over):
    base = {
        "node_id": "node-a",
        "state": "ok",
        "sessions_total": 4,
        "sessions_busy": 1,
        "lru_age_s": 10.0,
        "ttft_ms_p50": 200.0,
        "models": ["m1"],
        "adapters": [],
        "max_context": 8192,
        "hold": None,
    }
    base.update(over)
    return base


REQ = {"key": "k", "model": "m1"}


def test_snapshot_metrics_and_passthrough():
    snap = load_snapshot(
        {
            "now": 100.0,
            "engine_health": "ok",
            "sessions_total": 8,
            "sessions_busy": 3,
            "queue": 2,
            "lru_age_s": 5.5,
            "mem_available_mib": 4096,
            "run": {"heartbeat": 99.0, "kind": "night", "until": 200.0},
            "models": ["m1"],
            "adapters": ("a1",),
            "sidecars": {"images": True, "search": False, "bogus": True},
            "engine": "ragon-serve",
            "platform": "gb10",
            "max_context": 32768,
        }
    )
    assert snap["state"] == "ok"
    assert snap["sessions_total"] == 8
    assert snap["queue"] == 2
    assert snap["mem_available_mib"] == 4096
    assert snap["models"] == ["m1"]
    assert snap["adapters"] == ["a1"]
    assert snap["sidecars"] == ["images"]
    assert snap["engine"] == "ragon-serve"
    assert snap["hold"] == {"kind": "night", "until": 200.0}
    assert load_header(snap) == ("state=ok;sessions=3/8;queue=2;lru=5.5;mem=4096;hold=night@200.0")


def test_snapshot_holds_and_unhealthy_state():
    base = {"now": 100.0}
    assert load_snapshot(base)["state"] == "unhealthy"
    assert (
        load_header(load_snapshot(base))
        == "state=unhealthy;sessions=0/0;queue=0;lru=-;mem=-;hold=none"
    )
    assert (
        load_snapshot({**base, "engine_health": "weird", "operator_drain": True})["hold"]["kind"]
        == "operator"
    )
    stale = {"now": 400.0, "run": {"heartbeat": 100.0}}
    assert load_snapshot(stale)["hold"] is None
    lock = {**stale, "gpu_lock_held": True, "gpu_lock_until": 9.0}
    assert load_snapshot(lock)["hold"] == {"kind": "gpu-lock", "until": 9.0}
    bench = {**base, "run": {"heartbeat": 100.0, "kind": "bench"}}
    assert load_snapshot(bench)["hold"]["kind"] == "bench"
    assert advertised_sidecars(["voice", "voice", 42]) == ["voice"]
    assert advertised_sidecars(None) == []


def test_best_node_ordering_and_tie_break():
    a = node(node_id="node-a", sessions_busy=1)
    b = node(node_id="node-b", sessions_busy=3, lru_age_s=99.0, ttft_ms_p50=10.0)
    assert best_node([a, b], REQ)["node_id"] == "node-a"
    c = node(node_id="node-a", lru_age_s=None, ttft_ms_p50=None)
    d = node(node_id="node-b", lru_age_s=None, ttft_ms_p50=None)
    assert best_node([d, c], REQ)["node_id"] == "node-a"
    assert best_node([d, c], {**REQ, "model": "nope"}) is None


def test_place_unusable_and_unhealthy_nodes():
    ok_a = node(node_id="node-a")
    ok_b = node(node_id="node-b", sessions_busy=0, lru_age_s=1.0)
    held = node(node_id="node-h", hold={"kind": "gpu-lock", "until": 1.0})
    dead = node(node_id="node-x", state="unhealthy")
    assert place(REQ, [held, ok_a, ok_b, dead], {}) == Decision("new", "node-b", "best_score")
    assert place(REQ, [ok_b], {"k": "node-b"}) == Decision("sticky", "node-b", "holder")
    full = node(node_id="node-f", sessions_busy=4, lru_age_s=1.0)
    assert place(
        REQ,
        [full],
        {"k": "node-f"},
    ) == Decision("wait", "node-f", "holder_busy", 5.0)
    assert place(REQ, [full], {}) == Decision("queue", None, "no_seat")
    assert place({**REQ, "adapter": "a2"}, [node(node_id="node-a")], {}) == Decision(
        "refuse", None, "model_not_found"
    )
