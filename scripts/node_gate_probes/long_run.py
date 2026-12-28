"""Read a completed trial's JSON-lines journal, never a gate .env file.

Set NODE_GATE_RESULTS to the trial archive root and preassign NODE_GATE_RUN_ID
before collecting observations. File: <root>/<run>/<uname -s>/<row>.jsonl.
The first record is start (run, candidate, platform, row); the final finish
record has the observed recorder exit and the count of intervening records.
Every record has an integer UTC Unix timestamp (at). Close the journal only
after flushing the last observation. Row schemas are exercised in
tests/test_node_gate_probes_long.py. The recorder must retain raw measurements
even when they show the trial failed.
"""

import json
import math
import os
import re
import sys
import time
from pathlib import Path

GIB = 1024**3


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def number(record, key, *, minimum=0):
    value = record[key]
    require(
        type(value) in (int, float) and math.isfinite(value) and value >= minimum, f"invalid {key}"
    )
    return value


def integer(record, key, minimum=0):
    value = record[key]
    require(type(value) is int and value >= minimum, f"invalid {key}")
    return value


def string(record, key):
    value = record[key]
    require(isinstance(value, str) and value and value.isprintable(), f"invalid {key}")
    return value


def healthy(record):
    models = record["models"]
    require(isinstance(models, list), "missing model inventory")
    return (
        integer(record, "status") == 200
        and bool(models)
        and all(isinstance(m, str) and m for m in models)
    )


def journal(row, platform):
    run = os.environ["NODE_GATE_RUN_ID"]
    candidate = os.environ["NODE_GATE_CANDIDATE"]
    require(
        re.fullmatch(r"[\w-][\w.-]*", run) and candidate.isprintable(), "invalid trial identity"
    )
    path = Path(os.environ["NODE_GATE_RESULTS"]) / run / platform / (row + ".jsonl")
    with path.open(encoding="utf-8") as source:
        rows = [json.loads(line) for line in source]
    require(len(rows) >= 3 and all(isinstance(r, dict) for r in rows), "incomplete trial")
    start, *records, finish = rows
    for key, value in dict(
        event="start", run=run, candidate=candidate, platform=platform, row=row
    ).items():
        require(start[key] == value, f"wrong trial {key}")
    stamps = [integer(r, "at", 1) for r in rows]
    require(
        stamps == sorted(stamps) and stamps[0] < stamps[-1] <= time.time(), "invalid trial clock"
    )
    require(time.time() - stamps[-1] <= 86400, "trial finished over a day ago")
    require(
        finish["event"] == "finish"
        and integer(finish, "exit") == 0
        and integer(finish, "count") == len(records),
        "unfinished trial",
    )
    if row == "G20":
        require(
            all(
                stamps[0] <= integer(r, "started", 1) < r["at"]
                for r in records
                if r["event"] == "night"
            ),
            "night outside trial interval",
        )
    return candidate, records, path.parent


def grouped(records, *events):
    groups = {name: [] for name in events}
    for record in records:
        groups[record["event"]].append(record)
    require(all(groups.values()), "missing observations")
    return [groups[name] for name in events]


def linux_memory(records):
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

    return dict(
        short_memory_refused=int(refused),
        pressure_503_ok=int(all(status == 503 for status in statuses)),
        freezes=sum(number(r, "heartbeat_gap_s") > 5 for r in cycles),
        silent_drops=statuses.count(0),
        watchdog_cycles_pass=int(recovered),
        os_floor_gb=min(integer(r, "available_bytes") for r in cycles) / GIB,
        max_leaked_vram_bytes=leak("vram"),
        max_leaked_gtt_bytes=leak("gtt"),
    )


def mac_memory(records):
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
    return dict(
        engine_killed=int(all(r["engine_pid"] in r["killed"] for r in pressures)),
        desktop_responsive=int(all(integer(r, "desktop_ping_exit") == 0 for r in pressures)),
        others_killed=sum(pid != r["engine_pid"] for r in pressures for pid in r["killed"]),
        memory_returned=int(
            all(integer(r, "free_after") >= integer(r, "free_before") for r in pressures)
        ),
        restart_ok=int(
            all(
                integer(r, "restarted_pid", 1) != r["engine_pid"] and integer(r, "health") == 200
                for r in pressures
            )
        ),
        memory_growth_gb=max(0, rss[-1] - rss[0]) / 1e9,
    )


def restart(records, platform):
    if platform == "Linux":
        kill, models, unit = records
        require(
            [r["event"] for r in records] == ["kill", "models", "unit"], "incomplete restart trial"
        )
        require(
            integer(kill, "signal") == 9 and integer(kill, "active_requests") > 0,
            "no kill under load",
        )
        return dict(
            restart_ok=int(
                integer(kill, "pid", 1) != integer(models, "pid", 1) and healthy(models)
            ),
            restart_s=models["at"] - kill["at"],
            service_enabled=int(string(unit, "stdout") == "enabled"),
        )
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
    return dict(power_cut_back=int(healthy(boot) and boot["console_session"] and ok), filevault=fv)


def soak(records, platform):
    (samples,) = grouped(records, "sample")
    duration = samples[-1]["at"] - samples[0]["at"]
    require(duration >= 8 * 3600, "short soak")
    gaps = [b["at"] - a["at"] for a, b in zip(samples, samples[1:])]
    require(all(0 < gap <= 120 for gap in gaps), "gap in soak samples")
    starts = [integer(r, "engine_start", 1) for r in samples]
    restarts = sum(a != b for a, b in zip(starts, starts[1:]))
    tokens = [integer(r, "tokens") for r in samples]
    streams = [integer(r, "streams") for r in samples]
    progressing = all(tokens[i] > tokens[i - 1] for i in range(1, len(samples)) if streams[i] > 0)
    if platform == "Linux":
        return dict(
            restarts=restarts, soak_ok=int(0 in streams and max(streams) >= 2 and progressing)
        )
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
    return dict(
        soak_hours=duration / 3600,
        restarts=restarts,
        thermal_minutes=(thermal[-1]["at"] - thermal[0]["at"]) / 60,
        step_drift_reported=int(math.isfinite(drift)),
    )


def main(row, platform):
    require(platform in ("Linux", "Darwin"), "unsupported node platform")
    candidate, records, archive = journal(row, platform)
    if row == "G15":
        values = (
            dict(candidate=candidate, **linux_memory(records))
            if platform == "Linux"
            else mac_memory(records)
        )
    elif row == "G16":
        values = restart(records, platform)
    elif row == "G19":
        values = soak(records, platform)
    elif row == "G20":
        from long_night import night

        values = night(records, platform, candidate, archive)
    else:
        raise ValueError("unknown row")
    for key, value in values.items():
        # Both gates accept fixed-point decimal numbers only.
        if isinstance(value, float):
            value = format(value, ".15f").rstrip("0").rstrip(".")
        print(f"{key}={value}")


if __name__ == "__main__":
    try:
        main(*sys.argv[1:])
    except (OSError, ValueError, TypeError, KeyError, OverflowError) as error:
        sys.exit(f"{sys.argv[1]}: cannot measure finished trial: {error}")
