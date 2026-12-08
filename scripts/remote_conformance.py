#!/usr/bin/env python3
r"""The remote-sessions conformance runner (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §10, row RS12).

Runs T1 to T18 for every host platform of the §14.3 table in one invocation and writes one report
(``--out`` gets ``<name>.md`` and ``<name>.json``) with every T on every platform. A cell is one
of:

* ``pass`` / ``fail``: the T's command ran on this machine, for a platform this machine stands for;
* ``missing``: the T's test files are not in this tree (its row has not landed); this counts as red;
* ``skipped``: the cell cannot run here, with its reason (a platform with no machine in this run,
  a T that needs a node set, a T the platform does not host). Skips are never green.

The verdict is ``green`` only when every cell passes, ``incomplete`` when nothing failed or is
missing but some cell is skipped, and ``red`` otherwise. Machine-free by itself: the runner starts
only the commands in ``MANIFEST`` (pytest and cargo against stand-ins on loopback), never a model
server, an account or the network; ``--dry-run`` starts nothing and reports what would run.

    remote_conformance.py [--here PLATFORM[,PLATFORM]] [--only T1,T13] [--out DIR] [--dry-run]

Exit codes: 0 green, 1 red or incomplete, 2 bad input.
"""

from __future__ import annotations

import argparse
import json
import platform as _platform
import subprocess
import sys
import time
from collections.abc import Callable, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import Final

OK: Final[int] = 0
OPEN: Final[int] = 1
ERROR: Final[int] = 2

ROOT: Final[Path] = Path(__file__).resolve().parent.parent

# The columns of §14.3. A Linux RTX node is a Linux node: its column is linux-amd.
PLATFORMS: Final[tuple[str, ...]] = (
    "dgx-spark",
    "linux-amd",
    "windows-amd",
    "windows-rtx",
    "macos",
)
TESTS: Final[tuple[str, ...]] = tuple(f"T{n}" for n in range(1, 19))
TAIL_LINES: Final[int] = 25
DEFAULT_TIMEOUT_S: Final[int] = 1800
PASS: Final[str] = "pass"
FAIL: Final[str] = "fail"
MISSING: Final[str] = "missing"
SKIPPED: Final[str] = "skipped"
GREEN: Final[str] = "green"
PY_SLOT: Final[str] = "{python}"
DARWIN: Final[str] = "darwin"
WIN32: Final[str] = "win32"


@dataclass(frozen=True)
class Spec:
    """One T: what it checks, who owns it, and how it runs on this tree."""

    title: str
    row: str  # the RS row that builds the test
    files: tuple[str, ...] = ()  # test files that must exist for it to run
    argv: tuple[str, ...] = ()  # "{python}" is the interpreter; empty: nothing to run yet
    platforms: tuple[str, ...] = PLATFORMS  # platforms whose host this command can stand for
    needs_node: str = ""  # non-empty: the box this T needs, so it is skipped without one


_LINUX = ("dgx-spark", "linux-amd")
_PY = ("{python}", "-m", "pytest", "-q", "-p", "no:cacheprovider")

MANIFEST: Final[dict[str, Spec]] = {
    "T1": Spec("Linux trust: the installer's CA step in a Debian and a Fedora container", "RS0"),
    "T2": Spec("the flag and value checks of the remote and listen flags", "RS0"),
    "T3": Spec("config keys and env vars: same defaults and effects", "RS0"),
    "T4": Spec("an unmodified Codex against the Ragon front door", "RS9"),
    "T5": Spec("ragon --remote against an unmodified Codex app-server", "RS9"),
    "T6": Spec("three clients on one thread", "RS9"),
    "T7": Spec("disconnect and reconnect", "RS9"),
    "T8": Spec("slow consumer and overload", "RS9"),
    "T9": Spec("file transfer and remote exec through the front door", "RS9"),
    "T10": Spec("Origin 403, bad bearer 401, readyz and healthz", "RS0"),
    "T11": Spec("vendor requests reach the primary, every constant of Appendix C", "RS5"),
    "T12": Spec("the egress audit sees only the primary", "RS0"),
    "T13": Spec(
        "placement and forwarding with two in-process gates",
        "RS1",
        files=("tests/test_model_gate_placement.py",),
        argv=(*_PY, "tests/test_model_gate_placement.py"),
        platforms=_LINUX,
    ),
    "T14": Spec(
        "a real node set over the LAN and overlay; Windows and macOS clients",
        "RS8",
        needs_node="a real node set and a Windows and a macOS client",
    ),
    "T15": Spec("relay: a controller reconnect keeps the session", "RS3"),
    "T16": Spec("cloud tasks as node jobs", "RS4"),
    "T17": Spec(
        "the router: threads on two nodes, merged thread/list",
        "RS2",
        files=("tests/test_model_gate_router.py",),
        argv=(*_PY, "tests/test_model_gate_router.py"),
        platforms=_LINUX,
    ),
    "T18": Spec("plugins: the build-time mirror and its manifest", "RS6"),
}


@dataclass
class Cell:
    """One T on one platform."""

    status: str  # pass | fail | missing | skipped
    detail: str = ""
    seconds: float = 0.0
    tail: list[str] = field(default_factory=list)


@dataclass(frozen=True)
class Outcome:
    """What a command did: its exit code and the last lines of its output."""

    code: int
    tail: list[str]


Executor = Callable[[Sequence[str], Path, int], Outcome]


@dataclass(frozen=True)
class Run:
    """How this invocation runs: the platforms it stands for, the tree, the executor."""

    here: Sequence[str]
    root: Path
    execute: Executor
    dry_run: bool


def detect_here() -> tuple[str, ...]:
    """The platforms this machine can stand for: the platform of its operating system."""
    if sys.platform == DARWIN:
        return ("macos",)
    if sys.platform == WIN32:
        return ("windows-amd",)
    return ("dgx-spark",) if _platform.machine().lower() in ("aarch64", "arm64") else ("linux-amd",)


def run_command(argv: Sequence[str], cwd: Path, timeout: int) -> Outcome:
    """The real executor: one subprocess, output reduced to its last lines."""
    try:
        done = subprocess.run(
            list(argv), cwd=cwd, capture_output=True, text=True, timeout=timeout, check=False
        )
    except subprocess.TimeoutExpired:
        return Outcome(124, [f"timed out after {timeout} s"])
    except OSError as exc:
        return Outcome(127, [f"could not start: {type(exc).__name__}"])
    lines = (done.stdout + done.stderr).splitlines()
    return Outcome(done.returncode, lines[-TAIL_LINES:])


def _argv(spec: Spec) -> list[str]:
    return [sys.executable if a == PY_SLOT else a for a in spec.argv]


def evaluate(t: str, plat: str, run: Run, cache: dict[str, Cell]) -> Cell:
    """One cell: skipped, missing, or the result of the T's command (run once per T)."""
    here, root, execute, dry_run = run.here, run.root, run.execute, run.dry_run
    spec = MANIFEST[t]
    if plat not in spec.platforms and spec.argv:
        return Cell(
            "skipped", f"{t} has no host command for {plat} yet (its host part is a later box row)"
        )
    if plat not in here:
        return Cell(SKIPPED, f"no {plat} machine in this run (the all-boxes run is a later row)")
    if spec.needs_node:
        return Cell(SKIPPED, f"needs {spec.needs_node} (a later box row)")
    absent = [f for f in spec.files if not (root / f).exists()]
    if not spec.argv or absent:
        why = f"test file absent: {absent[0]}" if absent else "no test in this tree"
        return Cell(MISSING, f"{why} (row {spec.row} has not landed)")
    if dry_run:
        return Cell(SKIPPED, "dry run: would run " + " ".join(spec.argv[2:]))
    # One command per T is run once; its result stands for every platform this machine covers.
    if t not in cache:
        started = time.monotonic()
        out = execute(_argv(spec), root, DEFAULT_TIMEOUT_S)
        cache[t] = Cell(
            PASS if out.code == 0 else FAIL,
            f"exit {out.code}",
            round(time.monotonic() - started, 2),
            out.tail if out.code else [],
        )
    return cache[t]


def run_matrix(
    here: Sequence[str],
    only: Sequence[str] = TESTS,
    root: Path = ROOT,
    execute: Executor = run_command,
    dry_run: bool = False,
) -> dict[str, dict[str, Cell]]:
    """Every T on every platform."""
    run = Run(here, root, execute, dry_run)
    cache: dict[str, Cell] = {}
    return {t: {p: evaluate(t, p, run, cache) for p in PLATFORMS} for t in only}


def verdict(matrix: dict[str, dict[str, Cell]]) -> str:
    """green, incomplete or red."""
    cells = [c for row in matrix.values() for c in row.values()]
    if any(c.status in (FAIL, MISSING) for c in cells):
        return "red"
    return "green" if all(c.status == PASS for c in cells) else "incomplete"


def to_json(matrix: dict[str, dict[str, Cell]], here: Sequence[str]) -> dict[str, object]:
    """The report as data."""
    return {
        "verdict": verdict(matrix),
        "here": list(here),
        "platforms": list(PLATFORMS),
        "tests": {
            t: {
                "title": MANIFEST[t].title,
                "row": MANIFEST[t].row,
                "cells": {
                    p: {
                        "status": c.status,
                        "detail": c.detail,
                        "seconds": c.seconds,
                        "tail": c.tail,
                    }
                    for p, c in row.items()
                },
            }
            for t, row in matrix.items()
        },
    }


def to_markdown(matrix: dict[str, dict[str, Cell]], here: Sequence[str]) -> str:
    """The report as a table plus every cell that is not a pass."""
    lines = [
        "# Remote sessions conformance (T1 to T18)",
        "",
        f"Verdict: **{verdict(matrix)}**. Run here for: {', '.join(here) or 'no platform'}.",
        "",
        "| T | What | Row | " + " | ".join(PLATFORMS) + " |",
        "|---|---|---|" + "---|" * len(PLATFORMS),
    ]
    for t, row in matrix.items():
        cells = " | ".join(row[p].status for p in PLATFORMS)
        lines.append(f"| {t} | {MANIFEST[t].title} | {MANIFEST[t].row} | {cells} |")
    lines += ["", "## Cells that are not a pass", ""]
    for t, row in matrix.items():
        for p, c in row.items():
            if c.status != PASS:
                lines.append(f"- {t} on {p}: {c.status}: {c.detail}")
                lines += [f"    {ln}" for ln in c.tail]
    return "\n".join(lines) + "\n"


def _scrub(text: str, root: Path) -> str:
    return text.replace(str(root), "<repo>")


def main(argv: Sequence[str] | None = None, execute: Executor = run_command) -> int:
    """Run the matrix, write the report, return the exit code."""
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument(
        "--here", help="platforms this machine stands for (default: by operating system)"
    )
    ap.add_argument("--only", help="comma-separated T ids (default: all)")
    ap.add_argument("--out", type=Path, help="directory for conformance.md and conformance.json")
    ap.add_argument("--dry-run", action="store_true")
    args = ap.parse_args(argv)
    here = tuple(x for x in (args.here or "").split(",") if x) or detect_here()
    only = tuple(x for x in (args.only or "").split(",") if x) or TESTS
    bad = [x for x in (*here, *only) if x not in PLATFORMS and x not in TESTS]
    if bad or any(p not in PLATFORMS for p in here) or any(t not in TESTS for t in only):
        print(f"unknown platform or test: {', '.join(bad) or 'see --help'}", file=sys.stderr)  # noqa: T201
        return ERROR
    matrix = run_matrix(here, only, ROOT, execute, args.dry_run)
    md = _scrub(to_markdown(matrix, here), ROOT)
    if args.out:
        args.out.mkdir(parents=True, exist_ok=True)
        (args.out / "conformance.md").write_text(md, encoding="utf-8")
        blob = _scrub(json.dumps(to_json(matrix, here), indent=2, sort_keys=True), ROOT)
        (args.out / "conformance.json").write_text(blob + "\n", encoding="utf-8")
    print(md)  # noqa: T201
    return OK if verdict(matrix) == GREEN else OPEN


if __name__ == "__main__":
    sys.exit(main())
