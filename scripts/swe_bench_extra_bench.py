#!/usr/bin/env python3
"""Container harness for the two extra benchmarks: Terminal-Bench 2.1 and DeepSWE.

It builds each task's image for arm64, then runs the task's validation pair in
containers only (third-party task code never runs on the host): the reference
attempt must pass the task's own verifier and the empty attempt must fail it.
A task is *validated* only when both hold, the same rule as the SWE-bench harness.

Usage (run where Docker is, from a copy of this file):

    swe_bench_extra_bench.py tb21 validate --tasks-dir <repo>/tasks [--task NAME ...] [--jobs 2] --results out.jsonl
    swe_bench_extra_bench.py deepswe base --context <dir with the mars-base Dockerfile>
    swe_bench_extra_bench.py deepswe validate --tasks-dir <repo>/tasks [--task NAME ...] [--jobs 3] --results out.jsonl

Results are appended one JSON line per task and a task already in the file is
skipped, so an interrupted run resumes. `list` prints the validated task names.
"""

import argparse
import json
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
import uuid
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any

PREFIX = "ragon-bench"
BASE_TAG = f"{PREFIX}/mars-base:arm64"
BUILD_TIMEOUT = 3600
FROM_LINE = re.compile(r"^FROM\s+\S+", re.MULTILINE)
# Dockerfile lines that download an x86-only binary; a replacement per task, applied to the copy only.
X86_PATCHES: list[tuple[str, str]] = [
    ("deno-x86_64-unknown-linux-gnu", "deno-aarch64-unknown-linux-gnu"),
    (
        'https://get.nexte.st/${NEXTEST_VERSION}/linux"',
        'https://get.nexte.st/${NEXTEST_VERSION}/linux-arm"',
    ),
    (
        "pip3 download python-dateutil ",
        "pip3 download python-dateutil==2.9.0.post0 ",
    ),  # newer sdists drop the zoneinfo tarball
    ("python-dateutil-*", "python?dateutil-*"),  # pip names the sdist python_dateutil-... today
]
# `pnpm install` fails on a bare `pnpm@latest` that refuses unreviewed build scripts; those tasks sit on this base.
PNPM_BASE_TAG = f"{PREFIX}/mars-base:arm64-pnpm10"


def run(
    args: list[str], timeout: float, stdin: str | None = None
) -> subprocess.CompletedProcess[str]:
    """Runs a command, capturing text output; a timeout becomes returncode 124."""
    try:
        return subprocess.run(
            args, capture_output=True, text=True, timeout=timeout, input=stdin, check=False
        )
    except subprocess.TimeoutExpired as err:
        out = err.stdout.decode() if isinstance(err.stdout, bytes) else (err.stdout or "")
        return subprocess.CompletedProcess(args, 124, out, "timeout")


def tail(text: str, n: int = 600) -> str:
    """Returns the last n characters of text."""
    return text[-n:]


def load_toml(path: Path) -> dict[str, Any]:
    """Reads a task.toml."""
    with path.open("rb") as handle:
        return tomllib.load(handle)


class Container:
    """A throw-away container started from an image, removed on exit."""

    def __init__(
        self, image: str, *, network: str, cpus: float, memory_mb: int, workdir: str | None = None
    ) -> None:
        self.name = f"bt-{uuid.uuid4().hex[:10]}"
        self.image = image
        self.network = network
        self.cpus = cpus
        self.memory_mb = memory_mb
        self.workdir = workdir

    def __enter__(self) -> "Container":
        cmd = [
            "docker",
            "run",
            "-d",
            "--name",
            self.name,
            "--label",
            f"{PREFIX}=1",
            "--network",
            self.network,
        ]
        cmd += [
            "--cpus",
            str(self.cpus),
            "--memory",
            f"{self.memory_mb}m",
            "--entrypoint",
            "sleep",
            self.image,
            "infinity",
        ]
        started = run(cmd, 300)
        if started.returncode != 0:
            raise RuntimeError("container start failed: " + tail(started.stderr))
        return self

    def __exit__(self, *exc: object) -> None:
        run(["docker", "rm", "-f", self.name], 120)

    def exec(
        self, script: str, timeout: float, workdir: str | None = None
    ) -> subprocess.CompletedProcess[str]:
        """Runs a bash script inside the container."""
        cmd = ["docker", "exec"]
        if workdir or self.workdir:
            cmd += ["-w", workdir or self.workdir or "/"]
        return run([*cmd, self.name, "bash", "-c", script], timeout)

    def put(self, source: Path, destination: str) -> None:
        """Copies a directory's content (or a file) into the container."""
        run(["docker", "exec", self.name, "mkdir", "-p", destination], 60)
        result = run(
            [
                "docker",
                "cp",
                f"{source}/." if source.is_dir() else str(source),
                f"{self.name}:{destination}",
            ],
            300,
        )
        if result.returncode != 0:
            raise RuntimeError("docker cp failed: " + tail(result.stderr))

    def read(self, path: str) -> str:
        """Reads a file from the container; empty if it is absent."""
        result = run(["docker", "exec", self.name, "cat", path], 60)
        return result.stdout if result.returncode == 0 else ""


def reward_of(container: Container) -> float | None:
    """Reads the verifier's reward (reward.txt, else reward.json's `reward`/`resolved`); None if none was written."""
    text = container.read("/logs/verifier/reward.txt").strip()
    if text:
        try:
            return float(text)
        except ValueError:
            return None
    raw = container.read("/logs/verifier/reward.json")
    if raw:
        try:
            data = json.loads(raw)
        except json.JSONDecodeError:
            return None
        for key in ("reward", "resolved", "score"):
            if isinstance(data.get(key), (int, float, bool)):
                return float(data[key])
    return None


def docker_build(
    tag: str, context: Path, dockerfile: Path | None = None
) -> subprocess.CompletedProcess[str]:
    """Builds an image for the host's own architecture; the network is open at build time only."""
    cmd = ["docker", "build", "-q", "--label", f"{PREFIX}=1", "-t", tag]
    if dockerfile:
        cmd += ["-f", str(dockerfile)]
    return run([*cmd, str(context)], BUILD_TIMEOUT)


# ------------------------------------------------------------------ Terminal-Bench 2.1


def tb21_validate(task_dir: Path) -> dict[str, Any]:
    """Builds one Terminal-Bench 2.1 task and runs its reference and empty attempts."""
    name = task_dir.name
    config = load_toml(task_dir / "task.toml")
    env = config.get("environment", {})
    tag = f"{PREFIX}/tb21-{name}:arm64"
    row: dict[str, Any] = {"task": name, "needs_internet_at_grade": True}
    built = docker_build(tag, task_dir / "environment")
    if built.returncode != 0:
        return {**row, "status": "build_failed", "why": tail(built.stderr)}
    agent_timeout = float(config.get("agent", {}).get("timeout_sec", 900))
    verifier_timeout = float(config.get("verifier", {}).get("timeout_sec", 900))
    rewards: dict[str, float | None] = {}
    for attempt in ("reference", "empty"):
        try:
            with Container(
                tag,
                network="bridge",
                cpus=float(env.get("cpus", 1)),
                memory_mb=int(env.get("memory_mb", 2048)),
            ) as box:
                if attempt == "reference":
                    box.put(task_dir / "solution", "/solution")
                    solved = box.exec("bash /solution/solve.sh", agent_timeout)
                    if solved.returncode != 0:
                        row["reference_solve_rc"] = solved.returncode
                box.put(task_dir / "tests", "/tests")
                box.exec("mkdir -p /logs/verifier /logs/agent", 60)
                graded = box.exec("bash /tests/test.sh", verifier_timeout)
                rewards[attempt] = reward_of(box)
                if (
                    (rewards[attempt] or 0.0) < 1
                    and attempt == "reference"
                    or rewards[attempt] is None
                ):
                    row[f"{attempt}_tail"] = tail(graded.stdout + graded.stderr)
        except RuntimeError as err:
            return {**row, "status": "run_failed", "why": str(err)}
    row["reference_reward"], row["empty_reward"] = rewards["reference"], rewards["empty"]
    ok = (rewards["reference"] or 0.0) >= 1 and rewards["empty"] == 0
    return {
        **row,
        "status": "validated" if ok else "invalid",
        "why": "" if ok else "reference must pass and empty must fail",
    }


# ------------------------------------------------------------------ DeepSWE


def deepswe_base(context: Path) -> int:
    """Builds the arm64 stand-in for the shared base image from its reconstructed Dockerfile."""
    built = docker_build(BASE_TAG, context)
    print(built.stdout.strip() or tail(built.stderr, 2000))
    if built.returncode:
        return built.returncode
    variant = run(
        ["docker", "build", "-q", "-t", PNPM_BASE_TAG, "-"],
        BUILD_TIMEOUT,
        f"FROM {BASE_TAG}\nRUN npm install -g pnpm@10\n",
    )
    print(variant.stdout.strip() or tail(variant.stderr, 2000))
    return variant.returncode


def rewritten_dockerfile(source: Path, base: str, destination: Path) -> Path:
    """Writes a copy of a Dockerfile whose single FROM is the given image, with x86-only downloads switched to arm64."""
    text = source.read_text()
    if base == BASE_TAG and "pnpm install" in text:
        base = PNPM_BASE_TAG
    text = FROM_LINE.sub(f"FROM {base}", text, count=1)
    for old, new in X86_PATCHES:
        text = text.replace(old, new)
    destination.write_text(text)
    return destination


def deepswe_validate(task_dir: Path) -> dict[str, Any]:
    """Builds one DeepSWE task and its verifier image on arm64, then runs the reference and empty attempts offline."""
    name = task_dir.name
    config = load_toml(task_dir / "task.toml")
    env = config.get("environment", {})
    tag = f"{PREFIX}/deepswe-{name}:arm64"
    vtag = f"{PREFIX}/deepswe-{name}-verifier:arm64"
    row: dict[str, Any] = {"task": name}
    with tempfile.TemporaryDirectory(prefix="bt-df-") as scratch:
        built = docker_build(
            tag,
            task_dir / "environment",
            rewritten_dockerfile(
                task_dir / "environment" / "Dockerfile", BASE_TAG, Path(scratch) / "env.Dockerfile"
            ),
        )
        if built.returncode != 0:
            return {**row, "status": "build_failed", "why": tail(built.stderr)}
        vbuilt = docker_build(
            vtag,
            task_dir / "tests",
            rewritten_dockerfile(
                task_dir / "tests" / "Dockerfile", tag, Path(scratch) / "tests.Dockerfile"
            ),
        )
        if vbuilt.returncode != 0:
            return {**row, "status": "verifier_build_failed", "why": tail(vbuilt.stderr)}
    collect = [
        str(item.get("command", "")) for item in config.get("verifier", {}).get("collect", [])
    ]
    agent_timeout = min(float(config.get("agent", {}).get("timeout_sec", 1800)), 1800)
    verifier_timeout = float(config.get("verifier", {}).get("timeout_sec", 1800))
    cpus, memory_mb = float(env.get("cpus", 2)), int(env.get("memory_mb", 8192))
    rewards: dict[str, float | None] = {}
    for attempt in ("reference", "empty"):
        try:
            patch_file = Path(tempfile.mkdtemp(prefix="bt-patch-")) / "model.patch"
            with Container(tag, network="none", cpus=cpus, memory_mb=memory_mb) as agent_box:
                if attempt == "reference":
                    agent_box.put(task_dir / "solution", "/solution")
                    solved = agent_box.exec("bash /solution/solve.sh", agent_timeout)
                    if solved.returncode != 0:
                        row["reference_solve_rc"] = solved.returncode
                for command in collect:
                    agent_box.exec(command, 300)
                fetched = run(
                    [
                        "docker",
                        "cp",
                        f"{agent_box.name}:/logs/artifacts/model.patch",
                        str(patch_file),
                    ],
                    120,
                )
                row[f"{attempt}_patch_bytes"] = (
                    patch_file.stat().st_size if fetched.returncode == 0 else 0
                )
            with Container(vtag, network="none", cpus=cpus, memory_mb=memory_mb) as grader_box:
                grader_box.exec("mkdir -p /logs/verifier /logs/artifacts", 60)
                if patch_file.exists():
                    grader_box.put(patch_file, "/logs/artifacts")
                graded = grader_box.exec("bash /tests/test.sh", verifier_timeout)
                rewards[attempt] = reward_of(grader_box)
                if (
                    (rewards[attempt] or 0.0) < 1
                    and attempt == "reference"
                    or rewards[attempt] is None
                ):
                    row[f"{attempt}_tail"] = tail(graded.stdout + graded.stderr)
            shutil.rmtree(patch_file.parent, ignore_errors=True)
        except RuntimeError as err:
            return {**row, "status": "run_failed", "why": str(err)}
    row["reference_reward"], row["empty_reward"] = rewards["reference"], rewards["empty"]
    ok = (rewards["reference"] or 0.0) >= 1 and rewards["empty"] == 0
    return {
        **row,
        "status": "validated" if ok else "invalid",
        "why": "" if ok else "reference must pass and empty must fail",
    }


# ------------------------------------------------------------------ driver


def done_tasks(results: Path) -> set[str]:
    """Names of tasks already present in the results file."""
    if not results.exists():
        return set()
    return {json.loads(line)["task"] for line in results.read_text().splitlines() if line.strip()}


def validate_all(function: Any, args: argparse.Namespace) -> int:
    """Runs a per-task function over the selected tasks, appending each result."""
    tasks_dir = Path(args.tasks_dir)
    names = args.task or sorted(
        path.name for path in tasks_dir.iterdir() if (path / "task.toml").exists()
    )
    skip = done_tasks(Path(args.results))
    todo = [name for name in names if name not in skip]

    def one(name: str) -> dict[str, Any]:
        try:
            row = function(tasks_dir / name)
        except Exception as err:  # noqa: BLE001 - one task must never stop the sweep
            row = {"task": name, "status": "harness_error", "why": repr(err)[:300]}
        with Path(args.results).open("a") as handle:
            handle.write(json.dumps(row) + "\n")
        if args.prune:
            run(
                [
                    "docker",
                    "rmi",
                    "-f",
                    f"{PREFIX}/{args.bench}-{name}:arm64",
                    f"{PREFIX}/{args.bench}-{name}-verifier:arm64",
                ],
                300,
            )
        print(name, row["status"], flush=True)
        return row

    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        rows = list(pool.map(one, todo))
    print(f"{sum(r['status'] == 'validated' for r in rows)}/{len(rows)} validated this run")
    return 0


def list_validated(results: Path) -> int:
    """Prints the names of the validated tasks."""
    for line in results.read_text().splitlines():
        row = json.loads(line)
        if row["status"] == "validated":
            print(row["task"])
    return 0


def main() -> int:
    """Parses the command line and dispatches."""
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    sub = parser.add_subparsers(dest="bench", required=True)
    for bench in ("tb21", "deepswe"):
        p = sub.add_parser(bench)
        verbs = p.add_subparsers(dest="verb", required=True)
        v = verbs.add_parser("validate")
        v.add_argument("--tasks-dir", required=True)
        v.add_argument("--task", action="append")
        v.add_argument("--jobs", type=int, default=2)
        v.add_argument("--results", required=True)
        v.add_argument(
            "--prune",
            action="store_true",
            help="remove each task's images after its result is written",
        )
        ls = verbs.add_parser("list")
        ls.add_argument("--results", required=True)
        if bench == "deepswe":
            b = verbs.add_parser("base")
            b.add_argument("--context", required=True)
    args = parser.parse_args()
    if args.verb == "list":
        return list_validated(Path(args.results))
    if args.verb == "base":
        return deepswe_base(Path(args.context))
    return validate_all(tb21_validate if args.bench == "tb21" else deepswe_validate, args)


if __name__ == "__main__":
    sys.exit(main())
