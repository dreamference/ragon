"""Feed completed run records through the same fixed executable used by the gate."""

import hashlib
import json
import os
import subprocess
import time
from datetime import UTC, datetime
from pathlib import Path

import pytest

pytestmark = pytest.mark.skipif(os.name == "nt", reason="POSIX node gate probes")

ROOT = Path(__file__).resolve().parents[1]
CANDIDATE = "1" * 40
GIB = 1024**3


def observations(row, platform):
    if platform == "Linux" and row in ("G15", "G19"):
        key, value = ("restarts", "0") if row == "G19" else ("max_leaked_vram_bytes", "5")
        return [{"event": "gate4", "directory": "serving"}], key, value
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
            record["call_count"] = len(record["calls"])
            record["call_log"] = save(
                archive,
                record["run"] + "/calls.jsonl",
                b"".join(json.dumps(c).encode() + b"\n" for c in record.pop("calls")),
            )


def native_step(root, manifest, rep, step, **measurements):
    data = {"done": True, "step": step, "rep": rep, **measurements}
    manifest.setdefault(step, []).append(data)
    path = root / "run" / f"rep{rep}" / f"{step}.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data))


def native_requests(root, rep, name, streams, at):
    directory = root / "run" / f"rep{rep}" / name
    directory.mkdir()
    rows = [
        {"header": True, "streams": streams, "t": at},
        {
            "kind": "request",
            "id": "turn",
            "rep": 0,
            "t0": at,
            "t_end": at + 1,
            "error": None,
            "status": "completed",
            "out": 10,
        },
        {"timeline": [{"t": at, "mem_available_mb": 10000}]},
        {"summary": True, "streams": streams, "requests": 1, "errors": 0},
    ]
    (directory / "requests.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))


def native_cycle(root, rep, at):
    cycle = root / "cycles" / str(rep)
    cycle.mkdir(parents=True)
    output = {"text_sha256": "a" * 64}
    (cycle / "result.json").write_text(
        json.dumps(
            {
                "cycle": rep,
                "image": "fixture",
                "boot_id": "boot",
                "exit": 137,
                "oom_killed": False,
                "trip": {"reason": "avg60"},
                "before_trip": output,
                "after_restart": output,
            }
        )
    )
    release = {
        "baseline": {"card0": {"vram_used": 10, "gtt_used": 20}},
        "after": {"card0": {"vram_used": 15, "gtt_used": 25}},
    }
    for name in ("killed", "stopped"):
        (cycle / (name + ".json")).write_text(json.dumps(release))
    (cycle / "samples.jsonl").write_text(
        json.dumps({"t": at, "gap_s": 1, "mem_available_mb": 12000})
    )


def native_memory(root, manifest, rep, at):
    native_cycle(root, rep, at)
    refusals = [
        {"case": c, "exit": 3, "loading_seen": False, "reason": "refused to start: short by 8 MiB"}
        for c in ("sessions-beyond-device", "pool-larger-than-host")
    ]
    native_step(root, manifest, rep, "P1", refusals=refusals)
    native_step(
        root,
        manifest,
        rep,
        "P2",
        probe={"status": 503, "code": "host_memory_low"},
        streams_across_pressure=3,
    )
    native_requests(root, rep, "P2+P4", 4, at)


def native_soak(root, manifest, rep, at):
    native_step(root, manifest, rep, "L4", idle_s=3600, server={"exit": None})
    for count in (4, 8, 16):
        for temperature in ("cold", "warm"):
            name = f"L2-{count}-{temperature}"
            native_step(root, manifest, rep, name, exit=0, server={"exit": None})
            native_requests(root, rep, name, count, at)


def save_serving(archive, row, start, end):
    root = archive / "serving"
    manifest = {}
    for rep in range(1, 4):
        native_step(root, manifest, rep, "L1", outputs={"turn#0": "a" * 64})
        if row == "G15":
            native_memory(root, manifest, rep, start + rep)
        else:
            native_soak(root, manifest, rep, start + rep)
    samples = []
    for offset in range(0, end - start + 1, 10):
        rep = min(3, offset // 9600 + 1)
        within_rep = offset % 9600
        if row == "G15":
            phase = "P2"
        elif offset < 28800 and within_rep in (0, 3620):
            phase = "L4"
        elif offset < 28800 and 10 <= within_rep <= 3610:
            phase = "L4-idle"
        else:
            phase = "L2-4-cold"
        samples.append(
            {"t": start + offset, "gap_s": 10, "mem_available_mb": 10000, "step": f"{phase}#{rep}"}
        )
    (root / "run/samples.jsonl").write_text("".join(json.dumps(r) + "\n" for r in samples))
    (root / "result.json").write_text(
        json.dumps({"gate_exit": 0, "image": "fixture", "boot_id": "boot"})
    )
    (root / "run/summary.json").write_text(
        json.dumps(
            {
                "platform": "strix_linux",
                "build": {"commit": CANDIDATE},
                "written": datetime.fromtimestamp(end, UTC).isoformat(),
                "repetitions": 3,
                "complete": True,
                "records": manifest,
            }
        )
    )


def corrupt_serving(archive, row):
    root = archive / "serving"
    if row == "G15":
        path = root / "cycles/3/killed.json"
        release = json.loads(path.read_text())
        release["after"]["card0"]["vram_used"] += 2 * GIB
        path.write_text(json.dumps(release))
        return "max_leaked_vram_bytes", 2 * GIB + 5
    path = root / "run/rep3/L4.json"
    rec = json.loads(path.read_text())
    rec["server"]["exit"] = 137
    path.write_text(json.dumps(rec))
    summary_path = root / "run/summary.json"
    summary = json.loads(summary_path.read_text())
    summary["records"]["L4"][2] = rec
    summary_path.write_text(json.dumps(summary))
    return "restarts", 1


def failed_measurements(row, platform, archive, body):
    changed = [dict(record) for record in body]
    if platform == "Linux" and row in ("G15", "G19"):
        failed_key, measured = corrupt_serving(archive, row)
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
    serving = platform == "Linux" and row in ("G15", "G19")
    if serving:
        start = end - 8 * 3600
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

    if serving:
        body[0]["at"] = end
        save_serving(archive, row, start, end)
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
