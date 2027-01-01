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
import os
import time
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
    args: list[str], timeout: float, stdin: str | None = None, *, env: dict[str, str] | None = None
) -> subprocess.CompletedProcess[str]:
    """Runs a command, capturing text output; a timeout becomes returncode 124."""
    try:
        return subprocess.run(
            args,
            capture_output=True,
            text=True,
            timeout=timeout,
            input=stdin,
            check=False,
            env={**os.environ, **env} if env else None,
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
        self,
        image: str,
        *,
        network: str,
        cpus: float,
        memory_mb: int,
        workdir: str | None = None,
        run_args: list[str] | None = None,
        run_env: dict[str, str] | None = None,
    ) -> None:
        self.name = f"bt-{uuid.uuid4().hex[:10]}"
        self.image = image
        self.network = network
        self.cpus = cpus
        self.memory_mb = memory_mb
        self.workdir = workdir
        self.run_args = run_args or []
        self.run_env = run_env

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
            *self.run_args,
            "--entrypoint",
            "sleep",
            self.image,
            "infinity",
        ]
        started = run(cmd, 300, env=self.run_env)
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


# ------------------------------------------------------------------ the model attempt

# Kills everything in the task container except pid 1 (the init: `docker run --init`) and the
# `sleep infinity` that keeps the container alive. A plain `kill -9 -1` also kills that sleep, tini
# then exits and the container is gone before the verifier can run. PROCFS and KILL are only
# overridden by the test.
KILL_AGENT_SCRIPT = (
    "for p in $(ls ${PROCFS:-/proc} | grep -E '^[0-9]+$'); do "
    '[ "$p" -gt 1 ] && [ "$p" != "$$" ] && ! grep -qa infinity ${PROCFS:-/proc}/$p/cmdline 2>/dev/null '
    "&& ${KILL:-kill -9} $p 2>/dev/null; done; true"
)

# DeepSWE grades `git diff <base> HEAD`, so edits the agent had not committed when the cap cut it
# off were lost. This commits a dirty tree on the
# agent's behalf before the task's collect command; the row keeps the committed-only size apart.
# REPO is only overridden by the test.
SNAPSHOT_SCRIPT = (
    'cd "${REPO:-/app}" && git config --global --add safe.directory "$(pwd)" && '
    "rm -f .git/index.lock && "
    'if [ -n "$(git status --porcelain)" ]; then git add -A && '
    "git -c user.name=bench -c user.email=bench@localhost commit -q --no-verify "
    '-m "bench: work left uncommitted at the end of the attempt" && echo snapshot; fi'
)

DEFAULT_CAP = 1800  # seconds a model attempt may run per task
MODEL_PORT = 8000
SCRATCH = "/ragon-scratch"


class RagonAgent:
    """Runs `ragon exec` inside a task container, as the SWE-bench harness does (docs/dev/swe-bench.md).

    The patchelf'd runtime is mounted read-only at /opt/ragon, the container is the sandbox (the
    bypass flag), and its only route out is the harness's internal network, which reaches the model
    server through the gateway address. Needs the node's `dreamference` package, imported here.
    """

    def __init__(self, scratch_root: Path, cap: int) -> None:
        from dreamference.node.service_key import ServiceKey  # noqa: PLC0415
        from dreamference.swe_bench import swe_bench_settings  # noqa: PLC0415
        from dreamference.swe_bench.swe_bench_docker import SweBenchDocker  # noqa: PLC0415
        from dreamference.swe_bench.swe_bench_node_route import SweBenchNodeRoute  # noqa: PLC0415
        from dreamference.swe_bench.swe_bench_runtime import CONTAINER_MOUNT, SweBenchRuntime  # noqa: PLC0415

        self.network = swe_bench_settings.NETWORK_NAME
        gateway = SweBenchDocker.ensure_network(self.network)
        if not gateway:
            raise RuntimeError("the internal network could not be created")
        self.route = SweBenchNodeRoute.local(gateway, MODEL_PORT)
        self.mount = CONTAINER_MOUNT
        self.runtime = str(SweBenchRuntime.directory())
        self.context = swe_bench_settings.SweBenchSettings().task_context
        self.service_env = dict(ServiceKey.environment())
        self.image_path = SweBenchDocker.image_path
        self.scratch_root = scratch_root
        self.cap = cap

    def container_args(self, image: str, scratch: Path) -> tuple[list[str], dict[str, str]]:
        """Return the task container's arguments and Docker client's private environment overrides."""
        from dreamference.config.proxy_bypass import ProxyBypass  # noqa: PLC0415
        from dreamference.node.service_key import KEY_VARIABLE  # noqa: PLC0415

        (scratch / "codex-home").mkdir(parents=True, exist_ok=True)
        (scratch / "home").mkdir(parents=True, exist_ok=True)
        path = (self.image_path(image) or "/usr/local/bin:/usr/bin:/bin") + f":{self.mount}/bin"
        env = {
            "PATH": path,
            "HOME": f"{SCRATCH}/home",
            "CODEX_HOME": f"{SCRATCH}/codex-home",
            **self.route.environment(),
            "GIT_TERMINAL_PROMPT": "0",
            "RAGON_BENCH_AGENT": "1",
            **self.service_env,
        }
        env.update({key: os.environ[key] for key in ("NO_PROXY", "no_proxy") if key in os.environ})
        ProxyBypass.apply(env, self.route.url)
        args = [
            "--init",
            "--pids-limit",
            "4096",
            "--user",
            "0",
            "-v",
            f"{self.runtime}:{self.mount}:ro",
            "-v",
            f"{scratch}:{SCRATCH}",
        ]
        private_env = {}
        if KEY_VARIABLE in env:
            args += ["-e", KEY_VARIABLE]
            private_env[KEY_VARIABLE] = env.pop(KEY_VARIABLE)
        for key, value in env.items():
            args += ["-e", f"{key}={value}"]
        return args, private_env

    def clean(self, image: str, scratch: Path) -> None:
        """Removes a scratch directory the agent filled as root, by way of a container."""
        mount = f"{scratch}:/s"
        run(
            [
                "docker",
                "run",
                "--rm",
                "--network",
                "none",
                "--entrypoint",
                "rm",
                "-v",
                mount,
                image,
                "-rf",
                "/s/home",
                "/s/codex-home",
            ],
            300,
        )
        shutil.rmtree(scratch, ignore_errors=True)

    def run(
        self, box: Container, prompt: str, workdir: str, log: Path, limit: float
    ) -> dict[str, Any]:
        """Runs one `ragon exec` turn; returns how it ended and how long it took."""
        started = time.monotonic()
        command = [
            "docker", "exec", "-w", workdir, box.name, f"{self.mount}/bin/ragon", "exec",
            "-c", "features.memories=false", "--json", "-o", f"{SCRATCH}/last.txt",
            "--dangerously-bypass-approvals-and-sandbox", "-C", workdir,
            "-c", f"model_auto_compact_token_limit={self.context}", "--", prompt,
        ]  # fmt: skip
        # "--": an instruction that starts with "- " is otherwise read as an option (exit 2).
        with log.open("ab") as sink:
            try:
                done = subprocess.run(
                    command,
                    stdout=sink,
                    stderr=subprocess.STDOUT,
                    timeout=min(self.cap, limit),
                    check=False,
                )
                outcome = "ok" if done.returncode == 0 else f"exit {done.returncode}"
            except subprocess.TimeoutExpired:
                outcome = "timeout"
        # Whatever the agent left running must not touch the repository while it is graded.
        run(["docker", "exec", box.name, "sh", "-c", KILL_AGENT_SCRIPT], 60)
        return {"agent_outcome": outcome, "agent_seconds": round(time.monotonic() - started)}


def agent_step(
    box: Container,
    attempt: str,
    task_dir: Path,
    prompt_workdir: str,
    agent: RagonAgent | None,
    timeout: float,
    row: dict[str, Any],
) -> None:
    """The agent phase of one attempt: the reference solution, nothing, or ragon."""
    if attempt == "reference":
        box.put(task_dir / "solution", "/solution")
        solved = box.exec("bash /solution/solve.sh", timeout)
        if solved.returncode != 0:
            row["reference_solve_rc"] = solved.returncode
    elif attempt == "ragon" and agent is not None:
        prompt = (task_dir / "instruction.md").read_text()
        if (task_dir / "tests" / "grader.py").exists():
            prompt += "\n\nWhen you are done, commit your work in the repository (only committed work is graded)."
        agent.scratch_root.mkdir(parents=True, exist_ok=True)
        log = agent.scratch_root / f"{task_dir.name}.log"
        row.update(agent.run(box, prompt, prompt_workdir, log, timeout))


def verdict(row: dict[str, Any], rewards: dict[str, float | None]) -> dict[str, Any]:
    """Sets the task's status: validated needs reference passing and empty failing; a model run is just `ran`."""
    row["rewards"] = rewards
    if "reference" in rewards and "empty" in rewards:
        ok = (rewards["reference"] or 0.0) >= 1 and rewards["empty"] == 0
        row["status"] = "validated" if ok else "invalid"
        row["why"] = "" if ok else "reference must pass and empty must fail"
    else:
        row["status"] = "ran"
    return row


# ------------------------------------------------------------------ Terminal-Bench 2.1


def tb21_validate(task_dir: Path, attempts: list[str], agent: RagonAgent | None) -> dict[str, Any]:
    """Builds one Terminal-Bench 2.1 task and runs the requested attempts, each in a fresh container."""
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
    workdir = (
        run(["docker", "inspect", "-f", "{{.Config.WorkingDir}}", tag], 60).stdout.strip() or "/"
    )
    rewards: dict[str, float | None] = {}
    for attempt in attempts:
        modelled = attempt == "ragon" and agent is not None
        scratch = (agent.scratch_root / f"{name}-scratch") if modelled and agent else None
        args, run_env = agent.container_args(tag, scratch) if agent and scratch else ([], {})
        network = agent.network if modelled and agent else "bridge"
        try:
            with Container(
                tag,
                network=network,
                cpus=float(env.get("cpus", 1)),
                memory_mb=int(env.get("memory_mb", 2048)),
                run_args=args,
                run_env=run_env,
            ) as box:
                agent_step(box, attempt, task_dir, workdir, agent, agent_timeout, row)
                if modelled:
                    # The agent had no route out; only the grader's own downloads (uv, apt, PyPI) need one.
                    run(["docker", "network", "connect", "bridge", box.name], 60)
                    run(["docker", "network", "disconnect", network, box.name], 60)
                box.put(task_dir / "tests", "/tests")
                box.exec("mkdir -p /logs/verifier /logs/agent", 60)
                graded = box.exec("bash /tests/test.sh", verifier_timeout)
                rewards[attempt] = reward_of(box)
                if rewards[attempt] is None or (
                    attempt == "reference" and (rewards[attempt] or 0.0) < 1
                ):
                    row[f"{attempt}_tail"] = tail(graded.stdout + graded.stderr)
        except RuntimeError as err:
            return {**row, "status": "run_failed", "why": str(err)}
        finally:
            if agent and scratch:
                agent.clean(tag, scratch)
    return verdict(row, rewards)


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


def collect_patch(box: Container, collect: list[str], patch_file: Path) -> int:
    """Runs the task's collect commands and copies model.patch out; returns its size (0 if none)."""
    for command in collect:
        box.exec(command, 300)
    fetched = run(["docker", "cp", f"{box.name}:/logs/artifacts/model.patch", str(patch_file)], 120)
    return patch_file.stat().st_size if fetched.returncode == 0 else 0


def deepswe_validate(
    task_dir: Path, attempts: list[str], agent: RagonAgent | None
) -> dict[str, Any]:
    """Builds one DeepSWE task and its verifier image on arm64, then runs the attempts; both phases are offline."""
    name = task_dir.name
    config = load_toml(task_dir / "task.toml")
    env = config.get("environment", {})
    tag = f"{PREFIX}/deepswe-{name}:arm64"
    vtag = f"{PREFIX}/deepswe-{name}-verifier:arm64"
    row: dict[str, Any] = {"task": name}
    with tempfile.TemporaryDirectory(prefix="bt-df-") as scratch_dir:
        scratch_path = Path(scratch_dir)
        env_df = rewritten_dockerfile(
            task_dir / "environment" / "Dockerfile", BASE_TAG, scratch_path / "env.Dockerfile"
        )
        built = docker_build(tag, task_dir / "environment", env_df)
        if built.returncode != 0:
            return {**row, "status": "build_failed", "why": tail(built.stderr)}
        tests_df = rewritten_dockerfile(
            task_dir / "tests" / "Dockerfile", tag, scratch_path / "tests.Dockerfile"
        )
        vbuilt = docker_build(vtag, task_dir / "tests", tests_df)
        if vbuilt.returncode != 0:
            return {**row, "status": "verifier_build_failed", "why": tail(vbuilt.stderr)}
    collect = [
        str(item.get("command", "")) for item in config.get("verifier", {}).get("collect", [])
    ]
    # The task's own budget (10800 s upstream), bounded by --cap; a fixed 1800 here made --cap 3600 a no-op.
    agent_timeout = min(
        float(config.get("agent", {}).get("timeout_sec", DEFAULT_CAP)),
        max(DEFAULT_CAP, agent.cap if agent else 0),
    )
    verifier_timeout = float(config.get("verifier", {}).get("timeout_sec", 1800))
    cpus, memory_mb = float(env.get("cpus", 2)), int(env.get("memory_mb", 8192))
    rewards: dict[str, float | None] = {}
    for attempt in attempts:
        modelled = attempt == "ragon" and agent is not None
        scratch = (agent.scratch_root / f"{name}-scratch") if modelled and agent else None
        args, run_env = agent.container_args(tag, scratch) if agent and scratch else ([], {})
        network = agent.network if modelled and agent else "none"
        try:
            patch_file = Path(tempfile.mkdtemp(prefix="bt-patch-")) / "model.patch"
            with Container(
                tag, network=network, cpus=cpus, memory_mb=memory_mb, run_args=args, run_env=run_env
            ) as agent_box:
                agent_step(agent_box, attempt, task_dir, "/app", agent, agent_timeout, row)
                size = collect_patch(agent_box, collect, patch_file)
                if modelled:
                    row[f"{attempt}_committed_patch_bytes"] = size
                    snap = agent_box.exec(SNAPSHOT_SCRIPT, 300)
                    row[f"{attempt}_snapshot"] = (
                        f"exit {snap.returncode}"
                        if snap.returncode
                        else ("committed" if "snapshot" in snap.stdout else "clean")
                    )
                    if row[f"{attempt}_snapshot"] == "committed":
                        size = collect_patch(agent_box, collect, patch_file)
                row[f"{attempt}_patch_bytes"] = size
            with Container(vtag, network="none", cpus=cpus, memory_mb=memory_mb) as grader_box:
                grader_box.exec("mkdir -p /logs/verifier /logs/artifacts", 60)
                if patch_file.exists():
                    grader_box.put(patch_file, "/logs/artifacts")
                graded = grader_box.exec("bash /tests/test.sh", verifier_timeout)
                rewards[attempt] = reward_of(grader_box)
                if (
                    modelled
                    or rewards[attempt] is None
                    or (attempt == "reference" and (rewards[attempt] or 0.0) < 1)
                ):
                    row[f"{attempt}_tail"] = tail(graded.stdout + graded.stderr)
                if modelled and agent:
                    # Kept beside the transcript, so a zero reward can be read back.
                    (agent.scratch_root / f"{name}.grade.txt").write_text(
                        graded.stdout
                        + graded.stderr
                        + "\n"
                        + grader_box.read("/logs/verifier/reward.json")
                    )
                    if patch_file.exists():
                        shutil.copy(patch_file, agent.scratch_root / f"{name}.patch")
            shutil.rmtree(patch_file.parent, ignore_errors=True)
        except RuntimeError as err:
            return {**row, "status": "run_failed", "why": str(err)}
        finally:
            if agent and scratch:
                agent.clean(tag, scratch)
    return verdict(row, rewards)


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
    attempts = args.attempts.split(",")
    agent = RagonAgent(Path(args.scratch).resolve(), args.cap) if "ragon" in attempts else None
    skip = done_tasks(Path(args.results))
    todo = [name for name in names if name not in skip]

    def one(name: str) -> dict[str, Any]:
        try:
            row = function(tasks_dir / name, attempts, agent)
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
        v.add_argument(
            "--attempts", default="reference,empty", help="comma list of reference, empty, ragon"
        )
        v.add_argument("--cap", type=int, default=DEFAULT_CAP, help="seconds per model attempt")
        v.add_argument(
            "--scratch", default="scratch", help="where a model attempt keeps its home and log"
        )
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
