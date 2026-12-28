"""Read the AMD serving gate's native run/, cycles/ and result.json archive."""

import json
from datetime import datetime
from pathlib import Path

from long_records import integer, number, require, string

REQUEST_KIND = "request"


def read(path):
    with path.open(encoding="utf-8") as source:
        return json.load(source)


def lines(path):
    with path.open(encoding="utf-8") as source:
        for line in source:
            yield json.loads(line)


class Gate4:
    def __init__(self, records, archive, candidate, start, end):
        (record,) = records
        require(record["event"] == "gate4", "missing serving gate archive")
        self.root = (archive / string(record, "directory")).resolve()
        require(archive.resolve() in self.root.parents, "serving archive outside trial")
        self.start, self.end = start, end
        summary = read(self.root / "run/summary.json")
        written = datetime.fromisoformat(summary["written"].replace("Z", "+00:00"))
        require(
            written.tzinfo is not None and start <= written.timestamp() < end + 1,
            "serving summary outside trial",
        )
        require(
            summary["platform"] == "strix_linux" and summary["build"]["commit"] == candidate,
            "wrong serving build or platform",
        )
        require(
            summary["complete"] is True and integer(summary, "repetitions") == 3,
            "incomplete serving gate",
        )
        self.records = summary["records"]
        self.result = read(self.root / "result.json")
        require(integer(self.result, "gate_exit") == 0, "serving gate exited unsuccessfully")

    def step(self, rep, step):
        data = read(self.root / "run" / f"rep{rep}" / f"{step}.json")
        require(
            data["done"] is True and integer(data, "rep") == rep and data["step"] == step,
            f"incomplete {step}, repetition {rep}",
        )
        (indexed,) = [r for r in self.records[step] if r["rep"] == rep]
        require(
            all(indexed[k] == v for k, v in data.items()),
            "step does not match the candidate summary",
        )
        return data

    def samples(self, path):
        previous = None
        for sample in lines(path):
            timestamp = number(sample, "t")
            require(
                self.start <= timestamp < self.end + 1
                and (previous is None or timestamp >= previous),
                "stale or unordered samples",
            )
            previous = timestamp
            yield sample
        require(previous is not None, "empty sampler trace")

    def requests(self, rep, directory, expected):
        path = self.root / "run" / f"rep{rep}" / directory / "requests.jsonl"
        rows = lines(path)
        head = next(rows, None)
        require(
            head and head["header"] is True and self.start <= number(head, "t") < self.end + 1,
            "missing current request header",
        )
        seen = set()
        dropped = 0
        for row in rows:
            if row.get("kind") != REQUEST_KIND:
                continue
            key = f"{string(row, 'id')}#{integer(row, 'rep')}"
            require(
                key not in seen
                and self.start <= number(row, "t0") <= number(row, "t_end") < self.end + 1,
                "duplicate or stale request",
            )
            seen.add(key)
            if (
                directory == "P2+P4"
                and "503" in str(row["error"])
                and "host_memory_low" in str(row["error"])
            ):
                continue
            if (
                row["error"]
                or row["status"] not in ("completed", "incomplete")
                or not integer(row, "out")
            ):
                dropped += 1
        require(seen == expected and seen, "incomplete request inventory")
        return integer(head, "streams", 1), dropped


def memory(trial):
    refused, pressure, cycles_ok = True, True, True
    leaks = {"vram_used": 0, "gtt_used": 0}
    floor = None
    freezes = drops = 0
    sample_paths = [trial.root / "run/samples.jsonl"]
    seen_steps = set()
    for rep in range(1, 4):
        folder = trial.root / "cycles" / str(rep)
        cycle = read(folder / "result.json")
        require(
            integer(cycle, "cycle") == rep
            and cycle["image"] == string(trial.result, "image")
            and cycle["boot_id"] == string(trial.result, "boot_id"),
            "foreign watchdog cycle",
        )
        cycles_ok &= (
            integer(cycle, "exit") == 137
            and cycle["oom_killed"] is False
            and bool(string(cycle["trip"], "reason"))
            and string(cycle["before_trip"], "text_sha256")
            == string(cycle["after_restart"], "text_sha256")
        )
        for phase in ("killed", "stopped"):
            release = read(folder / f"{phase}.json")
            before, after = release["baseline"], release["after"]
            require(before and before.keys() == after.keys(), "incomplete device inventory")
            for card in before:
                for pool in leaks:
                    leaks[pool] = max(
                        leaks[pool], integer(after[card], pool) - integer(before[card], pool)
                    )
        sample_paths.append(folder / "samples.jsonl")
        refusals = trial.step(rep, "P1")["refusals"]
        require(
            len(refusals) == 2
            and {r["case"] for r in refusals}
            == {"sessions-beyond-device", "pool-larger-than-host"},
            "missing short-memory load",
        )
        refused &= all(
            integer(r, "exit") == 3
            and r["loading_seen"] is False
            and "refused" in string(r, "reason")
            for r in refusals
        )
        p2 = trial.step(rep, "P2")
        probe = p2["probe"]
        pressure &= (
            integer(probe, "status") == 503
            and probe["code"] == "host_memory_low"
            and integer(p2, "streams_across_pressure") > 0
        )
        expected = set(trial.step(rep, "L1")["outputs"])
        _, lost = trial.requests(rep, "P2+P4", expected)
        drops += lost
    for path in sample_paths:
        for sample in trial.samples(path):
            available = number(sample, "mem_available_mb")
            floor = available if floor is None else min(floor, available)
            freezes += number(sample, "gap_s") > 30
            if path == sample_paths[0]:
                seen_steps.add(string(sample, "step"))
    require(
        all(f"P2#{rep}" in seen_steps or f"P2+P4#{rep}" in seen_steps for rep in range(1, 4)),
        "no pressure samples for a repetition",
    )
    return {
        "short_memory_refused": int(refused),
        "pressure_503_ok": int(pressure),
        "freezes": freezes,
        "silent_drops": drops,
        "watchdog_cycles_pass": int(cycles_ok),
        "os_floor_gb": floor / 1024,
        "max_leaked_vram_bytes": leaks["vram_used"],
        "max_leaked_gtt_bytes": leaks["gtt_used"],
    }


def soak(trial):
    intervals = {}
    elapsed = 0
    previous = None
    for sample in trial.samples(trial.root / "run/samples.jsonl"):
        if previous is not None and 0 <= sample["t"] - previous <= 30:
            elapsed += sample["t"] - previous
        previous = sample["t"]
        label = string(sample, "step")
        if label.startswith("L4-idle#"):
            begin, last = intervals.get(label, (sample["t"], sample["t"]))
            require(
                sample["t"] - last <= 30 and number(sample, "gap_s") <= 30, "gap in L4-idle samples"
            )
            intervals[label] = begin, sample["t"]
    require(elapsed >= 8 * 3600, "missing eight hours of serving gate samples")
    restarts = 0
    ok = True
    for rep in range(1, 4):
        l4 = trial.step(rep, "L4")
        begin, last = intervals[f"L4-idle#{rep}"]
        require(number(l4, "idle_s") >= 3600 and last - begin >= 3599, "missing measured idle hour")
        restarts += l4["server"]["exit"] is not None
        expected = set(trial.step(rep, "L1")["outputs"])
        for count in (4, 8, 16):
            for temperature in ("cold", "warm"):
                name = f"L2-{count}-{temperature}"
                step = trial.step(rep, name)
                streams, dropped = trial.requests(rep, name, expected)
                require(streams == count, "wrong stream count")
                restarts += step["server"]["exit"] is not None
                ok &= not dropped and integer(step, "exit") == 0
    return {"restarts": restarts, "soak_ok": int(ok)}
