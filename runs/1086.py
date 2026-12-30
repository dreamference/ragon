#!/usr/bin/env python3
"""Verify the planner's FrontDoor release-gate evidence (tracker #1086).

The planner delivers the kit after both proofs and hand-back. Its trusted kit
manifest carries frontdoor_1086 with format fd-1086/1, booking (the admitted
series ID), door (the HTTPS origin used by both harnesses), primary (machine
digest), nodes (routing node IDs mapped to the two machine digests, including
the primary's local route), and files (SHA-256 of each artifact below).

Artifacts in kit/fd-1086/:
* functional.json is the unmodified frontdoor_two_box.py --out report.
  functional-run.json has the booking, door, suite_sha256, exit_code, both
  machines' before/after restoration snapshots and their candidate observations
  for each of the six scenarios in a scenarios map keyed by scenario name.
* counted-run.json has the booking, door, before/after, and an ordered runs
  list. Each entry gives the native run name and its during machine observations.
  counted-{1,2,3}.jsonl are the corresponding native counted task rows.
  routing-{1,2,3}.jsonl are the corresponding primary routing log windows.
  Use an authenticated benchmark subject so the primary logs the identity needed
  to derive session keys from client threads. The proof needs no API credential.
* band.json is the planner-approved judge.py band for the exact engine image.

Each observation is keyed by the machine digest and captures product head,
installed launcher digest, engine commit (running image label), pinned image
(from that image's RepoDigests), image_id (running container's immutable image
ID) and models_http (live /v1/models status). Restoration snapshots are keyed
the same way and include those fields, guard_active, gpu_lock_free, inventory
(images, containers, networks and units) and setup_sha256 (settings and files
restored by the harness). They capture the as-found state, which may be on a
different build. Capture these from the machines under the planner booking.
Observations for candidate runs must come from the run, including after any
engine restart. The digest manifest binds artifacts to the planner's delivery.
"""

from __future__ import annotations

import hashlib
import json
import re
import sys
from http import HTTPStatus
from math import comb
from pathlib import Path
from typing import Any, Final
from urllib.parse import urlsplit

FORMAT: Final = "fd-1086/1"
SLICE: Final = "docs/dev/swe-bench/verified357-1.txt"
SUITE: Final = "scripts/frontdoor_two_box.py"
TASK_COUNT: Final = 39
BOX_COUNT: Final = 2
LOSS_ALPHA: Final = 0.05
UNITS: Final = "units"
FINISHED_ANSWER: Final = "finished"
CLIENT_GONE: Final = "client-gone"
ACCEPTED: Final = "accepted"
HTTPS: Final = "https"
RUN_COUNT: Final = 3
SCENARIOS: Final = (
    "node-dies-before-the-first-token",
    "node-dies-in-the-answer",
    "queue-when-all-seats-are-taken",
    "queue-position",
    "user-cap",
    "node-takes-the-primary-only",
)
FINISHED: Final = frozenset({"done", "empty", "stalled", "timeout", "error"})
HEX40: Final = re.compile(r"[0-9a-f]{40}")
HEX64: Final = re.compile(r"[0-9a-f]{64}")
IMAGE_ID: Final = re.compile(r"sha256:[0-9a-f]{64}")


class RefusedError(Exception):
    """The evidence cannot prove the gate."""


def need(condition: object, why: str) -> None:
    """Require a condition for a pass."""
    if not condition:
        raise RefusedError(why)


def sha256(data: bytes) -> str:
    """Digest artifact bytes."""
    return hashlib.sha256(data).hexdigest()


def obj(value: object, where: str) -> dict[str, Any]:
    """Read an evidence object or diagnose a missing field."""
    need(isinstance(value, dict), f"{where}: missing object")
    return value


def load(path: Path) -> dict[str, Any]:
    """Read a JSON object."""
    return obj(json.loads(path.read_bytes()), path.name)


def pinned(repo: Path) -> dict[str, str]:
    """Read the exact Spark engine pin from the coordinator's source export."""
    source = (repo / "dreamference/hardware/model_matrix_registry.py").read_text(encoding="utf-8")
    commit = re.search(r'^QWEN38_RAGON_ENGINE_COMMIT\b[^=]*=\s*"([0-9a-f]{40})"', source, re.M)
    image = re.search(
        r'^QWEN38_RAGON_IMAGE\b[^=]*=\s*\(?\s*"([^"@]+@sha256:[0-9a-f]{64})"', source, re.M
    )
    if commit is None or image is None:
        raise RefusedError("RUN_HEAD has no Spark engine commit and image pin")
    return {"engine_commit": commit[1], "engine_image": image[1]}


def artifacts(root: Path, hashes: dict[str, Any]) -> dict[str, bytes]:
    """Read exactly the artifacts of this format and verify the delivered bytes."""
    names = {"functional.json", "functional-run.json", "counted-run.json", "band.json"}
    for index in range(1, RUN_COUNT + 1):
        names.update((f"counted-{index}.jsonl", f"routing-{index}.jsonl"))
    need(hashes.keys() == names, "planner manifest: incomplete artifact inventory")
    found = {}
    for name in sorted(names):
        path = root / name
        need(path.is_file() and not path.is_symlink(), f"missing artifact: {name}")
        data = path.read_bytes()
        need(sha256(data) == hashes[name], f"artifact digest mismatch: {name}")
        found[name] = data
    return found


def box_records(value: object, machines: set[str], where: str) -> list[dict[str, Any]]:
    """Require a snapshot of every booked machine."""
    records = obj(value, where)
    need(records.keys() == machines, f"{where}: missing or unexpected machine")
    return [obj(record, where) for record in records.values()]


def on_candidate(
    value: object, machines: set[str], candidate: dict[str, str], images: set[str], where: str
) -> None:
    """Validate observed installs and engine identity for both machines."""
    for box in box_records(value, machines, where):
        for key, expected in candidate.items():
            need(box.get(key) == expected, f"{where}: {key} mismatch")
        image_id = box.get("image_id", "")
        need(IMAGE_ID.fullmatch(image_id), f"{where}: missing immutable running image ID")
        images.add(image_id)
        need(len(images) == 1, f"{where}: different immutable image IDs")
        need(box.get("models_http") == HTTPStatus.OK, f"{where}: model service not ready")


def restored(run: dict[str, Any], machines: set[str], where: str) -> None:
    """Require complete healthy hand-back and equality to each as-found state."""
    for phase in ("before", "after"):
        for box in box_records(run.get(phase), machines, f"{where} {phase}"):
            need(
                box.get("models_http") == HTTPStatus.OK
                and box.get("guard_active") is True
                and box.get("gpu_lock_free") is True,
                f"{where} {phase}: model, guard or GPU lock evidence missing or unhealthy",
            )
            for field in ("launcher_sha256", "setup_sha256"):
                need(HEX64.fullmatch(box.get(field, "")), f"{where} {phase}: no {field}")
            for field in ("head", "engine_commit"):
                need(HEX40.fullmatch(box.get(field, "")), f"{where} {phase}: no {field}")
            need(IMAGE_ID.fullmatch(box.get("image_id", "")), f"{where} {phase}: no image ID")
            need(
                re.fullmatch(r"[^@]+@sha256:[0-9a-f]{64}", box.get("engine_image", "")),
                f"{where} {phase}: no image digest",
            )
            inventory = obj(box.get("inventory"), f"{where} {phase} inventory")
            for kind in ("images", "containers", "networks", "units"):
                entries = inventory.get(kind)
                need(
                    isinstance(entries, list)
                    and entries == sorted(set(entries))
                    and all(isinstance(item, str) and item for item in entries)
                    and (entries or kind == UNITS),
                    f"{where} {phase}: incomplete {kind} inventory",
                )
    need(run["before"] == run["after"], f"{where}: machines were not restored")


def task_results(
    data: bytes,
    route_data: bytes,
    run: str,
    candidate: dict[str, str],
    tasks: set[str],
    nodes: set[str],
) -> tuple[dict[str, bool], set[str], set[str]]:
    """Check all native grades and tie each task's thread to real primary answers."""
    answers: dict[str, set[str]] = {}
    users = set()
    for line in route_data.splitlines():
        row = obj(json.loads(line), "routing row")
        user, session = row.get("user"), row.get("session")
        if not isinstance(user, str) or not user or not isinstance(session, str):
            continue
        if row.get("status") != HTTPStatus.OK or not (
            row.get("outcome") == FINISHED_ANSWER
            or (row.get("outcome") == CLIENT_GONE and (row.get("tokens_out") or 0) > 0)
        ):
            continue
        node = row.get("node")
        if isinstance(node, str) and node:
            users.add(user)
            answers.setdefault(session, set()).add(node)
    grades = {}
    seen: set[str] = set()
    runtimes: set[str] = set()
    used_nodes: set[str] = set()
    for line in data.splitlines():
        row = obj(json.loads(line), "counted task row")
        task = row.get("instance_id")
        need(task in tasks and task not in grades, f"{run}: unknown or duplicate grade")
        for field, key in (
            ("commit", "head"),
            ("image", "engine_image"),
            ("bin_sha", "launcher_sha256"),
        ):
            need(row.get(field) == candidate[key], f"{run}: counted row {field} mismatch")
        need(
            row.get("run") == run
            and row.get("counted") is True
            and row.get("graded") is True
            and row.get("status") in FINISHED
            and type(row.get("resolved")) is bool,
            f"{run}: uncounted or incomplete grade",
        )
        runtime = row.get("rt_hash", "")
        need(HEX64.fullmatch(runtime), f"{run}: missing counted runtime hash")
        runtimes.add(runtime)
        need(len(runtimes) == 1, f"{run}: counted runtime changed")
        threads = row.get("threads")
        need(
            isinstance(threads, list)
            and threads
            and all(
                isinstance(thread, str) and thread.strip() == thread and thread
                for thread in threads
            )
            and not seen.intersection(threads),
            f"{run}: missing or reused task thread",
        )
        seen.update(threads)
        # Match the FrontDoor session_key.py thread-id rule against the raw primary log.
        sessions = {
            sha256(f"{user}\x00thread-id:{thread}".encode()) for user in users for thread in threads
        } & answers.keys()
        need(sessions, f"{run}: no attributable door answer for a task")
        used_nodes.update(node for session in sessions for node in answers[session])
        grades[task] = row["resolved"]
    need(grades.keys() == tasks, f"{run}: missing slice-1 grades")
    need(used_nodes == nodes, f"{run}: both booked nodes did not answer the counted tasks")
    return grades, seen, runtimes


def quality_band(
    band: dict[str, Any], image: str, grades: list[dict[str, bool]], tasks: set[str]
) -> dict[str, Any]:
    """Apply the counted door judge's median and one-sided loss rule."""
    counts = band.get("runs")
    by = band.get("by")
    need(
        band.get("image") == image
        and band.get("status") == ACCEPTED
        and isinstance(by, str)
        and by.strip()
        and isinstance(counts, list)
        and len(counts) >= RUN_COUNT
        and all(type(count) is int and 0 <= count <= TASK_COUNT for count in counts),
        "no accepted band on the candidate engine image",
    )
    sample = [sum(run.values()) for run in grades]
    middle = sorted(grades, key=lambda run: sum(run.values()))[1]
    result = {"solved": sample, "median": sum(middle.values()), "band": [min(counts), max(counts)]}
    if result["median"] < min(counts):
        reference = obj(band.get("median_run"), "below band: missing paired reference grades")
        need(
            reference.keys() == tasks
            and all(type(value) is bool for value in reference.values())
            and sum(reference.values()) == sorted(counts)[(len(counts) - 1) // 2],
            "below band: invalid paired reference grades",
        )
        lost = sum(reference[task] and not middle[task] for task in tasks)
        won = sum(middle[task] and not reference[task] for task in tasks)
        discordant = lost + won
        p = sum(comb(discordant, k) for k in range(lost, discordant + 1)) / 2**discordant
        need(p > LOSS_ALPHA, "counted: significant quality loss against the accepted band")
        result["one_sided_p"] = p
    return result


def gate(repo: Path, head: str, kit: Path, launcher: Path) -> dict[str, Any]:
    """Join the two planner proofs and return a receipt only on a complete pass."""
    manifest = obj(load(kit / "manifest.json").get("frontdoor_1086"), "planner gate manifest")
    need(manifest.get("format") == FORMAT, "unrecognized planner gate manifest")
    booking, door = manifest.get("booking"), manifest.get("door", "")
    url = urlsplit(door)
    need(
        isinstance(booking, str)
        and booking.strip()
        and url.scheme == HTTPS
        and url.hostname
        and not (url.username or url.password or url.query or url.fragment)
        and url.path in ("", "/"),
        "missing planner booking or primary door origin",
    )
    nodes = obj(manifest.get("nodes"), "routing node mapping")
    machines = set(nodes.values())
    need(
        len(nodes) == len(machines) == BOX_COUNT
        and manifest.get("primary") in machines
        and all(HEX64.fullmatch(machine) for machine in machines),
        "missing distinct planned primary and back-end identities",
    )
    hashes = obj(manifest.get("files"), "artifact inventory")
    files = artifacts(kit / "fd-1086", hashes)
    candidate = {"head": head, "launcher_sha256": sha256(launcher.read_bytes()), **pinned(repo)}
    functional = obj(json.loads(files["functional-run.json"]), "functional run")
    counted = obj(json.loads(files["counted-run.json"]), "counted run")
    for where, proof in (("functional", functional), ("counted", counted)):
        need(
            (proof.get("booking"), proof.get("door")) == (booking, door),
            f"{where}: wrong booking or door",
        )
        restored(proof, machines, where)
    need(
        functional.get("suite_sha256") == sha256((repo / SUITE).read_bytes())
        and type(functional.get("exit_code")) is int
        and functional["exit_code"] == 0,
        "functional: wrong harness or nonzero exit",
    )
    rows = obj(json.loads(files["functional.json"]), "functional report").get("scenarios")
    need(
        isinstance(rows, list)
        and [(row.get("scenario"), row.get("result")) for row in rows]
        == [(name, "pass") for name in SCENARIOS],
        "functional: all six scenarios must pass",
    )
    phases = obj(functional.get("scenarios"), "functional candidate observations")
    need(phases.keys() == set(SCENARIOS), "functional: incomplete scenario observations")
    images: set[str] = set()
    for name, records in phases.items():
        on_candidate(records, machines, candidate, images, f"functional {name}")

    tasks = set()
    for line in (repo / SLICE).read_text(encoding="utf-8").splitlines():
        if task := line.partition("#")[0].strip():
            tasks.add(task)
    need(len(tasks) == TASK_COUNT, "wrong task inventory for repository slice 1")
    runs = counted.get("runs")
    need(isinstance(runs, list) and len(runs) == RUN_COUNT, "counted: need three runs")
    names: set[str] = set()
    threads: set[str] = set()
    runtimes: set[str] = set()
    grades = []
    for index, entry in enumerate(runs, 1):
        run = obj(entry, "counted run entry")
        name = run.get("name")
        need(isinstance(name, str) and name and name not in names, "duplicate or missing run name")
        names.add(name)
        on_candidate(run.get("during"), machines, candidate, images, f"counted run {index}")
        results, run_threads, run_runtime = task_results(
            files[f"counted-{index}.jsonl"],
            files[f"routing-{index}.jsonl"],
            name,
            candidate,
            tasks,
            set(nodes),
        )
        need(
            not threads.intersection(run_threads), "counted: task threads were reused between runs"
        )
        threads.update(run_threads)
        runtimes.update(run_runtime)
        need(len(runtimes) == 1, "counted: runtime changed between runs")
        grades.append(results)
    band = obj(json.loads(files["band.json"]), "band")
    return {
        **candidate,
        "booking": booking,
        "image_id": next(iter(images)),
        "files": hashes,
        "functional": list(SCENARIOS),
        "counted": quality_band(band, candidate["engine_image"], grades, tasks),
    }


def main() -> int:
    """Emit the evidence receipt and leave the final RUN-RESULT to the shell."""
    repo, head, kit, launcher, evidence = sys.argv[1:]
    receipt = Path(evidence) / "receipt.json"
    try:
        receipt.unlink(missing_ok=True)
        result = gate(Path(repo), head, Path(kit), Path(launcher))
        receipt.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    except (RefusedError, OSError, ValueError, TypeError, AttributeError) as error:
        sys.stderr.write(f"FrontDoor gate blocked: {error}\n")
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
