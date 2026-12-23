"""Pytest plugin of an engine hand run: one file per pytest process with what became of every case.

scripts/engine_hand_run.py loads it with PYTEST_ADDOPTS and reads the files. Each line is JSON: first the command
line, then [file, node name, phase, outcome] per report, and last the exit status. A file without that last line is
of a process that did not finish.
"""

from __future__ import annotations

import json
import os
import sys
import uuid
from pathlib import Path

import pytest


def where(item: pytest.Item) -> list[str]:
    """The case's own file, wherever pytest was started, and its name in it."""
    return [str(item.path.resolve()), item.nodeid.partition("::")[2]]


@pytest.hookimpl(hookwrapper=True)
def pytest_runtest_makereport(item: pytest.Item):
    """Give each report its case's file."""
    made = yield
    made.get_result().hand_run_case = where(item)


def pytest_configure(config: pytest.Config) -> None:
    """Start this process's file. An xdist worker gets one too, which no contract's command accounts for."""
    config.pluginmanager.register(Cases(Path(os.environ["HAND_RUN_CASES"])))


class Cases:
    """The file of one pytest process."""

    def __init__(self, folder: Path) -> None:
        """Open a new file; no process writes into another's."""
        self.file = (folder / f"{uuid.uuid4().hex}.jsonl").open("x", encoding="utf-8")
        self.write(sys.orig_argv)

    def write(self, line: object) -> None:
        """Add a line that outlives a crash."""
        self.file.write(json.dumps(line) + "\n")
        self.file.flush()

    def pytest_deselected(self, items: list[pytest.Item]) -> None:
        """A case that an option or the engine's own conftest.py leaves out is still one of its cases."""
        for item in items:
            self.write([*where(item), "collection", "deselected"])

    def pytest_collection_finish(self, session: pytest.Session) -> None:
        """Only a listing names cases here: collected is not run."""
        if session.config.option.collectonly:
            for item in session.items:
                self.write([*where(item), "collected", "passed"])

    def pytest_runtest_logreport(self, report: pytest.TestReport) -> None:
        """Write an outcome. A passed subtest is no case; an xfail mark makes even a pass something else."""
        if hasattr(report, "context") and report.passed:
            return
        outcome = "xfail" if hasattr(report, "wasxfail") else report.outcome
        case = getattr(report, "hand_run_case", ["", report.nodeid])
        self.write([*case, report.when, outcome])

    @pytest.hookimpl(trylast=True)
    def pytest_sessionfinish(self, session: pytest.Session) -> None:
        """Close the file."""
        self.write(int(session.exitstatus))
