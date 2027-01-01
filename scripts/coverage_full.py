"""Measure the coverage of every component once: the nightly full run (tracker #63).

`python scripts/coverage_full.py --out DIR` runs the whole Python suite, both TypeScript packages
and the tests of every ragon-rs crate under coverage, then prints the table of
`scripts/coverage.py` and every component below its floor. It needs a build host: the Rust part
wants `ragon-admin codex build` done before and `cargo-llvm-cov` on PATH. The three parts take
35 to 40 minutes each at most.

Failing tests do not stop it: a test the machine cannot run lowers a number, and the log names it.
A language that yields no report makes the run exit 1, so a dead run is never read as a good night.
"""

import argparse
import json
import os
import shutil
import subprocess
import sys
import tomllib
from collections.abc import Callable
from pathlib import Path
from typing import Final

from coverage import REGISTRY, ROOT

PYTHON: Final = "python"
TYPESCRIPT: Final = "typescript"
RUST: Final = "rust"
TS_PACKAGES: Final = {"ts:desktop-ui": "desktop/ui", "ts:desktop-electron": "desktop/electron"}
MUTATION: Final = ROOT / "tests/coverage/mutation_security.json"
MANIFEST: Final = "Cargo.toml"
MEMBERS: Final = "members = [\n"
WORKSPACE: Final = "workspace"
WEB_UI_DIST: Final = "RAGON_WEB_UI_DIST"
KEPT: Final = ("lines", "regions")
# Linking one test program takes about 3 GB, and Cargo has no limit of its own for links: more than
# this many at a time went over the 24 GB a build host gives one job.
MAX_LINKS: Final = 3


def run(argv: list[str], cwd: Path, log: Path, env: dict[str, str] | None = None) -> int:
    """Run one step with its output in a log file and say how it ended."""
    log.parent.mkdir(parents=True, exist_ok=True)
    with log.open("ab") as output:
        code = subprocess.run(
            argv,
            cwd=cwd,
            env=os.environ | (env or {}),
            stdin=subprocess.DEVNULL,
            stdout=output,
            stderr=subprocess.STDOUT,
            check=False,
        ).returncode
    sys.stdout.write(f"{log.stem}: exit {code}\n")
    sys.stdout.flush()
    return code


def measure_python(out: Path, workers: int) -> list[str]:
    """The whole suite under branch coverage; subprocesses a test starts count too."""
    data = out / "python-data"
    shutil.rmtree(data, ignore_errors=True)
    data.mkdir(parents=True)
    # An earlier run's report, which a run that dies would otherwise hand on as its own.
    report = out / "python.json"
    report.unlink(missing_ok=True)
    config = data / "rc"
    config.write_text(
        "[run]\nbranch = true\nparallel = true\nrelative_files = true\n"
        f"disable_warnings = no-data-collected\ndata_file = {data / 'data'}\n"
        f"source =\n    {ROOT / 'dreamference'}\n    {ROOT / 'scripts'}\n",
        encoding="utf-8",
    )
    tests = [sys.executable, "-m", "pytest", "tests/", "-q", "-n", str(workers)]
    run(tests, ROOT, out / "log/python.log", {"COVERAGE_PROCESS_START": str(config)})
    # Not `-m`: from scripts/ or the checkout that could pick up scripts/coverage.py.
    tool = str(Path(sys.executable).with_name("coverage"))
    run([tool, "combine", "-q", f"--rcfile={config}", str(data)], ROOT, out / "log/combine.log")
    run(
        [tool, "json", "-q", "-i", f"--rcfile={config}", "-o", str(report)],
        ROOT,
        out / "log/json.log",
    )
    return ["--python-json", str(report)] if report.is_file() else []


def measure_typescript(out: Path, workers: int) -> list[str]:
    """Both vitest packages; a package that is not installed yet is installed."""
    found = []
    for name, folder in TS_PACKAGES.items():
        package = ROOT / folder
        reports = out / folder.replace("/", "-")
        summary = reports / "coverage-summary.json"
        summary.unlink(missing_ok=True)
        log = out / f"log/{reports.name}.log"
        if not (package / "node_modules").is_dir():
            run(["npm", "ci", "--ignore-scripts", "--no-audit", "--no-fund"], package, log)
        argv = ["npx", "vitest", "run", "--coverage", "--coverage.reporter=json-summary"]
        argv += ["--coverage.reportOnFailure", f"--coverage.reportsDirectory={reports}"]
        run([*argv, f"--maxWorkers={workers}"], package, log)
        if summary.is_file():
            found += ["--ts-json", f"{name}={summary}"]
    return found if len(found) == 2 * len(TS_PACKAGES) else []


def rust_crates(source: Path) -> tuple[dict[str, Path], dict[str, Path]]:
    """The measured crates' folders by name: members of the Codex workspace, and the others.

    The others have a workspace of their own, or the prepared Codex source excludes them.
    """
    root = source.parent / MANIFEST
    text = root.read_text(encoding="utf-8") if root.is_file() else ""
    outside = tomllib.loads(text).get(WORKSPACE, {}).get("exclude", [])
    registry = tomllib.loads(REGISTRY.read_text(encoding="utf-8"))[RUST]
    skipped = {spec.get("package") for spec in registry.values() if spec.get("exclusion")}
    members: dict[str, Path] = {}
    alone: dict[str, Path] = {}
    for manifest in (source / MANIFEST, *sorted(source.glob(f"*/{MANIFEST}"))):
        data = tomllib.loads(manifest.read_text(encoding="utf-8"))
        name = data.get("package", {}).get("name")
        if name and name not in skipped:
            folder = manifest.parent.relative_to(source)
            apart = WORKSPACE in data or (Path(source.name) / folder).as_posix() in outside
            (alone if apart else members)[name] = folder
    return members, alone


def add_members(manifest: Path, folders: list[str]) -> None:
    """List the leaf crates no other crate needs as members of the exported workspace.

    The top crate is a member already, and naming its folder would undo every `exclude` below it.
    """
    text = manifest.read_text(encoding="utf-8")
    known = tomllib.loads(text)[WORKSPACE]["members"]
    extra = "".join(f'    "{folder}",\n' for folder in folders if folder not in known)
    if extra:
        manifest.write_text(text.replace(MEMBERS, MEMBERS + extra, 1), encoding="utf-8")


def keep_own_files(report: Path, source: Path, target: Path) -> None:
    """Write one crate's counts with paths from the checkout's root, without other sources."""
    if not report.is_file():
        return
    data = json.loads(report.read_text(encoding="utf-8"))
    files = [
        {
            "filename": f"ragon-rs/{Path(file['filename']).relative_to(source).as_posix()}",
            "summary": {key: file["summary"][key] for key in KEPT},
        }
        for file in data["data"][0]["files"]
        if Path(file["filename"]).is_relative_to(source)
    ]
    kept = {"type": data["type"], "version": data["version"], "data": [{"files": files}]}
    target.write_text(json.dumps(kept), encoding="utf-8")


def measure_rust(out: Path, workers: int, export: Path) -> list[str]:
    """Every crate's own tests under cargo-llvm-cov, one report per crate."""
    reports, raw = out / RUST, out / "rust-raw"
    for folder in (reports, raw):
        shutil.rmtree(folder, ignore_errors=True)
        folder.mkdir(parents=True)
    source = export / "codex-rs/ragon"
    members, alone = rust_crates(source)
    pinned = (source.parent / "rust-toolchain.toml").read_text(encoding="utf-8")
    env = {
        "CARGO_TARGET_DIR": str(out / "rust-target"),
        "CARGO_INCREMENTAL": "0",
        # The crates outside the workspace name no toolchain; the profile tools fit only this one.
        "RUSTUP_TOOLCHAIN": tomllib.loads(pinned)["toolchain"]["channel"],
        "CARGO_PROFILE_DEV_DEBUG": "none",
        "CARGO_PROFILE_TEST_DEBUG": "none",
        WEB_UI_DIST: os.environ.get(WEB_UI_DIST, str(ROOT / "desktop/ui/dist")),
    }
    # Counts of an earlier run in the same folder would be added to this one's.
    for stale in (out / "rust-target").glob("**/*.profraw"):
        stale.unlink()
    summary = ["--json", "--summary-only"]
    leaves = [f"{source.name}/{path}" for path in members.values() if path.name]
    add_members(export / "codex-rs" / MANIFEST, leaves)
    packages = [word for name in members for word in ("-p", name)]
    argv = ["cargo", "llvm-cov", "--no-report", "--ignore-run-fail"]
    run([*argv, "-j", str(workers), *packages], source.parent, out / "log/rust.log", env)
    for name in members:
        argv = ["cargo", "llvm-cov", "report", "-p", name, *summary]
        argv += ["--output-path", str(raw / f"{name}.json")]
        run(argv, source.parent, out / f"log/{name}.log", env)
        keep_own_files(raw / f"{name}.json", source, reports / f"{name}.json")
    for name, folder in alone.items():
        argv = ["cargo", "llvm-cov", "--ignore-run-fail", *summary, "-j", str(workers)]
        argv += ["--output-path", str(raw / f"{name}.json")]
        run(argv, source / folder, out / f"log/{name}.log", env)
        keep_own_files(raw / f"{name}.json", source, reports / f"{name}.json")
    missing = [name for name in members | alone if not (reports / f"{name}.json").is_file()]
    if missing:
        sys.stdout.write(f"No report for {', '.join(missing)}\n")
        return []
    return ["--rust-json", str(reports)]


def main() -> None:
    """Measure, print the table and the components below their floors."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--workers", type=int, default=6)
    parser.add_argument("--only", action="append", choices=(PYTHON, TYPESCRIPT, RUST))
    parser.add_argument(
        "--export",
        type=Path,
        default=Path("~/.cache/dreamference/ragon-codex/src"),
        help="the Codex source the ragon build prepared",
    )
    args = parser.parse_args()
    out = args.out.resolve()
    export = args.export.expanduser().resolve()
    steps: dict[str, Callable[[], list[str]]] = {
        PYTHON: lambda: measure_python(out, args.workers),
        TYPESCRIPT: lambda: measure_typescript(out, args.workers),
        RUST: lambda: measure_rust(out, min(args.workers, MAX_LINKS), export),
    }
    wanted = args.only or list(steps)
    given = {name: steps[name]() for name in steps if name in wanted}
    empty = [name for name, arguments in given.items() if not arguments]
    reports = [argument for arguments in given.values() for argument in arguments]
    if reports:
        table = [sys.executable, str(ROOT / "scripts/coverage.py"), "table", *reports]
        table += ["--mutation-json", str(MUTATION)]
        subprocess.run(table, check=True)
        rows = out / "table.json"
        with rows.open("w", encoding="utf-8") as output:
            subprocess.run([*table, "--json"], check=True, stdout=output)
        gate = [sys.executable, str(ROOT / "scripts/coverage_gate.py"), "under", str(rows)]
        sys.stdout.write("\n")
        sys.stdout.flush()
        subprocess.run(gate, check=True)
    if empty:
        sys.exit(f"Not measured: {', '.join(empty)}")


if __name__ == "__main__":
    main()
