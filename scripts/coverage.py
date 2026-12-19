#!/usr/bin/env python3
"""Test coverage for every code base in the repository: gather, record, ratchet.

Three code bases, three measurements (docs/dev/testing.md#test-coverage):

* ``python``: pytest-cov, line and branch, on ``dreamference/``.
* ``rust``: cargo-llvm-cov on the build host (never on the primary machine), per crate.
* ``typescript``: vitest's v8 coverage in ``desktop/electron`` and ``desktop/ui``.

``gather`` turns the raw reports in ``coverage/raw/`` into one normalised ``coverage/current.json``;
``baseline`` copies it to ``tests/coverage_baseline.json`` and renders ``docs/dev/coverage.md``;
``check`` compares current with baseline (the ratchet, also run by ``tests/test_coverage.py``);
``trend`` appends a dated row to the baseline's history and the table.

Normalised shape of a report: ``{"commit", "date", "codebases": {name: {"units": {unit: {"files":
{path: [lines_covered, lines_total, branches_covered, branches_total]}}}}}}``. Branch figures are 0/0
where a tool reports none (Rust on stable).
"""

from __future__ import annotations

import argparse
import copy
import datetime
import json
import os
import shlex
import shutil
import subprocess
import tempfile
import sys
from pathlib import Path
from typing import Any, Final

REPO: Final[Path] = Path(__file__).resolve().parent.parent
RAW: Final[Path] = REPO / "coverage" / "raw"
CURRENT: Final[Path] = REPO / "coverage" / "current.json"
BASELINE: Final[Path] = REPO / "tests" / "coverage_baseline.json"
DOC: Final[Path] = REPO / "docs" / "dev" / "coverage.md"
TOLERANCE: Final[float] = 0.5
"""Points a total or a unit may fall against the baseline before the ratchet fails."""
MIN_UNIT_LINES: Final[int] = 50
"""Units with fewer lines are noise (one test moves them several points): totals only."""
CODEBASES: Final[tuple[str, ...]] = ("python", "rust", "typescript")
STANDALONE: Final[tuple[str, ...]] = (
    "ragon-web-rs",
    "ragon-code-rs",
    "ragon-docs-rs",
    "ragon-rs/automations",
    "ragon-rs/automations-cli",
    "ragon-rs/automations-runner",
    "ragon-rs/automations-sched",
    "ragon-rs/profile",
    "ragon-rs/image-search",
    "ragon-rs/names",
    "ragon-rs/search-service",
)
"""Crates that are not members of the exported Codex workspace: each is measured in its own folder."""
UNMEASURED: Final[frozenset[str]] = frozenset()
"""Crates under ragon-rs/ that have no coverage unit (proc-macro and stand-in crates with no source llvm-cov reports)."""
RUST_PATH_DEPENDENCIES: Final[tuple[str, ...]] = (
    "ragon-rs/airgapped",
    "ragon-rs/safegit",
    "ragon-rs/node-locator",
    "ragon-rs/vectors",
    "ragon-rs/supervisor/sidecars",
)
"""Folders the standalone crates build against or read test vectors from."""
RUST_UNIT_BY_REPORT: Final[dict[str, str]] = {"rust-" + c.replace("/", "-"): c for c in STANDALONE}
"""Raw report name (rust-<crate with / as ->) -> the unit that run owns."""
TS_PACKAGES: Final[tuple[str, ...]] = ("desktop/electron", "desktop/ui")
MARK_BEGIN: Final[str] = "<!-- coverage:begin -->"
MARK_END: Final[str] = "<!-- coverage:end -->"


def percent(covered: int, total: int) -> float | None:
    """Return covered/total as a percentage, or None when nothing was measured."""
    return None if total == 0 else round(100.0 * covered / total, 2)


def _entry(lines: dict[str, Any], branches: dict[str, Any] | None) -> list[int]:
    """Build one file's four counters from tool-specific line and branch records."""
    b = branches or {}
    return [
        int(lines["covered"]),
        int(lines["count"]),
        int(b.get("covered", 0)),
        int(b.get("count", 0)),
    ]


def python_files(raw: dict[str, Any]) -> dict[str, dict[str, dict[str, list[int]]]]:
    """Normalise a coverage.py JSON report: unit = the first package under dreamference/."""
    units: dict[str, dict[str, list[int]]] = {}
    for path, data in raw["files"].items():
        s = data["summary"]
        rel = path.split("dreamference/", 1)[-1] if path.startswith("/") else path
        rel = rel if rel.startswith("dreamference/") else "dreamference/" + rel
        parts = rel.split("/")
        unit = "/".join(parts[:2]) if len(parts) > 2 else "dreamference"
        counters = [
            s["covered_lines"],
            s["num_statements"],
            s.get("covered_branches", 0),
            s.get("num_branches", 0),
        ]
        units.setdefault(unit, {})[rel] = [int(v) for v in counters]
    return {u: {"files": f} for u, f in sorted(units.items())}


def rust_unit(path: str) -> tuple[str, str] | None:
    """Map a file path from llvm-cov to (crate, repository-relative path); None to drop it."""
    if "/tests/" in path or "/test_home" in path or "/.cargo/" in path or "/rustc/" in path:
        return None
    if "/codex-rs/ragon/" in path:
        rest = path.split("/codex-rs/ragon/", 1)[1]
        head = rest.split("/", 1)[0]
        if "/" not in rest:
            head = "src"
        return ("ragon-rs (launcher)" if head == "src" else "ragon-rs/" + head), "ragon-rs/" + rest
    parts = path.split("/")
    for i, part in enumerate(parts):
        if part in ("ragon-web-rs", "ragon-code-rs", "ragon-docs-rs"):
            return part, "/".join(parts[i:])
        if part == "ragon-rs" and i + 1 < len(parts):
            return "ragon-rs/" + parts[i + 1], "/".join(parts[i:])
    return None


def rust_files(
    reports: list[tuple[str | None, dict[str, Any]]],
) -> dict[str, dict[str, dict[str, list[int]]]]:
    """Normalise llvm-cov JSON summaries, one (unit, report) per run; a file seen twice keeps the better count.

    A run of a standalone crate also reports the path dependencies it compiled (``../ragon-rs/airgapped``)
    with only that crate's tests behind them: such a run keeps its own unit and nothing else (unit None
    = the Codex workspace run, which owns every leaf crate in it).
    """
    units: dict[str, dict[str, list[int]]] = {}
    for only, raw in reports:
        for item in raw["data"][0]["files"]:
            mapped = rust_unit(item["filename"])
            if mapped is None or (only is not None and mapped[0] != only):
                continue
            unit, rel = mapped
            counters = _entry(item["summary"]["lines"], item["summary"].get("branches"))
            old = units.setdefault(unit, {}).get(rel)
            if old is None or counters[0] > old[0]:
                units[unit][rel] = counters
    return {u: {"files": f} for u, f in sorted(units.items())}


def ts_files(package: str, raw: dict[str, Any]) -> dict[str, list[int]]:
    """Normalise a vitest json-summary report of one package into repository-relative files."""
    files: dict[str, list[int]] = {}
    for path, data in raw.items():
        if path == "total":
            continue
        rel = path.split(f"{package}/", 1)[1] if f"{package}/" in path else path
        files[f"{package}/{rel}"] = _entry(
            {"covered": data["lines"]["covered"], "count": data["lines"]["total"]},
            {"covered": data["branches"]["covered"], "count": data["branches"]["total"]},
        )
    return files


def gather() -> dict[str, Any]:
    """Read every raw report under coverage/raw/ and return the normalised report."""
    codebases: dict[str, Any] = {}
    py = RAW / "py.json"
    if py.is_file():
        codebases["python"] = {"units": python_files(json.loads(py.read_text()))}
    rust = [
        (
            None if p.stem == "rust-workspace" else RUST_UNIT_BY_REPORT.get(p.stem, p.stem),
            json.loads(p.read_text()),
        )
        for p in sorted(RAW.glob("rust-*.json"))
    ]
    if rust:
        codebases["rust"] = {"units": rust_files(rust)}
    units: dict[str, Any] = {}
    for package in TS_PACKAGES:
        f = RAW / ("ts-" + package.replace("/", "-") + ".json")
        if f.is_file():
            units[package] = {"files": ts_files(package, json.loads(f.read_text()))}
    if units:
        codebases["typescript"] = {"units": units}
    commit = subprocess.run(
        ["git", "rev-parse", "--short=9", "HEAD"], cwd=REPO, capture_output=True, text=True
    )
    return {
        "commit": commit.stdout.strip(),
        "date": datetime.datetime.now(datetime.UTC).strftime("%Y-%m-%d"),
        "codebases": codebases,
    }


def counters(files: dict[str, list[int]]) -> list[int]:
    """Sum the four counters of a set of files."""
    return [sum(v[i] for v in files.values()) for i in range(4)]


def unit_totals(report: dict[str, Any]) -> dict[str, dict[str, list[int]]]:
    """Return {codebase: {unit: counters}} plus the codebase total under the key ''."""
    out: dict[str, dict[str, list[int]]] = {}
    for name, cb in report["codebases"].items():
        per = {u: counters(d["files"]) for u, d in cb["units"].items()}
        per[""] = [sum(c[i] for c in per.values()) for i in range(4)]
        out[name] = per
    return out


def compare(
    baseline: dict[str, Any], current: dict[str, Any], tolerance: float = TOLERANCE
) -> list[str]:
    """Return the ratchet's complaints: totals and units that fell, new modules without tests.

    Args:
        baseline: The recorded report.
        current: A fresh report; only the code bases it holds are compared.
        tolerance: Points a figure may fall.
    """
    problems: list[str] = []
    # Only what the fresh report measured is compared: a run of three crates does not owe the other crates' lines.
    trimmed = copy.deepcopy(baseline)
    for name, cb in trimmed["codebases"].items():
        measured = current["codebases"].get(name, {}).get("units", {})
        cb["units"] = {u: d for u, d in cb["units"].items() if u in measured}
    base, cur = unit_totals(trimmed), unit_totals(current)
    for name, units in cur.items():
        for unit, c in units.items():
            b = base.get(name, {}).get(unit)
            label = f"{name} {unit or 'total'}"
            if b is None:
                continue
            small = b[1] < MIN_UNIT_LINES and unit != ""
            pb, pc = percent(b[0], b[1]), percent(c[0], c[1])
            if not small and pb is not None and (pc is None or pc < pb - tolerance):
                problems.append(
                    f"{label}: lines {pc}% fell below the baseline {pb}% by more than {tolerance} points"
                )
            bb, bc = percent(b[2], b[3]), percent(c[2], c[3])
            if unit == "" and bb is not None and (bc is None or bc < bb - tolerance):
                problems.append(
                    f"{label}: branches {bc}% fell below the baseline {bb}% by more than {tolerance} points"
                )
        known = {
            f
            for u in baseline["codebases"].get(name, {}).get("units", {}).values()
            for f in u["files"]
        }
        for unit, data in current["codebases"][name]["units"].items():
            for path, v in data["files"].items():
                if path not in known and v[1] > 0 and v[0] == 0:
                    problems.append(
                        f"{name} {path}: a new module with no covered line (it needs tests)"
                    )
    return problems


def fmt(value: float | None) -> str:
    """Format a percentage, or a dash when nothing was measured."""
    return "-" if value is None else f"{value:.1f}"


def table(report: dict[str, Any], baseline: dict[str, Any] | None = None) -> str:
    """Render one table per code base; with a baseline, a column of the change in points."""
    lines: list[str] = []
    for name, per in unit_totals(report).items():
        lines += [
            f"### {name}",
            "",
            "| Unit | Lines % | Branches % | Lines covered / total |"
            + (" Δ lines |" if baseline else ""),
            "| --- | ---: | ---: | ---: |" + (" ---: |" if baseline else ""),
        ]
        for unit, c in sorted(per.items(), key=lambda kv: (kv[0] == "", kv[0])):
            row = f"| {unit or '**total**'} | {fmt(percent(c[0], c[1]))} | {fmt(percent(c[2], c[3]))} | {c[0]} / {c[1]} |"
            if baseline:
                b = unit_totals(baseline).get(name, {}).get(unit)
                pb = percent(b[0], b[1]) if b else None
                pc = percent(c[0], c[1])
                row += (
                    " new |"
                    if b is None
                    else f" {'-' if pb is None or pc is None else f'{pc - pb:+.1f}'} |"
                )
            lines.append(row)
        lines.append("")
    return "\n".join(lines)


def render_doc(baseline: dict[str, Any]) -> str:
    """Render the generated part of docs/dev/coverage.md from the baseline."""
    history = baseline.get("history", [])
    rows = [
        "| Date | Commit | " + " | ".join(CODEBASES) + " |",
        "| --- | --- | " + " | ".join("---:" for _ in CODEBASES) + " |",
    ]
    for h in history:
        rows.append(
            f"| {h['date']} | {h['commit']} | "
            + " | ".join(fmt(h["lines"].get(c)) for c in CODEBASES)
            + " |"
        )
    totals = {c: percent(per[""][0], per[""][1]) for c, per in unit_totals(baseline).items()}
    head = f"Baseline of {baseline['date']} at commit `{baseline['commit']}` (line coverage %; branches where the tool reports them).\n\n"
    summary = "| Code base | Lines % | Branches % |\n| --- | ---: | ---: |\n"
    for c, per in unit_totals(baseline).items():
        summary += f"| {c} | {fmt(totals[c])} | {fmt(percent(per[''][2], per[''][3]))} |\n"
    return head + summary + "\n" + table(baseline) + "\n#### Trend\n\n" + "\n".join(rows) + "\n"


def write_doc(baseline: dict[str, Any]) -> None:
    """Replace the generated block of docs/dev/coverage.md (the prose around it is hand-written)."""
    text = DOC.read_text()
    start, end = text.index(MARK_BEGIN) + len(MARK_BEGIN), text.index(MARK_END)
    DOC.write_text(text[:start] + "\n\n" + render_doc(baseline) + "\n" + text[end:])


def history_row(report: dict[str, Any], baseline: dict[str, Any] | None = None) -> dict[str, Any]:
    """One trend row: the date, the commit and each code base's line coverage.

    A code base the run measured only in part (a hosted runner has no export of the Codex workspace)
    is left out of the row: a total over some of its units would show a fall that is not one.
    """
    lines: dict[str, float | None] = {}
    for name, per in unit_totals(report).items():
        recorded = set(baseline["codebases"].get(name, {}).get("units", {})) if baseline else set()
        if recorded <= set(report["codebases"][name]["units"]):
            lines[name] = percent(per[""][0], per[""][1])
    return {"date": report["date"], "commit": report["commit"], "lines": lines}


def run_python(extra: list[str]) -> int:
    """Run the Python suite with line and branch coverage; the caller holds the heavy lock."""
    RAW.mkdir(parents=True, exist_ok=True)
    workers = [] if "-n" in extra else ["-n", "6"]
    cmd = [
        sys.executable,
        "-m",
        "pytest",
        "tests/",
        "-q",
        *workers,
        "--cov=dreamference",
        "--cov-branch",
        f"--cov-report=json:{RAW / 'py.json'}",
        *extra,
    ]
    return subprocess.call(cmd, cwd=REPO)


def run_ts() -> int:
    """Run vitest with v8 coverage in both TypeScript packages."""
    RAW.mkdir(parents=True, exist_ok=True)
    status = 0
    for package in TS_PACKAGES:
        out = RAW / ("ts-" + package.replace("/", "-"))
        cmd = [
            "npx",
            "vitest",
            "run",
            "--coverage.enabled",
            "--coverage.provider=v8",
            "--coverage.reporter=json-summary",
            f"--coverage.reportsDirectory={out}",
            "--coverage.include=src/**",
        ]
        status |= subprocess.call(cmd, cwd=REPO / package)
        summary = out / "coverage-summary.json"
        if summary.is_file():
            (RAW / (out.name + ".json")).write_text(summary.read_text())
    return status


def run_rust(host: str) -> int:
    """Export the sources, copy them to the build host, measure there and fetch the summaries."""
    sys.path.insert(0, str(REPO))
    from dreamference.runner.codex_branded_builder import CodexBrandedBuilder as Builder

    work = f"work/coverage-{REPO.name}"
    stage = Path(tempfile.mkdtemp(prefix="coverage-stage-"))
    try:
        src = stage / "src"
        if (
            not Builder.prepare_source(str(src))
            or (v8env := Builder.fetch_rusty_v8(str(src))) is None
        ):
            return 2
        repo = stage / "repo"
        for crate in (*STANDALONE, "contracts", *RUST_PATH_DEPENDENCIES):
            (repo / crate).parent.mkdir(parents=True, exist_ok=True)
            subprocess.check_call(
                ["rsync", "-a", "--exclude", "target", f"{REPO / crate}/", f"{repo / crate}/"]
            )
        v8 = Path(v8env["RUSTY_V8_ARCHIVE"]).parent
        subprocess.check_call(["ssh", host, f"mkdir -p {work}"])
        # Each tree on its own: the target directories, v8, the script and the earlier output beside them stay.
        for name in ("src", "repo"):
            subprocess.check_call(
                [
                    "rsync",
                    "-a",
                    "--delete",
                    "--exclude",
                    "target",
                    f"{stage / name}/",
                    f"{host}:{work}/{name}/",
                ]
            )
        subprocess.check_call(
            ["rsync", "-a", "--delete", str(v8) + "/", f"{host}:{work}/v8/{v8.name}/"]
        )
        subprocess.check_call(
            [
                "scp",
                "-q",
                str(REPO / "scripts" / "coverage_rust_remote.sh"),
                f"{host}:{work}/run.sh",
            ]
        )
    finally:
        shutil.rmtree(stage, ignore_errors=True)
    only = os.environ.get("COVERAGE_ONLY", "")
    env = f"COVERAGE_ONLY={shlex.quote(only)} " if only else ""
    status = subprocess.call(["ssh", host, f'cd ~ && {env}bash {work}/run.sh "$PWD/{work}"'])
    RAW.mkdir(parents=True, exist_ok=True)
    if not only:
        for old in RAW.glob("rust-*.json"):
            old.unlink()
    subprocess.check_call(["rsync", "-a", f"{host}:{work}/out/", str(RAW / "rust-out") + "/"])
    for p in (RAW / "rust-out").glob("*.json"):
        p.rename(RAW / f"rust-{p.name}")
    wanted = set(only.split())
    for crate in ("workspace", *STANDALONE):
        name = crate.replace("/", "-")
        if wanted and crate not in wanted:
            continue
        if not (RAW / f"rust-{name}.json").is_file():
            print(f"❌ no report for {crate}: see {work}/out/{name}.log on the build host")
            status = status or 1
    return status


def main() -> int:
    """Dispatch the sub-commands."""
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = parser.add_subparsers(dest="cmd", required=True)
    sub.add_parser(
        "python",
        help="run the Python suite with coverage into coverage/raw/py.json; "
        "further arguments go to pytest (default -n 6)",
    )
    sub.add_parser("typescript", help="run vitest coverage in both desktop packages")
    rs = sub.add_parser("rust", help="measure every crate on the build host")
    rs.add_argument(
        "--host",
        default=os.environ.get("COVERAGE_RUST_HOST"),
        help="the build host (ssh name); default $COVERAGE_RUST_HOST",
    )
    sub.add_parser("gather", help="normalise coverage/raw/* into coverage/current.json")
    sub.add_parser(
        "baseline", help="record coverage/current.json as the baseline and re-render the doc"
    )
    sub.add_parser(
        "check", help="the ratchet: fail if coverage/current.json fell below the baseline"
    )
    sub.add_parser(
        "table", help="print the markdown table of coverage/current.json against the baseline"
    )
    sub.add_parser("trend", help="append the current figures to the baseline's history and the doc")
    args, extra = parser.parse_known_args()
    if extra and args.cmd != "python":
        parser.error(f"unrecognized arguments: {' '.join(extra)}")
    if args.cmd == "python":
        return run_python(extra)
    if args.cmd == "typescript":
        return run_ts()
    if args.cmd == "rust":
        if not args.host:
            parser.error("rust needs --host or COVERAGE_RUST_HOST: the ssh name of the build host")
        return run_rust(args.host)
    if args.cmd == "gather":
        CURRENT.parent.mkdir(parents=True, exist_ok=True)
        CURRENT.write_text(json.dumps(gather(), indent=1, sort_keys=True) + "\n")
        print(table(json.loads(CURRENT.read_text())))
        return 0
    current = json.loads(CURRENT.read_text()) if CURRENT.is_file() else None
    baseline = json.loads(BASELINE.read_text()) if BASELINE.is_file() else None
    if args.cmd == "baseline":
        assert current is not None, "run gather first"
        current["history"] = (baseline or {}).get("history", []) + [history_row(current)]
        BASELINE.write_text(json.dumps(current, indent=1, sort_keys=True) + "\n")
        write_doc(current)
        return 0
    assert current is not None and baseline is not None, (
        "need coverage/current.json and the baseline"
    )
    if args.cmd == "table":
        print(table(current, baseline))
        return 0
    if args.cmd == "trend":
        baseline["history"] = baseline.get("history", []) + [history_row(current, baseline)]
        BASELINE.write_text(json.dumps(baseline, indent=1, sort_keys=True) + "\n")
        write_doc(baseline)
        return 0
    problems = compare(baseline, current)
    for problem in problems:
        print("❌", problem)
    print(table(current, baseline))
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
