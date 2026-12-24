"""Warn when a change lowers the coverage or the mutation score of the Python code it touches.

`python scripts/coverage_change.py --base REV --head REV` runs the test files that belong to the
change on both revisions, inside a time budget, and compares two numbers per component of
`tests/coverage/components.toml`: covered lines and branches, and killed mutants in the changed
functions. A number it could not measure is reported as not measured, never as held.

It warns, and exits 0, until the floors file starts the blocking (`scripts/coverage_gate.py`). From
then on `--gate` exits 1 when a component's coverage fell, when the mutation score of a safety
component fell, or when changed code of a component with floors could not be measured at all, unless
`tests/coverage/exceptions.toml` has a live exception for it.

The coverage rule is about lines, not percentages: a component drops when a line or branch the
change left alone is no longer covered, or when the added code is covered less than the rest was.
Deleting covered code is not a drop.
"""

import argparse
import ast
import difflib
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import tomllib
from collections.abc import Iterable
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from pathlib import Path, PurePosixPath
from typing import Final

import coverage_gate as gate
from coverage import (
    REGISTRY,
    component_for,
    mutation_counts,
    one_line,
    ratio,
    read_json,
    registered_components,
)

BASE: Final = "base"
HEAD: Final = "head"
SOURCE_ROOTS: Final = ("dreamference/", "scripts/")
TEST_FILE: Final = re.compile(r"tests/(?:.*/)?test_\w+\.py")
MAX_TEST_FILES: Final = 40
WORKERS: Final = 4
# Shares of the budget: both coverage runs, the second look at a drop, the mutants.
COVERAGE_SHARE: Final = 0.5
CONFIRM_SHARE: Final = 0.2
# mutmut first runs every given test file whole, so only quick ones are given to it.
MUTATION_TEST_SHARE: Final = 0.08
CLEAN_EXITS: Final = {0, 5}  # passed, or nothing collected
COVERED: Final = ("executed_lines", "executed_branches")
MISSING: Final = ("missing_lines", "missing_branches")
MAX_SHOWN: Final = 10
UNREGISTERED: Final = "(no component)"
UNMEASURED: Final = "not measured"
# Files no test ever imported have no data; naming them makes the report count them as uncovered.
REPORT: Final = """
import sys, coverage
out, config, *files = sys.argv[1:]
cov = coverage.Coverage(config_file=config)
cov.combine(keep=True)
data = cov.get_data()
data.add_arcs({})
data.touch_files(files)
cov.json_report(outfile=out, include=files, ignore_errors=True)
"""


@dataclass
class Change:
    """One Python source file on both sides; a side that lacks it is None."""

    base: str | None
    head: str | None

    @property
    def name(self) -> str:
        """The path to report."""
        return self.head or self.base or ""


@dataclass
class Tally:
    """What happened to one component's covered lines and branches."""

    base: list[int] = field(default_factory=lambda: [0, 0])
    head: list[int] = field(default_factory=lambda: [0, 0])
    added: list[int] = field(default_factory=lambda: [0, 0])
    lost: list[str] = field(default_factory=list)

    @property
    def dropped(self) -> bool:
        """Whether the change lost coverage, or added code covered less than the base was."""
        if self.lost:
            return True
        covered, total = self.added
        if covered == total:
            return False
        base_covered, base_total = self.base
        # New code in a component with no base number: only wholly untested code is a drop.
        return covered * base_total < base_covered * total if base_total else covered == 0


@dataclass
class Lowered:
    """One number of a component that fell or could not be measured."""

    component: str
    rule: str
    text: str


def listed(names: list[str]) -> str:
    """Join names, the first few of a long list."""
    rest = len(names) - MAX_SHOWN
    return ", ".join(names[:MAX_SHOWN]) + (f" and {rest} more" if rest > 0 else "")


def git(*args: str) -> str:
    """Run git in the current repository."""
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout


def changed_files(base: str, head: str) -> list[Change]:
    """Read the change's Python files, following renames."""
    fields = git("diff", "--name-status", "-M", "-z", base, head).split("\0")
    changes = []
    while fields and (status := fields.pop(0)[:1]):
        old = fields.pop(0)
        new = fields.pop(0) if status in {"R", "C"} else old
        if new.endswith(".py"):
            changes.append(
                Change(None if status in {"A", "C"} else old, None if status in {"D"} else new)
            )
    return changes


def is_source(path: str | None) -> bool:
    """Whether a path is Python code whose coverage counts."""
    return path is not None and path.startswith(SOURCE_ROOTS)


def mention(path: str) -> re.Pattern[str]:
    """Match a test's import of a source file, or its file name for a script."""
    parts = PurePosixPath(path).with_suffix("").parts
    if path.endswith("/__init__.py"):
        parts = parts[:-1]
    dotted = r"\.".join(map(re.escape, parts))
    patterns = [rf"\b{dotted}\b(?!\.\w)"]
    if len(parts) > 1:
        package = r"\.".join(map(re.escape, parts[:-1]))
        name = re.escape(parts[-1])
        patterns.append(rf"from {package} import (?:\([^)]*|[^\n(]*)\b{name}\b")
    if path.startswith("scripts/"):
        patterns.append(rf"\b{re.escape(PurePosixPath(path).name)}\b")
    return re.compile("|".join(patterns))


def tree_files(tree: Path, roots: Iterable[str]) -> list[str]:
    """List a tree's Python files under some roots."""
    return sorted(
        path.relative_to(tree).as_posix() for root in roots for path in (tree / root).rglob("*.py")
    )


def select(changes: list[Change], trees: dict[str, Path]) -> tuple[list[Change], list[str], int]:
    """Choose the measured source files and the test files to run on both sides.

    A changed test brings in the source files it names, so a removed or weakened test is measured
    although no source changed. Returns the number of test files left out by the cap as well.
    """
    texts: dict[str, str] = {}
    for tree in trees.values():
        for test in filter(TEST_FILE.fullmatch, tree_files(tree, ["tests"])):
            texts[test] = texts.get(test, "") + (tree / test).read_text(encoding="utf-8")
    changed_tests = {
        path for change in changes for path in (change.base, change.head) if path in texts
    }
    scope = [c for c in changes if is_source(c.head) or is_source(c.base)]
    known = {path for change in scope for path in (change.base, change.head)}
    if changed_tests:
        named = "\n".join(texts[test] for test in changed_tests)
        scope += [
            Change(path, path)
            for path in tree_files(trees[HEAD], SOURCE_ROOTS)
            # Any import of a package's module names its __init__.py too; that alone selects nothing.
            if path not in known
            and not path.endswith("/__init__.py")
            and (trees[BASE] / path).is_file()
            and mention(path).search(named)
        ]
    patterns = {p: mention(p) for c in scope for p in (c.base, c.head) if p is not None}
    stems = {PurePosixPath(path).stem.strip("_") for path in patterns}
    scores = {
        test: (
            test not in changed_tests,
            not any(stem in test for stem in stems),
            -sum(len(pattern.findall(text)) for pattern in patterns.values()),
            test,
        )
        for test, text in texts.items()
        if test in changed_tests or any(pattern.search(text) for pattern in patterns.values())
    }
    ranked = sorted(scores, key=scores.__getitem__)
    return scope, ranked[:MAX_TEST_FILES], max(0, len(ranked) - MAX_TEST_FILES)


def run_bounded(
    argv: list[str], cwd: Path, env: dict[str, str], log: Path, deadline: float
) -> int | None:
    """Run a command in its own process group; None when the deadline stopped or preceded it."""
    if (left := deadline - time.monotonic()) <= 0:
        return None
    with log.open("wb") as output:
        process = subprocess.Popen(
            argv,
            cwd=cwd,
            env=os.environ | env,
            stdin=subprocess.DEVNULL,
            stdout=output,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        try:
            return process.wait(timeout=left)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()
            return None


class Measurement:
    """The selected test files' coverage on both sides, one pytest process per file and side."""

    def __init__(self, trees: dict[str, Path], scope: list[Change], work: Path) -> None:
        """Remember the trees and give every side its measured paths."""
        self.trees = trees
        self.work = work
        self.seconds: dict[str, float] = {}
        self.files = {
            side: [
                path
                for change in scope
                if (path := change.base if side == BASE else change.head) is not None
                and is_source(path)
            ]
            for side in trees
        }

    def config(self, side: str, data: Path) -> Path:
        """Write the coverage settings of one data directory."""
        data.mkdir(parents=True, exist_ok=True)
        path = data / "coveragerc"
        include = "".join(f"\n    {self.trees[side] / file}" for file in self.files[side])
        path.write_text(
            "[run]\nbranch = true\nparallel = true\ndisable_warnings = no-data-collected\n"
            f"data_file = {data / 'data'}\ninclude ={include}\n",
            encoding="utf-8",
        )
        return path

    def run(self, tests: list[str], sides: list[str], label: str, deadline: float) -> dict:
        """Run test files, both sides of a file next to each other; exit codes by file and side."""

        def one(job: tuple[str, str]) -> int | None:
            test, side = job
            tree = self.trees[side]
            if not (tree / test).is_file():
                return 5  # the change added or removed this file: it covers nothing on this side
            data = self.work / side / label / test.replace("/", "_")
            env = {
                "COVERAGE_PROCESS_START": str(self.config(side, data)),
                "PYTHONPATH": str(tree),
            }
            argv = [sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", test]
            begun = time.monotonic()
            exit_code = run_bounded(argv, tree, env, data / "log", deadline)
            took = time.monotonic() - begun
            self.seconds[test] = min(took, self.seconds.get(test, took))
            return exit_code

        jobs = [(test, side) for test in tests for side in sides]
        with ThreadPoolExecutor(WORKERS) as pool:
            return dict(zip(jobs, pool.map(one, jobs), strict=True))

    def quick(self, finished: list[str], red: list[str], limit: float) -> list[str]:
        """Keep the passing test files whose fastest run stayed under a limit, so a busy machine drops none."""
        return [test for test in finished if test not in red and self.seconds[test] < limit]

    def report(self, side: str, tests: list[str], labels: list[str]) -> dict[str, dict]:
        """Combine the finished test files' data into one record per source file."""
        if not self.files[side]:
            return {}
        merged = self.work / side / "merged"
        shutil.rmtree(merged, ignore_errors=True)
        config = self.config(side, merged)
        for label in labels:
            for test in tests:
                name = test.replace("/", "_")
                for index, path in enumerate((self.work / side / label / name).glob("data.*")):
                    shutil.copy(path, merged / f"data.{label}-{name}-{index}")
        tree = self.trees[side]
        out = merged / "report.json"
        subprocess.run(
            [sys.executable, "-c", REPORT, str(out), str(config)]
            + [str(tree / file) for file in self.files[side]],
            cwd=tree,
            check=True,
            stdout=subprocess.DEVNULL,
        )
        return read_json(out)["files"]


def line_map(base: str, head: str) -> dict[int, int]:
    """Map every line the change left alone from its base number to its head number."""
    matcher = difflib.SequenceMatcher(None, base.splitlines(), head.splitlines(), autojunk=False)
    return {
        block.a + offset + 1: block.b + offset + 1
        for block in matcher.get_matching_blocks()
        for offset in range(block.size)
    }


def units(record: dict | None, lines_key: str, branches_key: str) -> set[tuple[int, ...]]:
    """Collect a file's covered or missing lines and branches; a line is a one-element tuple."""
    if record is None:
        return set()
    return {(line,) for line in record[lines_key]} | {tuple(arc) for arc in record[branches_key]}


def compare_file(
    tally: Tally, name: str, base: dict | None, head: dict | None, lines: dict[int, int]
) -> None:
    """Add one file to its component: both numbers, the added code's and every loss."""
    base_covered, base_missing = units(base, *COVERED), units(base, *MISSING)
    head_covered, head_missing = units(head, *COVERED), units(head, *MISSING)
    for total, covered, missing in (
        (tally.base, base_covered, base_missing),
        (tally.head, head_covered, head_missing),
    ):
        total[0] += len(covered)
        total[1] += len(covered) + len(missing)

    def moved(unit: tuple[int, ...]) -> tuple[int, ...] | None:
        # A branch out of a function or module ends at the negated number of its first line.
        ends = [lines.get(abs(end), 0) * (-1 if end < 0 else 1) for end in unit]
        return tuple(ends) if all(ends) else None

    lost = {unit for old in base_covered if (unit := moved(old)) in head_missing and unit}
    tally.lost.extend(f"{name}:{line}" for line in sorted({unit[0] for unit in lost}))
    kept = set(lines.values())
    tally.added[0] += sum(unit[0] not in kept for unit in head_covered)
    tally.added[1] += sum(unit[0] not in kept for unit in head_covered | head_missing)


def compare(
    scope: list[Change], reports: dict[str, dict], trees: dict[str, Path], owners: dict[str, str]
) -> dict[str, Tally]:
    """Tally every measured file under its component."""
    tallies: dict[str, Tally] = {}
    for change in scope:
        base = reports[BASE].get(change.base) if change.base else None
        head = reports[HEAD].get(change.head) if change.head else None
        texts = [
            (trees[side] / path).read_text(encoding="utf-8") if path and record else ""
            for side, path, record in ((BASE, change.base, base), (HEAD, change.head, head))
        ]
        name = component_for(PurePosixPath(change.name), owners) or UNREGISTERED
        compare_file(tallies.setdefault(name, Tally()), change.name, base, head, line_map(*texts))
    return tallies


def changed_functions(text: str, kept: set[int]) -> set[str]:
    """Name the functions with a changed line as mutmut names them, without the module."""
    found = set()
    body = ast.parse(text).body
    scopes = [("", body)] + [
        (node.name, node.body) for node in body if isinstance(node, ast.ClassDef)
    ]
    for owner, nodes in scopes:
        for node in nodes:
            if not isinstance(node, ast.FunctionDef | ast.AsyncFunctionDef):
                continue
            if set(range(node.lineno, (node.end_lineno or node.lineno) + 1)) - kept:
                found.add(f"xǁ{owner}ǁ{node.name}" if owner else f"x_{node.name}")
    return found


def module_name(path: str) -> str:
    """The dotted module mutmut puts before a function."""
    return ".".join(PurePosixPath(path).with_suffix("").parts).removesuffix(".__init__")


def mutate(
    tree: Path, functions: dict[str, set[str]], tests: list[str], log: Path, deadline: float
) -> dict[str, dict] | str:
    """Run mutmut on some functions of a tree; counts by file, or why there are none."""
    tracked = git("-C", str(tree), "ls-files").splitlines()
    copied = sorted({entry.split("/")[0] for entry in tracked})
    settings = {
        "source_paths": sorted(functions),
        "also_copy": [name for name in copied if (tree / name).exists()],
        "pytest_add_cli_args_test_selection": [t for t in tests if (tree / t).is_file()],
    }
    if not settings["pytest_add_cli_args_test_selection"]:
        return "no selected test file is quick and passes on both sides"
    # A JSON array of strings is also a TOML array. The tree is this run's own throw-away checkout.
    with (tree / "pyproject.toml").open("a", encoding="utf-8") as project:
        project.write("\n[tool.mutmut]\n")
        project.writelines(f"{key} = {json.dumps(value)}\n" for key, value in settings.items())
    names = [
        f"{module_name(path)}.{function}__mutmut_*"
        for path in sorted(functions)
        for function in sorted(functions[path])
    ]
    argv = [sys.executable, "-m", "mutmut", "run", "--max-children", str(WORKERS), *names]
    # `-m` puts the tree itself on the path; mutmut's own run directory must win over it.
    exit_code = run_bounded(argv, tree, {"PYTHONPATH": ""}, log, deadline)
    if exit_code is None:
        return "over the time budget"
    if exit_code != 0:
        return "mutmut could not run the selected tests"
    results = {}
    for path in functions:
        meta = tree / "mutants" / f"{path}.meta"
        if meta.is_file() and any(
            c is not None for c in read_json(meta)["exit_code_by_key"].values()
        ):
            results[path] = mutation_counts(read_json(meta), "mutmut")
    return results or "the changed functions have no mutants"


def mutation_scores(
    scope: list[Change],
    trees: dict[str, Path],
    owners: dict[str, str],
    tests: list[str],
    work: Path,
    deadline: float,
) -> tuple[dict[str, dict[str, list[int]]], str]:
    """Score the changed functions as [killed, sample] by component and side, with a note."""
    wanted: dict[str, dict[str, set[str]]] = {BASE: {}, HEAD: {}}
    for change in scope:
        if change.head is None or not is_source(change.head):
            continue
        head = (trees[HEAD] / change.head).read_text(encoding="utf-8")
        base = (trees[BASE] / change.base).read_text(encoding="utf-8") if change.base else ""
        mapping = line_map(base, head)
        names = changed_functions(head, set(mapping.values()))
        if names:
            wanted[HEAD][change.head] = names
        # The same functions on the base; a function the change adds has no score there.
        if change.base and (old := changed_functions(base, set()) & names):
            wanted[BASE][change.base] = old
    if not wanted[HEAD]:
        return {}, "Mutation score not measured: no changed function."
    sides = [side for side in (BASE, HEAD) if wanted[side]]
    scores: dict[str, dict[str, list[int]]] = {}
    for left, side in zip(range(len(sides), 0, -1), sides, strict=True):
        now = time.monotonic()
        until = now + (deadline - now) / left
        found = mutate(trees[side], wanted[side], tests, work / f"mutmut-{side}", until)
        if isinstance(found, str):
            return {}, f"Mutation score not measured: {found} ({side})."
        for path, counts in found.items():
            name = component_for(PurePosixPath(path), owners) or UNREGISTERED
            score = scores.setdefault(name, {}).setdefault(side, [0, 0])
            killed = counts["killed"] + counts["timeout"]
            score[0] += killed
            score[1] += killed + counts["survived"]
    return scores, f"Mutants met the quick, passing test files only: {listed(tests)}."


def score_dropped(score: dict[str, list[int]]) -> bool:
    """Whether the share of killed mutants fell; a side without a sample is no comparison."""
    base, head = score.get(BASE, [0, 0]), score.get(HEAD, [0, 0])
    return bool(base[1] and head[1]) and head[0] * base[1] < base[0] * head[1]


def warning(text: str) -> str:
    """Format a GitHub warning; the text holds paths a pull request chose."""
    return "::warning title=Coverage of the changed code::" + one_line(text).replace("%", "%25")


def render(
    tallies: dict[str, Tally],
    scores: dict[str, dict[str, list[int]]],
    notes: list[str],
    floors: dict[str, int],
) -> tuple[str, list[Lowered]]:
    """Write the summary table and name every number that dropped."""
    rows = [
        "| Component | Lines and branches, base | head | added code | Mutants killed, base | head | Result |",
        "|---|---|---|---|---|---|---|",
    ]
    lowered = []
    for name in sorted(tallies.keys() | scores.keys()):
        tally, score = tallies.get(name, Tally()), scores.get(name, {})
        reasons = []
        if tally.dropped:
            reasons.append("coverage dropped")
            detail = f"{ratio(*tally.base)} before, {ratio(*tally.head)} now"
            if tally.lost:
                detail += f"; no longer covered: {listed(tally.lost)}"
            if tally.added[0] < tally.added[1]:
                detail += f"; added code {ratio(*tally.added)}"
            lowered.append(Lowered(name, gate.COVERAGE_RULE, f"coverage dropped: {detail}"))
        covered, total = tally.added
        if 100 * covered < floors.get(name, 0) * total:
            reasons.append("added code under its floor")
            text = f"added code {ratio(covered, total)}, its floor is {floors[name]}%"
            lowered.append(Lowered(name, gate.COVERAGE_RULE, text))
        if score_dropped(score):
            reasons.append("mutation score dropped")
            before, after = ratio(*score[BASE]), ratio(*score[HEAD])
            text = f"mutants killed in the changed functions: {before} before, {after} now"
            lowered.append(Lowered(name, gate.MUTATION_RULE, text))
        cells = [ratio(*side) for side in (tally.base, tally.head, tally.added)]
        cells += [ratio(*score[side]) if side in score else "not measured" for side in (BASE, HEAD)]
        rows.append(f"| {name} | {' | '.join(cells)} | {', '.join(reasons) or 'held'} |")
    lines = ["## Coverage of the changed code", ""]
    if tallies or scores:
        lines += [*rows, ""]
    lines += [f"- {one_line(note)}" for note in notes]
    return "\n".join(lines) + "\n", lowered


def unmeasured(paths: list[str]) -> list[str]:
    """Name the changed files of languages this check does not measure."""
    kinds = {".rs": "Rust", ".ts": "TypeScript", ".tsx": "TypeScript"}
    counts: dict[str, int] = {}
    for path in paths:
        if kind := kinds.get(PurePosixPath(path).suffix):
            counts[kind] = counts.get(kind, 0) + 1
    return [
        f"Not measured by this check: {n} changed {kind} file(s)." for kind, n in counts.items()
    ]


def shared_test_code(changes: list[Change]) -> list[str]:
    """Name changed test helpers: the tests that only use them are not among those run."""
    names = [
        change.name
        for change in changes
        if change.name.startswith("tests/") and not TEST_FILE.fullmatch(change.name)
    ]
    return [f"Shared test code changed, its users not all run: {listed(names)}."] * bool(names)


def not_measured(scope: list[Change], owners: dict[str, str], reason: str) -> list[Lowered]:
    """Name each component whose changed code no test run measured."""
    sources = [change.head for change in scope if change.head and is_source(change.head)]
    names = {component_for(PurePosixPath(path), owners) or UNREGISTERED for path in sources}
    text = f"coverage not measured: {reason}"
    return [Lowered(name, UNMEASURED, text) for name in sorted(names)]


def check(
    base: str, head: str, budget: float, work: Path, floors: dict[str, int]
) -> tuple[str, list[Lowered]]:
    """Measure a change and return its summary and the numbers that fell."""
    start = time.monotonic()
    notes = unmeasured(git("diff", "--name-only", base, head).splitlines())
    trees = {BASE: work / BASE / "tree", HEAD: work / HEAD / "tree"}
    for side, revision in ((BASE, base), (HEAD, head)):
        git("worktree", "add", "--quiet", "--detach", str(trees[side]), revision)
    try:
        registry = tomllib.loads(REGISTRY.read_text(encoding="utf-8"))["python"]
        owners = {pattern: name for name, spec in registry.items() for pattern in spec["paths"]}
        changes = changed_files(base, head)
        scope, tests, left_out = select(changes, trees)
        notes += shared_test_code(changes)
        if not scope or not tests:
            reason = "no test file names the changed code" if scope else "no Python code or test"
            files = listed([change.name for change in scope])
            page, _ = render(
                {}, {}, [*notes, f"Coverage not measured: {reason}. {files}".strip()], floors
            )
            return page, not_measured(scope, owners, reason)
        measurement = Measurement(trees, scope, work)
        exits = measurement.run(tests, [BASE, HEAD], "first", start + budget * COVERAGE_SHARE)
        finished = [t for t in tests if None not in (exits[t, BASE], exits[t, HEAD])]
        red = [t for t in finished if not {exits[t, BASE], exits[t, HEAD]} <= CLEAN_EXITS]
        notes.append(f"Test files run on both sides: {len(finished)} of {len(tests) + left_out}.")
        if len(finished) < len(tests):
            late = listed([test for test in tests if test not in finished])
            notes.append(f"Over the time budget, left out on both sides: {late}.")
        if red:
            notes.append(f"With failing tests here on one side or both: {listed(red)}.")
        if not finished:
            reason = "no test file finished in time"
            page, _ = render({}, {}, [*notes, f"Coverage not measured: {reason}."], floors)
            return page, not_measured(scope, owners, reason)
        reports = {side: measurement.report(side, finished, ["first"]) for side in trees}
        tallies = compare(scope, reports, trees, owners)
        if any(tally.dropped for tally in tallies.values()):
            # A line only some runs reach is no loss: run the head once more and join the two.
            until = min(time.monotonic() + budget * CONFIRM_SHARE, start + budget)
            again = measurement.run(finished, [HEAD], "again", until)
            reports[HEAD] = measurement.report(HEAD, finished, ["first", "again"])
            tallies = compare(scope, reports, trees, owners)
            if None in again.values():
                notes.append("The second look at the drop was cut short by the time budget.")
        quick = measurement.quick(finished, red, budget * MUTATION_TEST_SHARE)
        scores, note = mutation_scores(scope, trees, owners, quick, work, start + budget)
        notes.append(note)
        return render(tallies, scores, notes, floors)
    finally:
        for tree in trees.values():
            git("worktree", "remove", "--force", str(tree))


def blockers(lowered: list[Lowered], kinds: dict[str, str], rules: gate.Gate) -> list[str]:
    """The lowered numbers that stop a change once blocking has started, without the excepted."""
    found = []
    for item in lowered:
        kind = kinds.get(item.component)
        held = {
            gate.COVERAGE_RULE: True,
            gate.MUTATION_RULE: kind == gate.SAFETY,
            UNMEASURED: kind in gate.CLASSES,
        }[item.rule]
        rule = gate.COVERAGE_RULE if item.rule == UNMEASURED else item.rule
        if held and (item.component, rule) not in rules.exceptions:
            found.append(f"{item.component}: {item.text}")
    return found


def main() -> None:
    """Print the warnings, and the summary to the run's page when there is one."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", required=True)
    parser.add_argument("--head", default="HEAD")
    parser.add_argument("--budget", type=float, default=180, help="seconds for all the test runs")
    parser.add_argument(
        "--gate", action="store_true", help="exit 1 on a drop once blocking started"
    )
    parser.add_argument("--floors", type=Path, default=gate.FLOORS)
    parser.add_argument("--exceptions", type=Path, default=gate.EXCEPTIONS)
    args = parser.parse_args()
    registry = tomllib.loads(REGISTRY.read_text(encoding="utf-8"))
    kinds = {name: spec["class"] for name, spec in registered_components(registry).items()}
    day = gate.today()
    rules = gate.load(args.floors, args.exceptions, set(kinds), day)
    with tempfile.TemporaryDirectory(prefix="coverage-change-") as work:
        summary, lowered = check(
            args.base, args.head, args.budget, Path(work).resolve(), rules.new_code_floors(kinds)
        )
    stops = blockers(lowered, kinds, rules)
    blocking = args.gate and rules.blocking(day)
    if stops:
        when = "now" if blocking else rules.waiting()
        summary += f"- Blocks the change {when}: {listed([one_line(stop) for stop in stops])}\n"
    for item in lowered:
        rule = gate.COVERAGE_RULE if item.rule == UNMEASURED else item.rule
        if reason := rules.exceptions.get((item.component, rule)):
            summary += f"- Excepted, {item.component}: {one_line(reason)}\n"
    warnings = [warning(f"{item.component}: {item.text}") for item in lowered]
    sys.stdout.write("\n".join([*warnings, summary]))
    if path := os.environ.get("GITHUB_STEP_SUMMARY"):
        with Path(path).open("a", encoding="utf-8") as page:
            page.write(summary)
    if blocking and stops:
        sys.exit(1)


if __name__ == "__main__":
    main()
