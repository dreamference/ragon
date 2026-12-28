"""Feed completed run records through the same fixed executable used by the gate."""

import json
import os
import subprocess
import time
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
CANDIDATE = "1" * 40
GIB = 1024**3


def observations(row, platform):
    if row == "G15" and platform == "Linux":
        return [
            dict(event="load", available_bytes=GIB, required_bytes=2 * GIB, exit=1,
                 error="insufficient memory"),
            dict(event="request", status=503, pressure=True),
            *[dict(event="watchdog", engine_before=10+i, engine_after=20+i, signal=9,
                   health=200, heartbeat_gap_s=1, available_bytes=9*GIB,
                   vram_before=50, vram_after=55, gtt_before=20, gtt_after=28)
              for i in range(3)],
        ], "max_leaked_vram_bytes", "5"
    if row == "G15":
        return [
            *[dict(event="pressure", mode=m, engine_pid=12, killed=[12],
                   desktop_ping_exit=0, free_before=500, free_after=520, health=200,
                   restarted_pid=13) for m in ("load", "kv")],
            dict(event="resident", bytes=GIB), dict(event="resident", bytes=GIB*2),
        ], "memory_growth_gb", "1"
    if row == "G16" and platform == "Linux":
        return [dict(event="kill", pid=42, signal=9, active_requests=1),
                dict(event="models", pid=45, status=200, models=["served"]),
                dict(event="unit", stdout="enabled")], "restart_s", "10"
    if row == "G16":
        return [dict(event="power-cut", boot_id="boot-a", relay="off"),
                dict(event="boot", boot_id="boot-b", filevault="Off", auto_login=True,
                     console_session=True, unlocks=0, models=["served"], status=200)
                ], "power_cut_back", "1"
    if row == "G19":
        return [dict(event="sample", engine_start=3, tokens=i*12, step_ms=20+i/500,
                     thermal_state="nominal", streams=0 if i==0 else 2)
                for i in range(481)], "restarts", "0"
    tasks = [s for s in (ROOT/"docs/dev/swe-bench/verified357-1.txt").read_text().splitlines()
             if s and not s.startswith("#")]
    counts = (3, 5) if platform == "Linux" else (1, 1)
    runs = [dict(event="night", role=role, run=f"{role}-{i}", harness="gb10",
                 server=platform if role=="candidate" else "gb10",
                 build=CANDIDATE if role=="candidate" else "2"*40,
                 results={task: {"resolved": j < 20} for j,task in enumerate(tasks)},
                 calls=[{"parse_exit":0} for _ in tasks])
            for role,n in zip(("candidate","reference"),counts) for i in range(n)]
    if platform == "Linux":
        runs.append(dict(event="structured-server", tests=[dict(name="schema", outcome="passed")]))
        return runs, "c1_run2_resolved", "20"
    return runs, "mac_resolved", "20"


@pytest.mark.parametrize("platform", ["Linux", "Darwin"])
@pytest.mark.parametrize("row", ["G15", "G16", "G19", "G20"])
def test_finished_run(tmp_path, row, platform):
    records, key, expected = observations(row, platform)
    end = int(time.time()) - 1
    spacing = {"G15":3600, "G16":10, "G19":60, "G20":3600}[row]
    start = end - (len(records)-1)*spacing
    header = dict(event="start", at=start, candidate=CANDIDATE, run="trial",
                  platform=platform, row=row)
    body = [dict(**record, at=start+i*spacing) for i,record in enumerate(records)]
    footer = dict(event="finish", at=end, count=len(body), exit=0)
    archive = tmp_path / "trial" / platform
    archive.mkdir(parents=True)
    path = archive / f"{row}.jsonl"
    uname = tmp_path / "uname"
    uname.write_text(f"#!/bin/sh\necho {platform}\n")
    uname.chmod(0o755)
    env = dict(os.environ, PATH=f"{tmp_path}:{os.environ['PATH']}", NODE_GATE_RUN_ID="trial",
               NODE_GATE_CANDIDATE=CANDIDATE, NODE_GATE_RESULTS=str(tmp_path))

    def probe(lines):
        path.write_text("".join(json.dumps(line)+"\n" for line in lines))
        return subprocess.run(["bash", ROOT/"scripts/node_gate_evidence.sh", "record",
                               tmp_path/"evidence", row], env=env, capture_output=True)

    result = probe([header,*body,footer])
    assert result.returncode == 0, result.stderr
    value = dict(line.split("=",1) for line in (tmp_path/"evidence"/f"{row}.out").read_text().splitlines())[key]
    assert float(value) == float(expected)
    for broken in ([header,*body], [dict(header,candidate="old"),*body,footer],
                   [dict(header,run="earlier"),*body,footer],
                   [header,*body[:-1],dict(event="missing",at=end),footer]):
        assert probe(broken).returncode != 0
