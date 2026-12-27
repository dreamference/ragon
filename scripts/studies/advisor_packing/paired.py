"""Report paired token agreement and decode throughput at each advisor effort."""

import hashlib
import json
import math
import sys
from pathlib import Path

BF16 = "bf16"
W8 = "w8"
CHUNK = 512
SPLIT = 24
LAYERS = 45
EXHAUSTED = "max_new"
STOP = "stop"
STAGE_CUTS = "stage_cuts"


def answers(path: Path, binary: Path, prompts: dict) -> tuple[dict, dict]:
    """Read exactly one successful answer for every pinned render from one build."""
    with binary.open("rb") as stream:
        build = hashlib.file_digest(stream, "sha256").hexdigest()
    rows = {}
    identity = None
    with path.open() as stream:
        for line in stream:
            row = json.loads(line)
            key = row["prompt_id"], row["effort"]
            run = row["run"]
            if run["build"] != build or (identity is not None and run != identity):
                raise ValueError(f"{path}: wrong binary or mixed run")
            identity = run
            if key not in prompts or key in rows or row["prompt_sha256"] != prompts[key]:
                raise ValueError(f"{path}: wrong or repeated prompt {key}")
            ids = row["ids"]
            expected_budget = {"low": 2048, "high": 4096}[key[1]]
            if (
                row["max_new"] != expected_budget
                or not isinstance(ids, list)
                or not 0 < len(ids) <= expected_budget
                or row["end"] not in {STOP, EXHAUSTED}
                or (row["end"] == EXHAUSTED and len(ids) != expected_budget)
            ):
                raise ValueError(f"{path}: incomplete or wrong-budget answer for {key}")
            if row["end"] == STOP and ids[-1] not in run["stop"]:
                raise ValueError(f"{path}: missing stop token for {key}")
            ms = row["decode_ms"]
            if not math.isfinite(ms) or ms < 0 or (len(ids) > 1 and ms == 0):
                raise ValueError(f"{path}: invalid decode duration for {key}")
            rows[key] = (ids, ms)
    if rows.keys() != prompts.keys() or identity is None:
        raise ValueError(f"{path}: missing answers")
    return rows, identity


def compare(
    prompts_file: Path, baseline_bin: Path, baseline: Path, candidate_bin: Path, candidate: Path
) -> bool:
    """Compare the same checkpoint and budgets; report speeds for the actual stage layout."""
    with prompts_file.open() as stream:
        records = [json.loads(line) for line in stream]
    prompts = {
        (r["id"], effort): r["render"][effort]["ids_sha256"]
        for r in records
        for effort in ("low", "high")
    }
    if len(prompts) != 2 * len(records):
        raise ValueError("duplicate reference prompt")
    base, control = answers(baseline, baseline_bin, prompts)
    test, trial = answers(candidate, candidate_bin, prompts)
    if (
        control["cut"] != SPLIT
        or trial["cut"] not in {SPLIT, LAYERS}
        or control["build"] == trial["build"]
    ):
        raise ValueError("expected the stock 24-layer split and a distinct candidate build")
    if control["layers"] != LAYERS or control["weights"] != BF16 or control["max_chunk"] != CHUNK:
        raise ValueError(
            "baseline needs all target layers, original BF16 matrices and a 512-token chunk"
        )
    if STAGE_CUTS in control:
        # That launcher names the checkpoint by another hash, so its answers cannot be tied to the candidate's.
        raise ValueError("repeat the baseline with [features] advisor_windows_pair off")
    if not control["ckpt"] or {"force", "draft", "reuse_mb"}.intersection(control):
        raise ValueError("baseline must identify a plain target-only checkpoint run")
    if trial["weights"] not in {BF16, W8}:
        raise ValueError("candidate keeps its other matrices in BF16 or in the engine's 8-bit form")
    changed = {"cut", "build", "weights"}
    if {k: v for k, v in control.items() if k not in changed} != {
        k: v for k, v in trial.items() if k not in changed
    }:
        raise ValueError("checkpoint or decode settings differ between arms")
    sys.stdout.write(
        "effort | identical token sequences | pair tok/s | candidate tok/s | candidate boxes | candidate matrices\n"
    )
    all_identical = True
    layout = f"{1 if trial['cut'] == LAYERS else 2} | {trial['weights']}"
    for effort in ("low", "high"):
        keys = [key for key in prompts if key[1] == effort]
        same = sum(base[key][0] == test[key][0] for key in keys)
        all_identical = all_identical and same == len(keys)
        speeds = []
        for arm in (base, test):
            steps = sum(len(arm[key][0]) - 1 for key in keys)
            elapsed = sum(arm[key][1] for key in keys if len(arm[key][0]) > 1)
            speeds.append(f"{1000 * steps / elapsed:.3f}" if steps else "n/a")
        sys.stdout.write(f"{effort} | {same}/{len(keys)} | {speeds[0]} | {speeds[1]} | {layout}\n")

    return all_identical


if __name__ == "__main__":
    sys.exit(0 if compare(*(Path(arg) for arg in sys.argv[1:])) else 3)
