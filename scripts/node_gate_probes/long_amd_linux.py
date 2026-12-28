"""AMD Linux memory, restart and serving-soak observations."""

from long_records import grouped, healthy, integer, number, require, soak_samples, string

GIB = 1024**3


def memory(records):
    loads, requests, cycles = grouped(records, "load", "request", "watchdog")
    require(len(cycles) == 3, "three watchdog cycles required")
    require(
        all(integer(r, "required_bytes", 1) > integer(r, "available_bytes") for r in loads),
        "load did not exceed memory",
    )
    refused = all(
        integer(r, "exit") != 0 and "insufficient memory" in string(r, "error").lower()
        for r in loads
    )
    require(all(r["pressure"] is True for r in requests), "request outside pressure trial")
    statuses = [integer(r, "status") for r in requests]  # 0 records a dropped request
    identities = [integer(r, "engine_before", 1) for r in cycles]
    require(len(set(identities)) == len(cycles), "duplicate watchdog cycle")
    recovered = all(
        integer(r, "signal") == 9
        and integer(r, "engine_after", 1) != r["engine_before"]
        and integer(r, "health") == 200
        for r in cycles
    )

    def leak(pool):
        return max(
            0, max(integer(r, pool + "_after") - integer(r, pool + "_before") for r in cycles)
        )

    return {
        "short_memory_refused": int(refused),
        "pressure_503_ok": int(all(status == 503 for status in statuses)),
        "freezes": sum(number(r, "heartbeat_gap_s") > 5 for r in cycles),
        "silent_drops": statuses.count(0),
        "watchdog_cycles_pass": int(recovered),
        "os_floor_gb": min(integer(r, "available_bytes") for r in cycles) / GIB,
        "max_leaked_vram_bytes": leak("vram"),
        "max_leaked_gtt_bytes": leak("gtt"),
    }


def restart(records):
    kill, models, unit = records
    require([r["event"] for r in records] == ["kill", "models", "unit"], "incomplete restart trial")
    require(
        integer(kill, "signal") == 9 and integer(kill, "active_requests") > 0,
        "no kill under load",
    )
    return {
        "restart_ok": int(integer(kill, "pid", 1) != integer(models, "pid", 1) and healthy(models)),
        "restart_s": models["at"] - kill["at"],
        "service_enabled": int(string(unit, "stdout") == "enabled"),
    }


def soak(records):
    samples, duration, restarts, streams, progressing = soak_samples(records)
    return {
        "restarts": restarts,
        "soak_ok": int(0 in streams and max(streams) >= 2 and progressing),
    }
