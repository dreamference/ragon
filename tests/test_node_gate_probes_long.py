"""Feed completed run records through the same fixed executable used by the gate."""

import hashlib
import json
import os
import subprocess
import time
from pathlib import Path

import pytest

pytestmark = pytest.mark.skipif(os.name == "nt", reason="POSIX node gate probes")

ROOT = Path(__file__).resolve().parents[1]
CANDIDATE = "1" * 40
GIB = 1024**3


def observations(row, platform):
    if row == "G15" and platform == "Linux":
        return (
            [
                {
                    "event": "load",
                    "available_bytes": GIB,
                    "required_bytes": 2 * GIB,
                    "exit": 1,
                    "error": "insufficient memory",
                },
                {"event": "request", "status": 503, "pressure": True},
                *[
                    {
                        "event": "watchdog",
                        "engine_before": 10 + i,
                        "engine_after": 20 + i,
                        "signal": 9,
                        "health": 200,
                        "heartbeat_gap_s": 1,
                        "available_bytes": 9 * GIB,
                        "vram_before": 50,
                        "vram_after": 55,
                        "gtt_before": 20,
                        "gtt_after": 28,
                    }
                    for i in range(3)
                ],
            ],
            "max_leaked_vram_bytes",
            "5",
        )
    if row == "G15":
        return (
            [
                *[
                    {
                        "event": "pressure",
                        "mode": m,
                        "engine_pid": 12,
                        "killed": [12],
                        "desktop_ping_exit": 0,
                        "free_before": 500,
                        "free_after": 520,
                        "health": 200,
                        "restarted_pid": 13,
                    }
                    for m in ("load", "kv")
                ],
                {"event": "resident", "bytes": GIB},
                {"event": "resident", "bytes": GIB + 10**9},
            ],
            "memory_growth_gb",
            "1",
        )
    if row == "G16" and platform == "Linux":
        return (
            [
                {"event": "kill", "pid": 42, "signal": 9, "active_requests": 1},
                {"event": "models", "pid": 45, "status": 200, "models": ["served"]},
                {"event": "unit", "stdout": "enabled"},
            ],
            "restart_s",
            "10",
        )
    if row == "G16":
        return (
            [
                {"event": "power-cut", "boot_id": "boot-a", "relay": "off"},
                {
                    "event": "boot",
                    "boot_id": "boot-b",
                    "filevault": "Off",
                    "auto_login": True,
                    "console_session": True,
                    "unlocks": 0,
                    "models": ["served"],
                    "status": 200,
                },
            ],
            "power_cut_back",
            "1",
        )
    if row == "G19":
        return (
            [
                {
                    "event": "sample",
                    "engine_start": 3,
                    "tokens": i * 12,
                    "step_ms": 20 + i / 500,
                    "thermal_state": "nominal",
                    "streams": 0 if i == 0 else 2,
                }
                for i in range(481)
            ],
            "restarts",
            "0",
        )
    return night_observations(platform)


def night_observations(platform):
    tasks = [
        s
        for s in (ROOT / "docs/dev/swe-bench/verified357-1.txt").read_text().splitlines()
        if s and not s.startswith("#")
    ]
    counts = (3, 5) if platform == "Linux" else (1, 1)
    runs = [
        {
            "event": "night",
            "role": role,
            "run": f"{role}-{i}",
            "harness": "gb10",
            "image_digest": "sha256:" + "3" * 64,
            "checkpoint": "fixture-checkpoint",
            "server": platform if role == "candidate" else "gb10",
            "build": CANDIDATE if role == "candidate" else "2" * 40,
            "results": {task: {"resolved": j < 20} for j, task in enumerate(tasks)},
            "calls": [{"parse_exit": 0} for _ in tasks],
        }
        for role, n in zip(("candidate", "reference"), counts, strict=False)
        for i in range(n)
    ]
    if platform == "Linux":
        runs.append(
            {"event": "structured-server", "tests": [{"name": "schema", "outcome": "passed"}]}
        )
        return runs, "c1_run2_resolved", "20"
    return runs, "mac_resolved", "20"


def save(archive, name, data):
    artifact = archive / name
    artifact.parent.mkdir(exist_ok=True)
    artifact.write_bytes(data)
    return {"path": name, "sha256": hashlib.sha256(data).hexdigest()}


def save_nights(archive, body, spacing):
    for record in body:
        if record["event"] == "structured-server":
            record.pop("tests")
            record["junit"] = save(
                archive, "structured.xml", b'<testsuite><testcase name="schema"/></testsuite>'
            )
        else:
            record["started"] = record["at"] - spacing
            record["grading"] = save(
                archive,
                record["run"] + "/grading.json",
                json.dumps({"results": record.pop("results")}).encode(),
            )
            record["call_log"] = save(
                archive,
                record["run"] + "/calls.jsonl",
                b"".join(json.dumps(c).encode() + b"\n" for c in record.pop("calls")),
            )


def failed_measurements(row, platform, archive, body):
    changed = [dict(record) for record in body]
    if row == "G15" and platform == "Linux":
        changed[-1]["vram_after"] += 2 * GIB
        failed_key, measured = "max_leaked_vram_bytes", 2 * GIB + 5
    elif row == "G15":
        changed[0]["killed"] = [12, 56]
        failed_key, measured = "others_killed", 1
    elif row == "G16" and platform == "Linux":
        changed[1]["pid"] = changed[0]["pid"]
        failed_key, measured = "restart_ok", 0
    elif row == "G16":
        changed[1]["unlocks"] = 1
        failed_key, measured = "power_cut_back", 0
    elif row == "G19":
        changed[-1]["engine_start"] += 1
        failed_key, measured = "restarts", 1
    else:
        for record in changed:
            if record.get("role") != "candidate":
                continue
            name = record["grading"]["path"]
            data = json.loads((archive / name).read_bytes())
            for grade in data["results"].values():
                grade["resolved"] = False
            record["grading"] = save(archive, name, json.dumps(data).encode())
        failed_key, measured = ("c1_mcnemar_p" if platform == "Linux" else "mcnemar_p"), 0.5**20
    return changed, failed_key, measured


@pytest.mark.parametrize("platform", ["Linux", "Darwin"])
@pytest.mark.parametrize("row", ["G15", "G16", "G19", "G20"])
def test_finished_run(tmp_path, row, platform):
    records, key, expected = observations(row, platform)
    end = int(time.time()) - 1
    spacing = {"G15": 3600, "G16": 10, "G19": 60, "G20": 3600}[row]
    start = end - (len(records) - 1) * spacing
    header = {
        "event": "start",
        "at": start - spacing if row == "G20" else start,
        "candidate": CANDIDATE,
        "run": "trial",
        "platform": platform,
        "row": row,
    }
    body = [dict(**record, at=start + i * spacing) for i, record in enumerate(records)]
    footer = {"event": "finish", "at": end, "count": len(body), "exit": 0}
    archive = tmp_path / "trial" / platform
    archive.mkdir(parents=True)
    path = archive / f"{row}.jsonl"

    if row == "G20":
        save_nights(archive, body, spacing)
    uname = tmp_path / "uname"
    uname.write_text(f"#!/bin/sh\necho {platform}\n")
    uname.chmod(0o755)
    env = dict(
        os.environ,
        PATH=f"{tmp_path}:{os.environ['PATH']}",
        NODE_GATE_RUN_ID="trial",
        NODE_GATE_CANDIDATE=CANDIDATE,
        NODE_GATE_RESULTS=str(tmp_path),
        NODE_GATE_TRIAL_SINCE=str(header["at"]),
    )

    def probe(lines):
        path.write_text("".join(json.dumps(line) + "\n" for line in lines))
        return subprocess.run(
            ["bash", ROOT / "scripts/node_gate_evidence.sh", "record", tmp_path / "evidence", row],
            env=env,
            capture_output=True,
        )

    result = probe([header, *body, footer])
    assert result.returncode == 0, result.stderr

    def metrics():
        return dict(
            line.split("=", 1)
            for line in (tmp_path / "evidence" / f"{row}.out").read_text().splitlines()
            if "=" in line
        )

    assert float(metrics()[key]) == float(expected)

    # Realistic negative measurements must reach the gate, including readable
    # failures for which a probe legitimately exits zero.
    grades = {f: f.read_bytes() for f in archive.glob("*/grading.json")}
    changed, failed_key, measured = failed_measurements(row, platform, archive, body)
    assert probe([header, *changed, footer]).returncode == 0
    assert float(metrics()[failed_key]) == pytest.approx(measured)
    for f, data in grades.items():
        f.write_bytes(data)
    stale = [dict(line, at=line["at"] - 86401) for line in [header, *body, footer]]
    for broken in (
        stale,
        [header, *body],
        [dict(header, candidate="old"), *body, footer],
        [dict(header, run="earlier"), *body, footer],
        [header, *body[:-1], {"event": "missing", "at": end}, footer],
    ):
        assert probe(broken).returncode != 0
    if row == "G20":
        (archive / body[0]["grading"]["path"]).write_text('{"results":{}}')
        assert probe([header, *body, footer]).returncode != 0
