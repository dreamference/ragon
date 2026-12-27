"""Root conftest: no pytest run started anywhere under the checkout sees the real home folder.

`tests/conftest.py` gives every test of `tests/` its own home, but a suite run from another
folder (a scratch test, a run that names a file elsewhere) never
loads it, and such a run wrote its fixtures over the real `~/.ssh/authorized_keys` and locked the
night scheduler out. This file is above every test folder, so it always loads; it
only moves HOME, and `tests/conftest.py` then does the rest for its own tests.

It also keeps the failure journal of a `--junitxml` run: pytest writes that report only at the end,
so a run that is interrupted would leave failure marks with no test names behind them.
"""

import json
import os
from pathlib import Path

import pytest


class _FailureJournal:
    """`<report>.failures.jsonl`: one line per failed or errored test, on disk as it happens."""

    def __init__(self, xmlpath: str) -> None:
        report = Path(os.path.abspath(os.path.expanduser(os.path.expandvars(xmlpath))))
        self.path = report.with_suffix(".failures.jsonl")
        self.path.unlink(missing_ok=True)
        # Under xdist every worker collects, so one broken module is reported once by each.
        self.saved: set[tuple[str, str]] = set()

    def _save(self, report, when: str) -> None:
        if not report.failed or (report.nodeid, when) in self.saved:
            return
        self.saved.add((report.nodeid, when))
        record = {"nodeid": report.nodeid, "when": when, "error": report.longreprtext}
        self.path.parent.mkdir(parents=True, exist_ok=True)
        with self.path.open("a", encoding="utf-8") as journal:
            journal.write(json.dumps(record) + "\n")
            journal.flush()
            os.fsync(journal.fileno())

    @pytest.hookimpl(tryfirst=True)
    def pytest_runtest_logreport(self, report) -> None:
        self._save(report, report.when)

    @pytest.hookimpl(tryfirst=True)
    def pytest_collectreport(self, report) -> None:
        self._save(report, "collect")


def pytest_configure(config):
    xmlpath = config.getoption("xmlpath", None)
    # Under xdist every report reaches the controller; a worker writing too would double each line.
    if xmlpath and not hasattr(config, "workerinput"):
        config.pluginmanager.register(_FailureJournal(xmlpath), "failure-journal")


@pytest.fixture(autouse=True)
def _scratch_home_below_every_folder(tmp_path_factory, monkeypatch):
    scratch = str(tmp_path_factory.mktemp("root-home"))
    monkeypatch.setenv("HOME", scratch)
    monkeypatch.setenv("USERPROFILE", scratch)
