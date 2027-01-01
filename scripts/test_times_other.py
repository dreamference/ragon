"""Measure Node, Vitest and Cargo tests using the pytest wrapper's release retry policy."""

from __future__ import annotations

import json
import re
import subprocess
import sys
import tempfile
import time
from collections import Counter
from collections.abc import Callable
from pathlib import Path
from typing import Final

from test_times import RED, SKIPPED, Batch, Case, arguments, measure

NODE_REPORTER: Final = """
export default async function* (events) {
  for await (const {type, data} of events) {
    if (type === 'test:summary' && !data.file) {
      yield JSON.stringify({summary: data.success}) + '\\n';
    }
    if (type !== 'test:pass' && type !== 'test:fail') continue;
    const {name, file, line, column, nesting, skip, todo, details} = data;
    const error = details.error;
    const reason = error?.cause?.code === 'ERR_ASSERTION' ? 'assertion'
      : error?.failureType === 'testTimeoutFailure' ? 'timeout'
      : error?.exitCode != null || error?.signal != null ? 'crash' : 'other';
    yield JSON.stringify({
      name, file, line, column, nesting, seconds: details.duration_ms / 1000, reason,
      result: type === 'test:fail' && !todo ? 'red' : skip || todo ? 'skipped' : 'green',
    }) + '\\n';
  }
}
"""
VITEST_REPORTER: Final = r"""
export default class {
  onTestRunEnd(modules, unhandled, reason) {
    const rows = [];
    let complete = !unhandled.length && reason !== 'interrupted';
    for (const module of modules) {
      complete &&= !module.errors().length;
      for (const test of module.children.allTests()) {
        const {state, errors} = test.result();
        const timing = test.diagnostic();
        complete &&= state !== 'pending' && !(timing?.retryCount);
        rows.push({
          name: test.fullName,
          file: module.moduleId,
          ...test.location,
          nesting: 0,
          seconds: (timing?.duration ?? 0) / 1000,
          result: state === 'passed' ? 'green' : state === 'failed' ? 'red' : 'skipped',
          reason: errors?.some(error => error.name === 'AssertionError') ? 'assertion' : 'other',
        });
      }
    }
    process.stdout.write(JSON.stringify({ rows, complete }) + '\n');
  }
}
"""

SUMMARY: Final = "summary"
CRASH: Final = "crash"
COMPILER_ARTIFACT: Final = "compiler-artifact"
SEPARATOR: Final = "--"
DOCS: Final = "--doc"
CARGO: Final = "cargo"
VITEST: Final = "vitest"
SKIP_FILTER: Final = "--skip"
EXACT_FILTER: Final = "--exact"
TEST_THREADS: Final = "--test-threads"
CARGO_SWITCHES: Final = frozenset(
    {
        "--release",
        "--locked",
        "--offline",
        "--frozen",
        "--workspace",
        "--all",
        "--all-features",
        "--no-default-features",
        "--lib",
        "--bins",
        "--examples",
        "--tests",
        "--benches",
        "--all-targets",
        DOCS,
        "--keep-going",
        "--quiet",
        "-q",
        "--verbose",
        "-v",
        "-vv",
    }
)
CARGO_OPTIONS: Final = frozenset(
    {
        "--package",
        "-p",
        "--bin",
        "--example",
        "--test",
        "--bench",
        "--exclude",
        "--manifest-path",
        "--features",
        "-F",
        "--profile",
        "--target",
        "--target-dir",
        "--color",
        "--config",
    }
)

NATIVE_TARGET: Final = re.compile(
    r"--(?:lib|bins?|examples?|tests?|benches|bench|all-targets)(?:=|$)"
)
DOC_CASE: Final = re.compile(r"(.+) - (?:(.+) )?\(line (\d+)\)")
BuildCase = tuple[str, list[str], str, Path]


def _process(command: list[str], *, cwd: Path | None = None) -> subprocess.CompletedProcess:
    return subprocess.run(
        command,
        cwd=cwd,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )


def _relative(value: str) -> str:
    return Path(value).resolve().relative_to(Path.cwd()).as_posix()


class NodeRunner:
    """Use structured runner events and select an isolated file and exact name on retry."""

    def __init__(self, selection: list[str], *, vitest: bool) -> None:
        """Save the selection. Runtime display names remain in memory."""
        self.selection = selection
        self.vitest = vitest
        self.selectors: dict[str, tuple[str, str]] = {}

    def _node(self, selector: tuple[str, str] | None) -> tuple[list[dict], bool]:
        with tempfile.TemporaryDirectory() as work:
            reporter = Path(work) / "reporter.mjs"
            reporter.write_text(NODE_REPORTER, encoding="utf-8")
            command = ["node", "--test", "--test-reporter", str(reporter)]
            if selector:
                file, title = selector
                command.extend(["--test-name-pattern", f"^{re.escape(title)}$"])
                files = [file]
            else:
                files = self.selection
            process = _process([*command, "--", *files])
        rows = [json.loads(line) for line in process.stdout.splitlines()]
        summary = rows.pop() if rows else {}
        no_failures = all(row["result"] != RED for row in rows)
        complete = summary.get(SUMMARY) is no_failures and process.returncode == int(
            not no_failures
        )
        return rows, complete

    def _vitest(self, selector: tuple[str, str] | None) -> tuple[list[dict], bool]:
        cli = Path("node_modules/vitest/vitest.mjs")
        with tempfile.TemporaryDirectory() as work:
            reporter = Path(work) / "reporter.mjs"
            reporter.write_text(VITEST_REPORTER, encoding="utf-8")
            command = [
                "node",
                str(cli),
                "run",
                "--reporter",
                str(reporter),
                "--silent",
                "--includeTaskLocation",
                "--retry=0",
                "--bail=0",
            ]
            if selector:
                file, title = selector
                command.extend(["--testNamePattern", f"^{re.escape(title)}$", file])
            else:
                command.extend(self.selection)
            process = _process(command)
        data = json.loads(process.stdout)
        rows = data["rows"]
        if selector:
            # Vitest reports deselected peers as skipped. Retain the selected
            # test even if it skipped, so that a skipped retry cannot pass.
            rows = [
                row
                for row in rows
                if row["result"] != SKIPPED or (row["file"], row["name"]) == selector
            ]
        expected = int(any(row["result"] == RED for row in rows))
        return rows, data["complete"] and process.returncode == expected

    def _batch(self, rows: list[dict], complete: bool) -> Batch:
        locations = Counter(_location(row) for row in rows)
        titles = Counter((row["file"], row["name"]) for row in rows)
        cases: list[Case] = []
        for index, row in enumerate(rows):
            name = _location(row)
            result = row["result"]
            unique = locations[name] == titles[(row["file"], row["name"])] == 1
            selectable = unique and not row["nesting"] and row["reason"] != CRASH
            if result == RED and not selectable:
                complete = False
            key = name if locations[name] == 1 else f"{name}#{index}"
            if selectable:
                self.selectors[key] = (row["file"], row["name"])
            cases.append(Case(name, row["seconds"], result, row["reason"], key))
        return Batch(cases, complete)

    def __call__(self, case: Case | None) -> Batch:
        """Run the full selection or one case, and reject incomplete runner results."""
        try:
            selector = self.selectors[case.key] if case else None
            source = self._vitest if self.vitest else self._node
            rows, complete = source(selector)
            return self._batch(rows, complete)
        except (OSError, ValueError, TypeError, KeyError):
            return Batch([], False)


def _location(row: dict) -> str:
    line, column = int(row["line"]), int(row["column"])
    if line <= 0 or column < 0:
        raise ValueError("runner did not identify a source location")
    return f"{_relative(row['file'])}:{line}:{column}"


def _list_tests(command: list[str], cwd: Path) -> list[str]:
    process = _process([*command, "--list"], cwd=cwd)
    if process.returncode:
        raise ValueError("Rust test inventory failed")
    return [
        line.removesuffix(": test")
        for line in process.stdout.splitlines()
        if line.endswith(": test")
    ]


def _cargo_selection(args: list[str]) -> tuple[list[str], list[str]]:
    build, filters = [], []
    options = iter(args)
    for arg in options:
        flag, equals, _ = arg.partition("=")
        if flag in CARGO_OPTIONS and not equals:
            value = next(options, "")
            if not value or value.startswith("-"):
                raise ValueError("A Cargo option needs a value.")
            build.extend((arg, value))
        elif arg in CARGO_SWITCHES or flag in CARGO_OPTIONS or re.fullmatch(r"-(?:p|F).+", arg):
            build.append(arg)
        elif arg.startswith("-"):
            raise ValueError("Unsupported Cargo option.")
        elif filters:
            raise ValueError("Only one filter is allowed before the Cargo separator.")
        else:
            filters.append(arg)
    return build, filters


def _libtest_selection(args: list[str]) -> tuple[list[str], list[str]]:
    selectors, modes = [], []
    options = iter(args)
    for arg in options:
        flag, equals, value = arg.partition("=")
        if flag == SKIP_FILTER and not equals:
            value = next(options, "")
            if not value or value.startswith("-"):
                raise ValueError("The libtest skip option needs a value.")
            selectors.extend((arg, value))
        elif arg == EXACT_FILTER or flag == SKIP_FILTER or not arg.startswith("-"):
            selectors.append(arg)
        elif arg in ("--ignored", "--include-ignored"):
            modes.append(arg)
        elif flag == TEST_THREADS:
            if not equals:
                value = next(options, "")
            if not re.fullmatch(r"[1-9]\d*", value):
                raise ValueError("The libtest thread count must be positive.")
            modes.append(f"--test-threads={value}")
        elif arg not in ("--nocapture", "--show-output", "--no-capture"):
            raise ValueError("Unsupported libtest option.")
        # Keep test output captured so it cannot interrupt libtest's result line.
    return selectors, modes


def _doc_inventory(command: list[str], selectors: list[str]) -> list[BuildCase]:
    inventory = []
    for case in _list_tests([*command, *selectors], Path.cwd()):
        match = DOC_CASE.fullmatch(case)
        if match is None:
            raise ValueError("unrecognized Rust doctest name")
        file, name, line = match.groups()
        location = f"{_relative(file)}:{line}"
        source = f"{location}::{name}" if name else location
        # Rustdoc splits test arguments on whitespace. A line suffix is a single
        # token, but may also match another line. Inventory each candidate first.
        for selector in (f"{line})", name):
            if not selector:
                continue
            if _list_tests([*command, selector], Path.cwd()) == [case]:
                inventory.append((source, [*command, selector], case, Path.cwd()))
                break
        else:
            raise ValueError("ambiguous Rust doctest selector")
    return inventory


def _native_inventory(
    command: list[str], selectors: list[str], modes: list[str]
) -> tuple[list[BuildCase], bool]:
    built = _process([*command, "--no-run", "--message-format=json"])
    if built.returncode:
        raise ValueError("Rust test build failed")
    inventory = []
    has_docs = False
    for line in built.stdout.splitlines():
        artifact = json.loads(line)
        if artifact["reason"] != COMPILER_ARTIFACT or not artifact["profile"]["test"]:
            continue
        target = artifact["target"]
        has_docs |= target["doctest"]
        if executable := artifact["executable"]:
            cwd = Path(artifact["manifest_path"]).resolve().parent
            source_path = Path(target["src_path"]).resolve()
            root = Path.cwd() if source_path.is_relative_to(Path.cwd()) else cwd
            source = source_path.relative_to(root).as_posix()
            invocation = [executable, *modes]
            inventory.extend(
                (f"{source}::{name}", invocation, name, cwd)
                for name in _list_tests([*invocation, *selectors], cwd)
            )
    return inventory, has_docs


def _rust_case(spec: BuildCase) -> tuple[Case, bool]:
    source, command, name, cwd = spec
    start = time.monotonic()
    invocation = command if command[0] == CARGO else [*command, EXACT_FILTER, name]
    process = _process(invocation, cwd=cwd)
    elapsed = time.monotonic() - start
    result_line = re.compile(
        rf"test {re.escape(name)}(?: - (?:should panic|compile(?: fail)?))?"
        r" \.\.\. (ok|ignored|FAILED)(?:,.*)?"
    )
    matches = [
        match[1] for line in process.stdout.splitlines() if (match := result_line.fullmatch(line))
    ]
    match matches, process.returncode:
        case ["ok"], 0:
            return Case(source, elapsed, "green", "other", source), True
        case ["ignored"], 0:
            return Case(source, elapsed, SKIPPED, "other", source), True
        case ["FAILED"], 101 | 1:
            return Case(source, elapsed, RED, "assertion", source), True
        case _:
            return Case(source, elapsed, RED, "crash", source), False


class RustRunner:
    """Enumerate Cargo tests and time each exact libtest invocation on stable Rust."""

    def __init__(self, selection: list[str]) -> None:
        """Save Cargo build flags and keep private executable selectors in memory."""
        self.selection = selection
        self.inventory: dict[str, BuildCase] = {}

    def _build(self) -> list[BuildCase]:
        split = (
            self.selection.index(SEPARATOR) if SEPARATOR in self.selection else len(self.selection)
        )
        try:
            cargo_flags, filters = _cargo_selection(self.selection[:split])
            selectors, modes = _libtest_selection([*filters, *self.selection[split + 1 :]])
        except ValueError as error:
            sys.stderr.write(f"{error}\n")
            raise
        command = [CARGO, "test", "--jobs", "1", *cargo_flags]
        if DOCS in cargo_flags:
            return _doc_inventory([*command, SEPARATOR, *modes], selectors)
        items, has_docs = _native_inventory(command, selectors, modes)
        if has_docs and not any(NATIVE_TARGET.match(arg) for arg in cargo_flags):
            items.extend(_doc_inventory([*command, DOCS, SEPARATOR, *modes], selectors))
        return items

    def __call__(self, case: Case | None) -> Batch:
        """Run all inventoried cases or run one case from the same inventory."""
        try:
            if case is None:
                items = self._build()
                self.inventory = {item[0]: item for item in items}
                if len(items) != len(self.inventory):
                    return Batch([], False)
            else:
                items = [self.inventory[case.key]]
            attempts = [_rust_case(spec) for spec in items]
            return Batch([attempt[0] for attempt in attempts], all(ok for _, ok in attempts))
        except (OSError, ValueError, TypeError, KeyError):
            return Batch([], False)


def main() -> int:
    """Dispatch a native runner and return the release-job status."""
    args = arguments(__doc__)
    if not args.selection:
        sys.stderr.write("A runner is required after --. Choose node, vitest or rust.\n")
        return 2
    kind, *selection = args.selection
    runner: Callable[[Case | None], Batch]
    match kind:
        case "node" | "vitest":
            runner = NodeRunner(selection, vitest=kind == VITEST)
        case "rust":
            runner = RustRunner(selection)
        case _:
            sys.stderr.write("Unknown runner. Choose node, vitest or rust.\n")
            return 2
    try:
        return measure(args, runner)
    except OSError:
        sys.stderr.write("Unable to write the test-time artifact.\n")
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
