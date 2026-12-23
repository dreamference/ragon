"""Group endpoint: load signals and unhealthy handling."""

from dreamference.node.group_endpoint.load import (
    advertised_sidecars,
    load_header,
    load_snapshot,
)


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
