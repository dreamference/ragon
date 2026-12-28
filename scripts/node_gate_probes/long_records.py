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
import time
from pathlib import Path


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
    for key, value in {
        "event": "start",
        "run": run,
        "candidate": candidate,
        "platform": platform,
        "row": row,
    }.items():
        require(start[key] == value, f"wrong trial {key}")
    stamps = [integer(r, "at", 1) for r in rows]
    require(
        stamps == sorted(stamps) and stamps[0] < stamps[-1] <= time.time(), "invalid trial clock"
    )
    since = int(os.environ["NODE_GATE_TRIAL_SINCE"])
    require(0 < since <= stamps[0], "journal predates the scheduled trial")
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
                if r["event"] == "night" and r["role"] == "candidate"
            ),
            "night outside trial interval",
        )
    return candidate, records, path.parent, stamps[0], stamps[-1]


def grouped(records, *events):
    groups = {name: [] for name in events}
    for record in records:
        groups[record["event"]].append(record)
    require(all(groups.values()), "missing observations")
    return [groups[name] for name in events]


def soak_samples(records):
    (samples,) = grouped(records, "sample")
    duration = samples[-1]["at"] - samples[0]["at"]
    require(duration >= 8 * 3600, "short soak")
    gaps = [b["at"] - a["at"] for a, b in zip(samples, samples[1:], strict=False)]
    require(all(0 < gap <= 120 for gap in gaps), "gap in soak samples")
    starts = [integer(r, "engine_start", 1) for r in samples]
    restarts = sum(a != b for a, b in zip(starts, starts[1:], strict=False))
    tokens = [integer(r, "tokens") for r in samples]
    streams = [integer(r, "streams") for r in samples]
    progressing = all(tokens[i] > tokens[i - 1] for i in range(1, len(samples)) if streams[i] > 0)
    return samples, duration, restarts, streams, progressing
