"""Measure pytest cases and apply the release job's single-retry policy."""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import re
import subprocess
import sys
import tempfile
import tomllib
from collections import defaultdict
from collections.abc import Callable
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Final

MAX_RETRIES: Final = 5
HOME_PLUGIN: Final = Path(__file__).resolve().parent
RED: Final = "red"
SKIPPED: Final = "skipped"
CALL_PHASE: Final = "call"
XDIST_WORKERS: Final = "-n"


@dataclass(frozen=True)
class Case:
    """One result. The runner's private selector is excluded from published records."""

    test: str
    seconds: float
    result: str
    error: str
    key: str


@dataclass(frozen=True)
class Batch:
    """Test results and whether the runner completed without an unrelated failure."""

    cases: list[Case]
    complete: bool


def arguments(description: str, runners: tuple[str, ...] = ()) -> argparse.Namespace:
    """Read the common release-job flags and the runner selection."""
    parser = argparse.ArgumentParser(description=description, allow_abbrev=False)
    if runners:
        parser.add_argument("runner", choices=runners)
    parser.add_argument("--release-file", type=Path, required=True, help="pinned release.toml")
    parser.add_argument("--prior-retries", type=Path, help="JSON array from the job history reader")
    parser.add_argument("--repeated", action="store_true", help="this is a repeat of the job")
    parser.add_argument("--machine", required=True, help="declared machine kind")
    parser.add_argument("--limit", type=float, required=True, help="declared per-test seconds")
    parser.add_argument("--output", type=Path, required=True, help="JSON artifact destination")
    parser.add_argument("selection", nargs=argparse.REMAINDER, help="runner arguments after --")
    args = parser.parse_args()
    if not math.isfinite(args.limit) or args.limit <= 0:
        parser.error("limit must be finite and positive")
    if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.-]*", args.machine):
        parser.error("invalid machine kind")
    if args.selection[:1] == ["--"]:
        args.selection.pop(0)
    return args


def _permitted(path: Path) -> dict[str, int]:
    try:
        table = tomllib.loads(path.read_text(encoding="utf-8")).get("may_retry", {})
        if isinstance(table, dict) and all(
            name and type(issue) is int and issue > 0 for name, issue in table.items()
        ):
            return table
    except (OSError, ValueError):
        return {}
    return {}


def _history(path: Path | None) -> set[str] | None:
    if path is not None:
        try:
            names = json.loads(path.read_text(encoding="utf-8"))
            if isinstance(names, list) and all(isinstance(name, str) and name for name in names):
                return set(names)
        except (OSError, ValueError):
            return None
    return None


def _write(path: Path, times: list[dict], retries: list[dict]) -> None:
    with tempfile.NamedTemporaryFile(
        mode="w", encoding="utf-8", dir=path.parent, delete=False
    ) as stream:
        temporary = Path(stream.name)
        try:
            json.dump({"times": times, "retries": retries}, stream, allow_nan=False)
            stream.write("\n")
            stream.close()
            temporary.replace(path)
        finally:
            temporary.unlink(missing_ok=True)


def _times(cases: dict[str, Case], retried: set[str], args: argparse.Namespace) -> list[dict]:
    groups: dict[str, list[Case]] = defaultdict(list)
    for case in cases.values():
        groups[case.test].append(case)
    return [
        {
            "test": name,
            "seconds": max(case.seconds for case in group),
            "limit": args.limit,
            "tries": 2 if name in retried else 1,
            "machine": args.machine,
            "result": next(
                state
                for state in ("red", "green", "skipped")
                if any(case.result == state for case in group)
            ),
        }
        for name, group in sorted(groups.items())
    ]


def _can_retry(
    args: argparse.Namespace,
    batch: Batch,
    failed: list[Case],
    allowed: dict[str, int],
    prior: set[str] | None,
) -> bool:
    names = {case.test for case in failed}
    return (
        batch.complete
        and not args.repeated
        and prior is not None
        and 0 < len(failed) <= MAX_RETRIES
        and len(names) == len(failed)
        and names <= allowed.keys()
        and names.isdisjoint(prior)
    )


def _retry_result(attempt: Batch, initial: Case) -> Case:
    if not attempt.complete or len(attempt.cases) != 1 or attempt.cases[0].key != initial.key:
        return Case(initial.test, initial.seconds, RED, "crash", initial.key)
    result = attempt.cases[0]
    if result.result == SKIPPED:
        return Case(initial.test, result.seconds, RED, "other", initial.key)
    error = result.error if result.result == RED else initial.error
    return Case(result.test, result.seconds, result.result, error, result.key)


def measure(args: argparse.Namespace, run: Callable[[Case | None], Batch]) -> int:
    """Run the full selection, then conditionally run each failed test in isolation."""
    prior = _history(args.prior_retries)
    allowed = _permitted(args.release_file)
    args.output.unlink(missing_ok=True)
    initial = run(None)
    cases = {case.key: case for case in initial.cases}
    failed = [case for case in initial.cases if case.result == RED]
    retries: list[dict] = []
    retried: set[str] = set()
    _write(args.output, _times(cases, retried, args), retries)
    if _can_retry(args, initial, failed, allowed, prior):
        for case in failed:
            retried.add(case.test)
            entry = {
                "test": case.test,
                "issue": allowed[case.test],
                "try": 2,
                "machine": args.machine,
                "result": "red",
                "error": "crash",
            }
            retries.append(entry)
            _write(args.output, _times(cases, retried, args), retries)
            outcome = _retry_result(run(case), case)
            cases[case.key] = outcome
            entry.update(result=outcome.result, error=outcome.error)
            _write(args.output, _times(cases, retried, args), retries)
    return int(
        not initial.complete or not cases or any(case.result == RED for case in cases.values())
    )


def _key(nodeid: str) -> str:
    return hashlib.sha256(nodeid.encode()).hexdigest()


class PytestTimes:
    """Collect pytest reports in the controller, including reports sent by xdist."""

    def __init__(self) -> None:
        """Create an empty report for this invocation."""
        self.cases: dict[str, Case] = {}
        self.collection_failed = False

    def pytest_collection_modifyitems(self, config, items) -> None:
        """Select exactly the failing invocation for a retry."""
        key = os.environ.get("_RELEASE_PYTEST_CASE")
        if key:
            removed = [item for item in items if _key(item.nodeid) != key]
            items[:] = [item for item in items if _key(item.nodeid) == key]
            config.hook.pytest_deselected(items=removed)

    def pytest_runtest_makereport(self, call):
        """Classify failing reports before pytest serializes them."""
        report = yield
        if report.failed and call.excinfo:
            if report.when != CALL_PHASE:
                report.release_error = "setup"
            elif call.excinfo.errisinstance(TimeoutError):
                report.release_error = "timeout"
            elif call.excinfo.errisinstance(AssertionError):
                report.release_error = "assertion"
        return report

    def pytest_collectreport(self, report) -> None:
        """Keep collection errors from qualifying for a test retry."""
        self.collection_failed |= report.failed

    def pytest_runtest_logreport(self, report) -> None:
        """Add a phase duration to its case and retain failing outcomes."""
        key = _key(report.nodeid)
        test = report.nodeid.partition("[")[0]
        old = self.cases.get(key, Case(test, 0, "green", "other", key))
        result, error = old.result, old.error
        if report.failed:
            result, error = "red", getattr(report, "release_error", "other")
        elif report.skipped and result != RED:
            result = "skipped"
        self.cases[key] = Case(test, old.seconds + report.duration, result, error, key)

    def pytest_sessionfinish(self, session, exitstatus: int) -> None:
        """Write the controller report for the parent process."""
        if hasattr(session.config, "workerinput"):
            return
        expected = 1 if any(case.result == RED for case in self.cases.values()) else 0
        output = Path(os.environ["_RELEASE_PYTEST_REPORT"])
        output.write_text(
            json.dumps(
                {
                    "complete": not self.collection_failed and exitstatus == expected,
                    "cases": [asdict(case) for case in self.cases.values()],
                }
            ),
            encoding="utf-8",
        )


def pytest_configure(config) -> None:
    """Install the report hooks in the isolated pytest invocation."""
    import pytest

    pytest.hookimpl(wrapper=True)(PytestTimes.pytest_runtest_makereport)
    pytest.hookimpl(trylast=True)(PytestTimes.pytest_collection_modifyitems)
    config.pluginmanager.register(PytestTimes())


def _pytest(selection: list[str], case: Case | None) -> Batch:
    # The existing JUnit path also enables a journal containing raw failure messages.
    if any(arg.startswith(("--junit", "--log-file", "--resultlog")) for arg in selection):
        return Batch([], False)
    with tempfile.TemporaryDirectory() as tmp:
        report = Path(tmp) / "report.json"
        search = os.pathsep.join(filter(None, (str(HOME_PLUGIN), os.environ.get("PYTHONPATH"))))
        env = {
            **os.environ,
            "PYTHONPATH": search,
            "PYTEST_ADDOPTS": "",
            "_RELEASE_PYTEST_REPORT": str(report),
            "_RELEASE_PYTEST_CASE": case.key if case else "",
        }
        command = [
            sys.executable,
            "-m",
            "pytest",
            "-p",
            "test_times",
            "-o",
            "addopts=",
            *selection,
            "--maxfail=0",
        ]
        # Leave collection/selection intact but stop using workers for this invocation.
        if case is not None and any(
            arg == XDIST_WORKERS
            or re.match(r"-n(?:\d|auto|logical)", arg)
            or arg.startswith("--numprocesses")
            for arg in selection
        ):
            command.extend([XDIST_WORKERS, "0"])
        try:
            process = subprocess.run(
                command, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False
            )
            data = json.loads(report.read_text(encoding="utf-8"))
            return Batch(
                [Case(**row) for row in data["cases"]],
                data["complete"] and process.returncode in (0, 1),
            )
        except (OSError, ValueError, TypeError, KeyError):
            return Batch([], False)


def main() -> int:
    """Run a pytest selection and return the release-job status."""
    args = arguments(__doc__)
    try:
        return measure(args, lambda case: _pytest(args.selection, case))
    except OSError:
        sys.stderr.write("Unable to write the test-time artifact.\n")
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
