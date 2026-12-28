"""Mac pressure, power-cycle and thermal-soak observations."""

import math

from long_records import grouped, healthy, integer, number, require, soak_samples, string


def memory(records):
    pressures, resident = grouped(records, "pressure", "resident")
    require([r["mode"] for r in pressures] == ["load", "kv"], "need load and KV pressure")
    require(resident[-1]["at"] - resident[0]["at"] >= 3600, "missing hour of memory observations")
    for r in pressures:
        integer(r, "engine_pid", 1)
        require(
            isinstance(r["killed"], list)
            and all(type(pid) is int and pid > 0 for pid in r["killed"]),
            "missing kill inventory",
        )
    rss = [integer(r, "bytes") for r in resident]
    return {
        "engine_killed": int(all(r["engine_pid"] in r["killed"] for r in pressures)),
        "desktop_responsive": int(all(integer(r, "desktop_ping_exit") == 0 for r in pressures)),
        "others_killed": sum(pid != r["engine_pid"] for r in pressures for pid in r["killed"]),
        "memory_returned": int(
            all(integer(r, "free_after") >= integer(r, "free_before") for r in pressures)
        ),
        "restart_ok": int(
            all(
                integer(r, "restarted_pid", 1) != r["engine_pid"] and integer(r, "health") == 200
                for r in pressures
            )
        ),
        "memory_growth_gb": max(0, rss[-1] - rss[0]) / 1e9,
    }


def restart(records):
    cut, boot = records
    require(
        cut["event"] == "power-cut"
        and boot["event"] == "boot"
        and cut["relay"] == "off"
        and string(cut, "boot_id") != string(boot, "boot_id"),
        "missing power cycle",
    )
    fv = boot["filevault"]
    require(fv in ("On", "Off") and type(boot["console_session"]) is bool, "missing console state")
    unlocks = integer(boot, "unlocks")
    ok = unlocks == 1 if fv == "On" else unlocks == 0 and boot["auto_login"] is True
    return {
        "power_cut_back": int(healthy(boot) and boot["console_session"] and ok),
        "filevault": fv,
    }


def soak(records):
    samples, duration, restarts, streams, progressing = soak_samples(records)
    require(all(streams[1:]) and progressing, "no sustained serving workload")
    # Include the first sample at or beyond the one-hour boundary even if
    # the sampler has jitter. Gaps across that boundary were checked above.
    boundary = next(
        i for i, sample in enumerate(samples) if sample["at"] - samples[0]["at"] >= 3600
    )
    thermal = samples[: boundary + 1]
    for r in thermal:
        require(
            string(r, "thermal_state") in ("nominal", "fair", "serious", "critical"),
            "unknown thermal state",
        )
    steps = [number(r, "step_ms", minimum=0.000001) for r in thermal]
    drift = (steps[-1] - steps[0]) / steps[0]
    print(f"step-time drift {drift:.6%}, thermal state {thermal[-1]['thermal_state']}")
    return {
        "soak_hours": duration / 3600,
        "restarts": restarts,
        "thermal_minutes": (thermal[-1]["at"] - thermal[0]["at"]) / 60,
        "step_drift_reported": int(math.isfinite(drift)),
    }
