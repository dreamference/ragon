"""Collect one exclusive phase, or verify and print the complete paper inputs."""

import argparse
import contextlib
import sqlite3
import hashlib
import json
import re
import sys
import time
from pathlib import Path

import power
import replay
import summarize


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def identity(path):
    data = json.loads(path.read_text())
    for key in (
        "image_sha256",
        "weights_sha256",
        "drafter_sha256",
        "sparse_sha256",
        "corpus_sha256",
    ):
        if not re.fullmatch("[0-9a-f]{64}", data[key]):
            raise ValueError("missing digest: " + key)
    if not re.fullmatch("[0-9a-f]{40}", data["kit_head"]):
        raise ValueError("missing kit commit")
    if data["machine"] != "DGX Spark" or not all(
        data[k] for k in ("model", "release", "meter_id", "launch_argv", "sessions", "batch")
    ):
        raise ValueError("missing rig identity")
    if not 0 < data["close_utc"] - data["open_utc"] <= 12 * 3600:
        raise ValueError("invalid booking interval")
    return data


def complete(path, paths, identity_sha):
    (path / "complete.json").write_text(
        json.dumps({"identity": identity_sha, "raw": {p.name: digest(p) for p in paths}})
    )


def collect(args, data, identity_sha):
    if not data["open_utc"] <= time.time() < data["close_utc"]:
        raise ValueError("outside booking")
    base = args.out / args.phase
    base.mkdir()
    with replay.request(args.server, "/v1/models") as response:
        if [m["id"] for m in json.load(response)["data"]] != [data["model"]]:
            raise ValueError("released model is not resident")
    corpus = replay.load_corpus(args.corpus, data["corpus_sha256"])
    with contextlib.ExitStack() as stack:
        paths = [base / "turns.jsonl"]
        turns = replay.Journal(paths[0])
        stack.callback(turns.close)
        clients = replay.Clients(corpus, args.server, data["model"], turns)
        if args.phase == "curve":
            replay.curve(clients)
        else:
            paths.append(base / "watts.jsonl")
            watts = replay.Journal(paths[-1])
            stack.callback(watts.close)
            power.hour(clients, args.phase, args.meter, data["meter_id"], watts)
    summary = phase_summary(args.phase, paths, data)
    (base / "table.json").write_text(json.dumps(summary, indent=2, allow_nan=False))
    complete(base, paths, identity_sha)


def phase_summary(phase, paths, data):
    raw = [[json.loads(line) for line in path.read_text().splitlines()] for path in paths]
    for journal in raw:
        for row in journal:
            finish = row["utc"] + (summarize.elapsed(row) if "end" in row else 0)
            if not data["open_utc"] <= row["utc"] <= finish <= data["close_utc"]:
                raise ValueError("record outside booking")
    if phase == "curve":
        return {**summarize.seats(raw[0]), "start_utc": min(r["utc"] for r in raw[0])}
    return summarize.power(raw[1], phase, data["meter_id"], raw[0])


def report(out, data, identity_sha):
    before = (out / "before.txt").read_bytes()
    if not before.strip() or before != (out / "after.txt").read_bytes():
        raise ValueError("production restoration differs from snapshot")
    hours = {}
    for phase in ("curve", *power.LOAD):
        base = out / phase
        receipt = json.loads((base / "complete.json").read_text())
        paths = ["turns.jsonl"] if phase == "curve" else ["turns.jsonl", "watts.jsonl"]
        if receipt != {"identity": identity_sha, "raw": {p: digest(base / p) for p in paths}}:
            raise ValueError("identity or raw journal differs in " + phase)
        summary = phase_summary(phase, [base / p for p in paths], data)
        if phase == "curve":
            result = summary
        else:
            hours[phase] = summary
    if (
        not hours["idle"]["end_utc"]
        < hours["one"]["start_utc"]
        < hours["one"]["end_utc"]
        < hours["several"]["start_utc"]
        < hours["several"]["end_utc"]
        < result["start_utc"]
    ):
        raise ValueError("power windows overlap or out of order")
    return dict(identity=data, curve=result, wall=hours, annual=summarize.annual(hours))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phase", choices=["curve", *power.LOAD, "report"])
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--identity", type=Path, required=True)
    parser.add_argument("--server")
    parser.add_argument("--meter")
    parser.add_argument("--corpus", type=Path)
    args = parser.parse_args()
    args.out.mkdir(exist_ok=True)
    with contextlib.closing(sqlite3.connect(args.out / "lock.sqlite3", timeout=0)) as lock:
        lock.execute("BEGIN EXCLUSIVE")
        ident = identity(args.identity)
        stamp = digest(args.identity)
        if args.phase == "report":
            print(json.dumps(report(args.out, ident, stamp), indent=2, allow_nan=False))
        else:
            if not (args.server and args.corpus and (args.phase == "curve" or args.meter)):
                parser.error("collection requires --server, --corpus and, for power, --meter")
            collect(args, ident, stamp)


if __name__ == "__main__":
    try:
        main()
    except (
        OSError,
        sqlite3.Error,
        ValueError,
        TypeError,
        KeyError,
        IndexError,
        RuntimeError,
    ) as error:
        sys.exit(f"invalid or incomplete measurement: {error}")
