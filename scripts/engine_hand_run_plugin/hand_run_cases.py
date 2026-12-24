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
from collections import Counter
from pathlib import Path

import pytest


def where(item: pytest.Item) -> list[str]:
    """The case's own file, wherever pytest was started, and its name in it."""
    return [str(item.path.resolve()), item.nodeid.partition("::")[2]]


def expected_failure(item: pytest.Item) -> list[str]:
    """The reason of the case's xfail mark, if its one mark always applies and refuses a pass."""
    marks = list(item.iter_markers("xfail"))
    if len(marks) != 1 or marks[0].args or marks[0].kwargs.keys() - {"reason", "strict", "raises"}:
        return []
    return [str(marks[0].kwargs.get("reason"))] if marks[0].kwargs.get("strict") is True else []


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
        self.found: list[pytest.Item] = []
        self.write(sys.orig_argv)

    def write(self, line: object) -> None:
        """Add a line that outlives a crash."""
        self.file.write(json.dumps(line) + "\n")
        self.file.flush()

    def pytest_itemcollected(self, item: pytest.Item) -> None:
        """Keep each case as pytest makes it, before any option, conftest.py or plugin can select among them."""
        self.found.append(item)

    @pytest.hookimpl(trylast=True)
    def pytest_collection_finish(self, session: pytest.Session) -> None:
        """A case that has left the list is still one of the engine's, whether or not pytest was told.

        Only a listing names the others here: collected is not run.
        """
        kept = [tuple(where(item)) for item in session.items]
        for case in (Counter(tuple(where(item)) for item in self.found) - Counter(kept)).elements():
            self.write([*case, "collection", "deselected"])
        if session.config.option.collectonly:
            for item in session.items:
                self.write([*where(item), "collected", "passed"])
                for reason in expected_failure(item):
                    self.write([*where(item), "marked", f"xfail: {reason}"])

    def pytest_runtest_logreport(self, report: pytest.TestReport) -> None:
        """Write an outcome. A passed subtest is no case; an xfail mark makes even a pass something else.

        An expected failure carries the reason of its mark, so that a reader can tell which one it is.
        """
        if hasattr(report, "context") and report.passed:
            return
        outcome = report.outcome
        if hasattr(report, "wasxfail"):
            outcome = "xpass" if report.passed else f"xfail: {report.wasxfail}"
        case = getattr(report, "hand_run_case", ["", report.nodeid])
        self.write([*case, report.when, outcome])

    @pytest.hookimpl(trylast=True)
    def pytest_sessionfinish(self, session: pytest.Session) -> None:
        """Close the file."""
        self.write(int(session.exitstatus))
