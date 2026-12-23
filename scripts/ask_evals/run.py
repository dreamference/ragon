"""`ask-evals`: runs the phone-chat scenarios against the real `ragon` and scores them.

See specs/DREAMFERENCE_RAGON_ASSISTANT_EVALS.md §5, §9.

    python run.py --reps 1,2,3 [--only s6-,s7-] [--out results/new.jsonl] [--model-port 8000]
    python run.py --plan                 the scenarios and what each run would do; runs nothing
    python run.py --rescore RUNS_DIR     scores runs already on disk again, with no model

Every run happens in a jail (`bwrap --unshare-net`): its only network is its own loopback, where
the stand-in SearXNG and proxy listen, and the model server comes in through a Unix socket joined
to `127.0.0.1:<model-port>` outside. `--model-port 18000` reaches the engine behind the model gate
(the night slot, which holds the gate). Each scenario run gets a fresh `CODEX_HOME` and scratch
folder under `--runs`, never under `/tmp` (Codex refuses its helper aliases there).
"""

from __future__ import annotations

import argparse
import contextlib
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path
from typing import TYPE_CHECKING, Final

HERE: Final[Path] = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

from askevals import checks, images, rollout  # noqa: E402
from askevals.standins import read_log  # noqa: E402

if TYPE_CHECKING:
    from askevals.gate import GateHold

SCENARIOS: Final[Path] = HERE / "scenarios"
DEFAULT_RUNS: Final[Path] = Path.home() / ".cache" / "dreamference" / "ask-evals" / "runs"
DARWIN_PLATFORM: Final[str] = "darwin"
# sockaddr_un.sun_path holds 104 bytes on Darwin (103 + NUL) and 108 on Linux (107 + NUL).
UNIX_SOCKET_LIMIT: Final[int] = 104 if sys.platform == DARWIN_PLATFORM else 108


def load(only: str | None) -> list[dict]:
    """The scenarios, by id, filtered by comma-separated id prefixes."""
    found = [json.loads(p.read_text(encoding="utf-8")) for p in sorted(SCENARIOS.glob("*.json"))]
    if only:
        prefixes = [p.strip() for p in only.split(",") if p.strip()]
        found = [s for s in found if any(s["id"].startswith(p) for p in prefixes)]
    return found


def prepare(scenario: dict, root: Path, seed: int) -> Path:
    """Draws the scenario's images into `root` and writes the scenario the session reads."""
    root.mkdir(parents=True, exist_ok=True)
    prepared = json.loads(json.dumps(scenario))
    for t, turn in enumerate(prepared["turns"]):
        names = []
        for i, image in enumerate(turn.get("images", [])):
            name = f"image-{t}-{i}.png"
            images.draw(image["kind"], root / name, image.get("spec"), seed=seed + i)
            names.append(name)
        if names:
            turn["images"] = names
    path = root / "scenario.json"
    path.write_text(json.dumps(prepared, ensure_ascii=False, indent=2))
    return path


def model_info(port: int) -> dict:
    """The model server's `/model_info` (a read-only probe the gate lets through), or {}."""
    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/model_info", timeout=10) as answer:
            return json.loads(answer.read())
    except (OSError, ValueError):
        return {}


def session_command(
    scenario_path: Path, run_dir: Path, args: argparse.Namespace, socket_path: str | None
) -> list[str]:
    """The command that runs one scenario's session, jailed unless `--no-jail`."""
    session = [
        sys.executable if args.no_jail else "python3",
        "-I",
        str(HERE / "askevals" / "session.py"),
        str(scenario_path),
        str(run_dir / "out"),
        "--home",
        str(run_dir / "home"),
        "--workspace",
        str(run_dir / "workspace"),
        "--ragon",
        args.ragon,
    ]
    if socket_path:
        session += ["--model-socket", socket_path]
    if args.no_jail:
        return session
    return ["bwrap", "--unshare-net", "--die-with-parent", "--dev-bind", "/", "/", "--", *session]


def score_run(scenario: dict, run_dir: Path) -> dict:
    """One run's record, from what its session left on disk."""
    out = run_dir / "out"
    records = (
        [json.loads(line) for line in (out / "turns.jsonl").read_text(encoding="utf-8").splitlines()]
        if (out / "turns.jsonl").exists()
        else []
    )
    turns = rollout.read_home(run_dir / "home")
    result = checks.score(scenario, turns, records, read_log(out / "web.jsonl"))
    (out / "answers.txt").write_text("\n\n=====\n\n".join(t.answer for t in turns))
    return {
        "scenario": scenario["id"],
        "family": scenario["family"],
        "pass": result.passed,
        "failures": result.failures,
        **result.columns,
    }


def start_forwarder(port: int) -> tuple[subprocess.Popen, str]:
    """Starts the Unix-socket forwarder to the model port; returns the process and its socket path."""
    runtime = os.environ.get("XDG_RUNTIME_DIR") or str(Path.home() / ".cache")
    name = f"ask-evals-{os.getpid()}.sock"
    path = str(Path(runtime) / name)
    if len(path.encode()) >= UNIX_SOCKET_LIMIT:
        short_dir = Path(tempfile.mkdtemp(prefix="ask-evals-", dir="/tmp"))
        short_dir.chmod(0o700)
        path = str(short_dir / name)
    process = subprocess.Popen(
        [
            sys.executable,
            "-I",
            str(HERE / "askevals" / "forward.py"),
            "unix",
            path,
            "127.0.0.1",
            str(port),
        ]
    )
    for _ in range(50):
        if Path(path).exists():
            break
        time.sleep(0.1)
    return process, path


def summary(records: list[dict]) -> list[str]:
    """One line per scenario: its verdict over the repetitions and its first failure."""
    by_id: dict[str, list[dict]] = {}
    for record in records:
        by_id.setdefault(record["scenario"], []).append(record)
    lines = []
    for sid, runs in sorted(by_id.items()):
        verdict = checks.decide([r["pass"] for r in runs if not r.get("skipped")])
        mark = {True: "pass", False: "FAIL", None: "skip"}[verdict]
        failure = next((r["failures"][0] for r in runs if r["failures"]), "")
        calls = [r.get("tool_calls", 0) for r in runs]
        lines.append(
            f"{mark:4}  {sid:32} {sum(r['pass'] for r in runs)}/{len(runs)}  "
            f"calls {calls}  {failure}"
        )
    lines += citation_rate(records)
    return lines


def citation_rate(records: list[dict]) -> list[str]:
    """The share of citations fetched in the session and supporting their claim, over all runs."""
    cited = sum(r.get("cited", 0) for r in records)
    if not cited:
        return []
    fetched = sum(r.get("cited_fetched", 0) for r in records)
    supported = sum(r.get("cited_supported", 0) for r in records)
    return [
        f"citations: {cited}, fetched {fetched / cited:.0%}, supporting {supported / cited:.0%}"
    ]


def _parse(argv: list[str] | None) -> argparse.Namespace:
    """Builds the argument parser and parses argv."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--reps", default="1")
    parser.add_argument("--only", help="comma-separated scenario id prefixes")
    parser.add_argument("--out", default=str(HERE / "results" / "new.jsonl"))
    parser.add_argument("--runs", default=str(DEFAULT_RUNS / time.strftime("%Y%m%d-%H%M%S")))
    parser.add_argument("--model-port", type=int, default=8000)
    parser.add_argument("--ragon", default="ragon")
    parser.add_argument(
        "--prompt", help="run every scenario under this named prompt (an A/B against the Ask one)"
    )
    parser.add_argument("--plan", action="store_true", help="print the plan; run nothing")
    parser.add_argument("--rescore", help="score the runs under this directory again")
    parser.add_argument("--no-jail", action="store_true", help="tests only: run sessions unjailed")
    parser.add_argument(
        "--no-model", action="store_true", help="tests only: no forwarder, no probe"
    )
    parser.add_argument(
        "--hold-gate",
        metavar="LABEL",
        help="close the model gate while the suite runs (the night slot; needs --model-port 18000)",
    )
    args = parser.parse_args(argv)
    if args.no_jail and not args.no_model:
        parser.error("--no-jail is for tests with no model: a real run is always jailed")
    return args


def _scenarios(args: argparse.Namespace) -> list[dict]:
    """The scenarios to run, with a named prompt forced onto each when given."""
    scenarios = load(args.only)
    if args.prompt:
        for scenario in scenarios:
            scenario["prompt"] = args.prompt
    return scenarios


def _print_plan(scenarios: list[dict], reps: list[int]) -> int:
    """Prints the scenarios and the repetition count; runs nothing."""
    for s in scenarios:
        print(  # noqa: T201 - CLI output
            f"{s['id']:32} {s['family']:4} turns {len(s['turns'])}  failures {s['failure']}"
            f"{'  vision' if s.get('requires_vision') else ''}"
        )
    print(f"{len(scenarios)} scenarios x {len(reps)} repetitions")  # noqa: T201 - CLI output
    return 0


def _rescore(scenarios: list[dict], rescore: str, out: Path) -> int:
    """Scores the runs under `rescore` again and writes the records to `out`."""
    by_id = {s["id"]: s for s in scenarios}
    records = []
    for run_dir in sorted(Path(rescore).glob("*-r*")):
        sid = run_dir.name.rsplit("-r", 1)[0]
        if sid in by_id:
            records.append(
                {**score_run(by_id[sid], run_dir), "rep": int(run_dir.name.rsplit("-r", 1)[1])}
            )
    out.write_text("".join(json.dumps(r, ensure_ascii=False) + "\n" for r in records))
    print("\n".join(summary(records)))  # noqa: T201 - CLI output
    return 0


def _start_model(port: int) -> tuple[bool, subprocess.Popen, str] | None:
    """Probes the model server and starts the forwarder; None when no server answers."""
    info = model_info(port)
    if not info:
        print(  # noqa: T201 - CLI output
            f"❌ No model server answers on 127.0.0.1:{port}.", file=sys.stderr
        )
        return None
    return (bool(info.get("has_image_understanding", True)), *start_forwarder(port))


def _scenario_record(
    scenario: dict,
    rep: int,
    runs: Path,
    args: argparse.Namespace,
    socket_path: str | None,
    vision: bool,
) -> dict:
    """Runs one scenario's one repetition and returns its scored record."""
    run_dir = runs / f"{scenario['id']}-r{rep}"
    if scenario.get("requires_vision") and not vision:
        record = {
            "scenario": scenario["id"],
            "family": scenario["family"],
            "rep": rep,
            "pass": False,
            "skipped": True,
            "failures": ["the served model takes no images"],
        }
    else:
        shutil.rmtree(run_dir, ignore_errors=True)
        path = prepare(scenario, run_dir, seed=rep)
        started = time.time()
        subprocess.run(session_command(path, run_dir, args, socket_path), check=False)
        record = {
            **score_run(scenario, run_dir),
            "rep": rep,
            "wall_s": round(time.time() - started, 1),
        }
    return record


def _log_record(record: dict, out: Path, hold: GateHold | None) -> None:
    """Advances the gate hold, appends the record to `out` and prints it."""
    if hold:
        hold.advance()
    with out.open("a") as log:
        log.write(json.dumps(record, ensure_ascii=False) + "\n")
    print(json.dumps(record, ensure_ascii=False), flush=True)  # noqa: T201 - CLI output


def _stop(
    hold: GateHold | None, forwarder: subprocess.Popen | None, socket_path: str | None
) -> None:
    """Releases the gate hold, stops the forwarder and removes its socket."""
    if hold:
        hold.__exit__()
    if forwarder:
        forwarder.terminate()
    if socket_path:
        sock = Path(socket_path)
        if sock.exists():
            sock.unlink()
        if (
            sock.parent.name.startswith("ask-evals-")
            and sock.parent.parent.resolve() == Path("/tmp").resolve()
        ):
            with contextlib.suppress(OSError):
                sock.parent.rmdir()


def main(argv: list[str] | None = None) -> int:
    """Runs, plans or rescores the suite; returns the exit status."""
    args = _parse(argv)
    scenarios = _scenarios(args)
    reps = [int(r) for r in args.reps.split(",") if r]
    if args.plan:
        return _print_plan(scenarios, reps)
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    if args.rescore:
        return _rescore(scenarios, args.rescore, out)
    if not args.no_jail and not shutil.which("bwrap"):
        print(  # noqa: T201 - CLI output
            "❌ bwrap is not installed; the suite never runs unjailed.", file=sys.stderr
        )
        return 2
    vision = True
    forwarder, socket_path = None, None
    if not args.no_model:
        started = _start_model(args.model_port)
        if started is None:
            return 2
        vision, forwarder, socket_path = started
    runs = Path(args.runs)
    records = []
    # A stop (the night slot's `timeout`, `systemctl stop`) must still open the gate, stop the
    # forwarder and remove its socket: SIGTERM becomes an exit that runs the `finally` below.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    hold = None
    if args.hold_gate:
        from askevals.gate import GateHold

        hold = GateHold(args.hold_gate, total=len(scenarios) * len(reps)).__enter__()
    try:
        for rep in reps:
            for scenario in scenarios:
                record = _scenario_record(scenario, rep, runs, args, socket_path, vision)
                records.append(record)
                _log_record(record, out, hold)
    finally:
        _stop(hold, forwarder, socket_path)
    print("\n".join(summary(records)))  # noqa: T201 - CLI output
    return 0


if __name__ == "__main__":
    sys.exit(main())
