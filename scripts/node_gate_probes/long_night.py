"""Score the trial's native SWE-bench grading files and tool parser observations."""

import hashlib
import json
import math
from pathlib import Path
from xml.etree import ElementTree

from long_records import grouped, integer, require, string


def artifact(archive, record, name):
    """Match the exact file closed by this run, linked by its relative path and digest."""
    entry = record[name]
    path = (archive / string(entry, "path")).resolve()
    require(archive.resolve() in path.parents, "artifact outside this trial")
    data = path.read_bytes()
    require(hashlib.sha256(data).hexdigest() == string(entry, "sha256"), f"changed {name}")
    return data


def paired_loss(candidate, reference):
    shared = candidate.keys() & reference.keys()
    require(len(shared) >= 37, "insufficient paired grades")
    wins = sum(candidate[t] and not reference[t] for t in shared)
    losses = sum(reference[t] and not candidate[t] for t in shared)
    discordant = wins + losses
    return sum(math.comb(discordant, k) for k in range(wins + 1)) / 2**discordant


def night(records, platform, candidate, archive):
    linux = platform == "Linux"
    if linux:
        nights, suites = grouped(records, "night", "structured-server")
    else:
        (nights,) = grouped(records, "night")
    path = Path(__file__).resolve().parents[2] / "docs/dev/swe-bench/verified357-1.txt"
    tasks = {s for s in path.read_text().splitlines() if s and not s.startswith("#")}
    require(len(tasks) == 39, "slice 1 inventory unavailable")
    runs = {"candidate": [], "reference": []}
    ids = set()
    paths = set()
    environments = set()
    for r in nights:
        role = r["role"]
        run = string(r, "run")
        require(integer(r, "started", 1) < r["at"], "invalid night interval")
        require(run not in ids, "duplicate night")
        ids.add(run)
        require(
            r["harness"] == "gb10" and r["server"] == (platform if role == "candidate" else "gb10"),
            "wrong harness or serving platform",
        )
        environments.add((string(r, "image_digest"), string(r, "checkpoint")))
        build = string(r, "build")
        require(role != "candidate" or build == candidate, "wrong night build")
        grading_path = (archive / r["grading"]["path"]).resolve()
        require(grading_path not in paths, "grading reused across nights")
        paths.add(grading_path)
        results = json.loads(artifact(archive, r, "grading"))["results"]
        require(
            isinstance(results, dict) and set(results) <= tasks and len(results) >= 37,
            "incomplete slice",
        )
        grades = {t: v["resolved"] for t, v in results.items()}
        require(all(type(v) is bool for v in grades.values()), "invalid task verdict")
        calls = (
            [json.loads(line) for line in artifact(archive, r, "call_log").splitlines()]
            if linux
            else []
        )
        if linux:
            require(len(calls) == integer(r, "call_count", 1), "incomplete tool-call parser log")
        parsed = sum(integer(call, "parse_exit") == 0 for call in calls)
        runs[role].append((grades, parsed, len(calls), build))
    require(len(environments) == 1, "inconsistent night image or checkpoint")
    node, ref = runs.values()
    require(
        len(node) == (3 if linux else 1) and len(ref) >= (5 if linux else 1),
        "missing quality nights",
    )
    require(len({x[3] for x in ref}) == 1, "inconsistent reference build")

    def score(run):
        return sum(run[0].values())

    def median_run(group):
        return sorted(group, key=score)[(len(group) - 1) // 2][0]

    p = paired_loss(median_run(node), median_run(ref))
    if not linux:
        require(len(ref) == 1, "ambiguous reference night")
        return {"mcnemar_p": p, "mac_resolved": score(node[0]), "gb10_resolved": score(ref[0])}
    tests = []
    for suite in suites:
        try:
            cases = ElementTree.fromstring(artifact(archive, suite, "junit")).findall(".//testcase")
        except ElementTree.ParseError as error:
            raise ValueError("unreadable structured-server JUnit report") from error
        require(cases and all(t.get("name") for t in cases), "empty server tests")
        tests.extend(cases)
    parsed = sum(r[1] for r in node)
    total = sum(r[2] for r in node)
    ref_parsed = sum(r[1] for r in ref)
    ref_total = sum(r[2] for r in ref)
    pooled = (parsed + ref_parsed) / (total + ref_total)
    se = math.sqrt(pooled * (1 - pooled) * (1 / total + 1 / ref_total))
    rate = parsed / total
    z = (rate - ref_parsed / ref_total) / se if se else 0
    values = {
        "candidate": candidate,
        "c1_ref_runs": len(ref),
        "c1_runs": len(node),
        "c1_slice_tasks": len(tasks),
        "c1_band_min": min(map(score, ref)),
        "c1_mcnemar_p": p,
        "c5_total_calls": total,
        "c5_parse_rate": rate,
        "c5_ref_band_min": min(r[1] / r[2] for r in ref),
        "c5_two_prop_p": 0.5 * math.erfc(-z / math.sqrt(2)) if se else 1,
        "c5_structured_server_pass": int(
            all(t.find(tag) is None for t in tests for tag in ("error", "failure", "skipped"))
        ),
    }
    for i, run in enumerate(node, 1):
        values[f"c1_run{i}_graded"] = len(run[0])
        values[f"c1_run{i}_resolved"] = score(run)
    return values
