#!/usr/bin/env python3
r"""The remote-sessions conformance runner (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §10, row RS12).

Runs T1 to T18 for every host platform of the §14.3 table in one invocation and writes one report
(``--out`` gets ``<name>.md`` and ``<name>.json``) with every T on every platform. A cell is one
of:

* ``pass`` / ``fail``: the T's command ran on this machine, for a platform this machine stands for;
* ``missing``: the T's test files are not in this tree (its row has not landed); this counts as red;
* ``skipped``: the cell cannot run here, with its reason (a platform with no machine in this run,
  a T that needs a node set, a T the platform does not host). Skips are never green.

One machine stands for exactly one platform column (``--here`` selects one platform; specify it when
the operating system and architecture cannot identify the column). Its result fills only that column.
Another column needs that platform's own report, given with ``--import FILE``; an absent report leaves
its column skipped. Use ``--aggregate`` to combine saved reports without executing any local command.

The verdict is ``green`` only when ALL of T1 to T18 on ALL five platforms are present and pass (a
subset, an ``--only`` run or an empty matrix is never green), ``incomplete`` when nothing failed or
is missing but some cell is skipped or absent, and ``red`` otherwise. Machine-free by itself: the runner starts
only the commands in ``MANIFEST`` (pytest against stand-ins), never a model
server, an account or the network; ``--dry-run`` starts nothing and reports what would run.

    remote_conformance.py [--here PLATFORM | --aggregate] [--only T1,T13] [--import FILE ...] [--out DIR] [--dry-run]

Exit codes: 0 green, 1 red or incomplete, 2 bad input.
"""

from __future__ import annotations

import argparse
import json
import math
import platform as _platform
import subprocess
import sys
import time
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from sys import platform as _host_os
from tempfile import TemporaryDirectory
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
IMPORT_BYTES: Final[int] = 4 * 1024 * 1024
DIAGNOSTIC_CHARS: Final[int] = 4096
DEFAULT_TIMEOUT_S: Final[int] = 1800
PASS: Final[str] = "pass"
FAIL: Final[str] = "fail"
MISSING: Final[str] = "missing"
SKIPPED: Final[str] = "skipped"
GREEN: Final[str] = "green"
PY_SLOT: Final[str] = "{python}"
DARWIN: Final[str] = "darwin"
LINUX: Final[str] = "linux"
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
_PY = (
    "{python}",
    "-m",
    "pytest",
    "-q",
    "-p",
    "no:cacheprovider",
    "-p",
    "scripts.remote_conformance",
)
_FRONT_DOOR = "tests/test_model_gate_session_ws.py"
_RELAY = "tests/test_model_gate_relay.py"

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
    "T10": Spec(
        "Origin 403, bad bearer 401, readyz and healthz",
        "RS0",
        files=(_FRONT_DOOR,),
        argv=(
            *_PY,
            _FRONT_DOOR + "::test_the_health_paths_answer_200_with_no_body_as_codex_does",
            _FRONT_DOOR + "::test_an_origin_header_is_refused_403_before_the_credential",
            _FRONT_DOOR
            + "::test_a_missing_or_bad_bearer_is_refused_401_and_never_reaches_the_app_server",
        ),
        platforms=_LINUX,
    ),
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
    "T15": Spec(
        "relay: a controller reconnect keeps the session",
        "RS3",
        files=(_RELAY,),
        argv=(*_PY, _RELAY + "::test_t15_two_hosts_two_routes_and_a_controller_reconnect"),
        platforms=_LINUX,
    ),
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

    here: Sequence[str]  # the one platform this machine stands for
    root: Path
    execute: Executor
    dry_run: bool


def _platform_choices() -> tuple[str, ...]:
    """The columns compatible with this host. Windows GPU selection requires operator input."""
    if _host_os == DARWIN:
        return ("macos",)
    if _host_os == WIN32:
        return ("windows-amd", "windows-rtx")
    if _host_os == LINUX:
        arch = _platform.machine().lower()
        if arch in ("amd64", "x86_64"):
            return ("linux-amd",)
        if arch in ("aarch64", "arm64"):
            return ("dgx-spark",)
    return ()


def pytest_sessionfinish(session, exitstatus):
    """Pytest plugin for the manifest commands. Every selected check must actually pass."""
    if exitstatus == 0:
        reporter = session.config.pluginmanager.get_plugin("terminalreporter")
        if (
            reporter is None
            or not reporter.getreports("passed")
            or any(
                reporter.getreports(key) for key in ("skipped", "deselected", "xfailed", "xpassed")
            )
        ):
            session.exitstatus = OPEN


def run_command(argv: Sequence[str], cwd: Path, timeout: int) -> Outcome:
    """The real executor: one subprocess, output reduced to its last lines."""
    try:
        done = subprocess.run(
            list(argv),
            cwd=cwd,
            capture_output=True,
            text=True,
            errors="replace",
            timeout=timeout,
            check=False,
        )
    except subprocess.TimeoutExpired:
        return Outcome(124, [f"timed out after {timeout} s"])
    except OSError as exc:
        return Outcome(127, [f"could not start: {type(exc).__name__}"])
    lines = (done.stdout + done.stderr).splitlines()
    return Outcome(done.returncode, lines[-TAIL_LINES:])


def _argv(spec: Spec) -> list[str]:
    return [sys.executable if a == PY_SLOT else a for a in spec.argv]


def evaluate(t: str, plat: str, run: Run) -> Cell:
    """One cell: skipped, missing, or the result of the T's command on this machine's platform."""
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
    started = time.monotonic()
    out = execute(_argv(spec), root, DEFAULT_TIMEOUT_S)
    return Cell(
        PASS if out.code == 0 else FAIL,
        f"exit {out.code}",
        round(time.monotonic() - started, 2),
        out.tail if out.code else [],
    )


def run_matrix(
    here: Sequence[str],
    only: Sequence[str] = TESTS,
    root: Path = ROOT,
    execute: Executor = run_command,
    dry_run: bool = False,
    imported: Mapping[str, Mapping[str, Cell]] | None = None,
) -> dict[str, dict[str, Cell]]:
    """Every T on every platform. Only here[0] runs locally; other columns need their own report."""
    run = Run(tuple(here[:1]), root, execute, dry_run)
    theirs = imported or {}

    def cell(t: str, p: str) -> Cell:
        if p not in run.here and p in theirs and t in theirs[p]:
            return theirs[p][t]  # a result the platform's own machine produced
        return evaluate(t, p, run)

    return {t: {p: cell(t, p) for p in PLATFORMS} for t in only}


def _import_cell(t: str, raw: object) -> Cell:
    """One imported cell with every defined status kept; a malformed one is refused, never dropped."""
    if not isinstance(raw, dict) or raw.get("status") not in (PASS, FAIL, MISSING, SKIPPED):
        raise ValueError(f"{t}: an imported cell needs a status of pass, fail, missing or skipped")
    seconds, tail = raw.get("seconds", 0.0), raw.get("tail", [])
    if isinstance(seconds, bool) or not isinstance(seconds, (int, float)):
        raise ValueError(f"{t}: an imported cell's seconds must be a number")
    if not isinstance(tail, list) or len(tail) > TAIL_LINES:
        raise ValueError(f"{t}: an imported tail must be a list of at most {TAIL_LINES} lines")
    if not all(isinstance(x, str) for x in tail):
        raise ValueError(f"{t}: an imported cell's tail must be a list of strings")
    detail = raw.get("detail", "")
    if not isinstance(detail, str):
        raise ValueError(f"{t}: an imported cell's detail must be a string")
    try:
        value = float(seconds)  # an int beyond the float range raises OverflowError
    except OverflowError:
        value = math.nan
    if not math.isfinite(value) or value < 0:
        raise ValueError(f"{t}: an imported cell's seconds must be a finite, non-negative number")
    for line in (detail, *tail):
        if len(line) > DIAGNOSTIC_CHARS or not line.isprintable():
            raise ValueError(
                f"{t}: diagnostics must be printable lines of at most {DIAGNOSTIC_CHARS} characters"
            )
    return Cell(raw["status"], detail, value, list(tail))


def _unique_members(pairs: list[tuple[str, object]]) -> dict[str, object]:
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError("duplicate member in imported report")
    return result


def load_import(path: Path) -> tuple[str, dict[str, Cell]]:
    """One platform's own report: (platform, its cells). Refuses a report that is not single-platform."""
    with path.open("rb") as stream:
        payload = stream.read(IMPORT_BYTES + 1)
    if len(payload) > IMPORT_BYTES:
        raise ValueError("imported report exceeds the byte limit")
    try:
        data = json.loads(payload.decode("utf-8"), object_pairs_hook=_unique_members)
    except RecursionError as exc:
        raise ValueError("imported report is nested too deeply") from exc
    if not isinstance(data, dict):
        raise ValueError("an imported report must be an object")
    here = data.get("here")
    if not isinstance(here, list) or len(here) != 1 or here[0] not in PLATFORMS:
        raise ValueError("an imported report must be from a run of exactly one known platform")
    plat = here[0]
    tests = data.get("tests")
    if not isinstance(tests, dict):
        raise ValueError("an imported report's tests must be an object")
    cells: dict[str, Cell] = {}
    for t, body in tests.items():
        if t not in TESTS:
            raise ValueError("unknown test in imported report")
        body_cells = body.get("cells") if isinstance(body, dict) else None
        if not isinstance(body_cells, dict):
            raise ValueError(f"{t}: an imported test's cells must be an object")
        if any(p not in PLATFORMS for p in body_cells):
            raise ValueError(f"{t}: unknown platform in imported cells")
        if plat not in body_cells:
            continue  # this report holds no cell for t: the aggregate fills it as before
        cells[t] = _import_cell(t, body_cells[plat])  # a present null or invalid cell is refused
    return plat, cells


def verdict(matrix: dict[str, dict[str, Cell]]) -> str:
    """green, incomplete or red; green needs every T1 to T18 on every platform, present and passing."""
    cells = [c for row in matrix.values() for c in row.values()]
    if any(c.status in (FAIL, MISSING) for c in cells):
        return "red"
    whole = all(t in matrix and p in matrix[t] for t in TESTS for p in PLATFORMS)
    return "green" if whole and all(c.status == PASS for c in cells) else "incomplete"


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


# Diagnostics are plain text inside the status bullet, including pipes and inline markup.
_MARKDOWN_ESCAPES: Final = str.maketrans({ch: "\\" + ch for ch in r"\|`*_[]<>&~!"})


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
                detail = c.detail.translate(_MARKDOWN_ESCAPES)
                lines.append(f"- {t} on {p}: {c.status}: {detail}")
                if c.tail:
                    # A code block nested under the bullet renders each diagnostic literally.
                    lines += ["", *(f"      {ln}" for ln in c.tail), ""]
    return "\n".join(lines) + "\n"


def _write_report(path: Path, text: str) -> None:
    """Replace one report through an exclusive sibling file, including an existing final symlink."""
    with TemporaryDirectory(dir=path.parent) as stage:
        temp = Path(stage, path.name)
        with temp.open("x", encoding="utf-8") as stream:
            stream.write(text)
        temp.replace(path)


def _scrub(text: str, root: Path) -> str:
    return text.replace(str(root), "<repo>")


def main(argv: Sequence[str] | None = None, execute: Executor = run_command) -> int:
    """Run the matrix, write the report, return the exit code."""
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    source = ap.add_mutually_exclusive_group()
    source.add_argument("--here", help="local platform (required for Windows or a Spark)")
    source.add_argument(
        "--aggregate", action="store_true", help="read only the supplied platform reports"
    )
    ap.add_argument(
        "--import",
        dest="imports",
        action="append",
        default=[],
        type=Path,
        help="another platform's own conformance.json (a run with exactly that one platform)",
    )
    ap.add_argument("--only", help="comma-separated T ids (default: all)")
    ap.add_argument("--out", type=Path, help="directory for conformance.md and conformance.json")
    ap.add_argument("--dry-run", action="store_true")
    args = ap.parse_args(argv)
    here = ()
    if not args.aggregate:
        choices = _platform_choices()
        here = choices if args.here is None else (args.here,)
        # An ARM CPU alone cannot identify a Spark.
        needs_label = args.here is None and choices == ("dgx-spark",)
        if needs_label or len(here) != 1 or here[0] not in choices:
            print("specify one platform compatible with this host using --here", file=sys.stderr)  # noqa: T201
            return ERROR
    only = TESTS if args.only is None else tuple(args.only.split(","))
    if any(t not in TESTS for t in only):
        print("--only needs known, non-empty test IDs", file=sys.stderr)  # noqa: T201
        return ERROR
    imported: dict[str, dict[str, Cell]] = {}
    try:
        for path in args.imports:
            plat, cells = load_import(path)
            if plat in here or plat in imported:
                raise ValueError(f"two reports for {plat}")
            imported[plat] = cells
    except (OSError, ValueError) as exc:
        print(f"bad --import: {exc}", file=sys.stderr)  # noqa: T201
        return ERROR
    matrix = run_matrix(here, only, ROOT, execute, args.dry_run, imported)
    md = _scrub(to_markdown(matrix, here), ROOT)
    if args.out:
        args.out.mkdir(parents=True, exist_ok=True)
        _write_report(args.out / "conformance.md", md)
        blob = _scrub(json.dumps(to_json(matrix, here), indent=2, sort_keys=True), ROOT)
        _write_report(args.out / "conformance.json", blob + "\n")
    print(md)  # noqa: T201
    return OK if verdict(matrix) == GREEN else OPEN


if __name__ == "__main__":
    sys.exit(main())
