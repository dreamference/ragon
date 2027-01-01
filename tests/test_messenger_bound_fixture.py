"""The accounts service of the messenger release test ends with the test, also when its set-up fails.

The service runs in a thread that is no daemon, so one left behind keeps the release build's pytest
from ever ending (tracker #5397). The cases run in a child process, which can be ended from outside.
"""

import os
import subprocess
import sys
from pathlib import Path

TESTS = Path(__file__).resolve().parent
CASES = """
import sqlite3

import pytest
from messenger_node import AccountsService, AccountsStore, accounts_service

made = []
server = AccountsService.server
AccountsService.server = lambda *args, **kwargs: made.append(server(*args, **kwargs)) or made[-1]


@pytest.fixture(autouse=True)
def in_memory_accounts_database(monkeypatch):
    # These cases check listener cleanup. They do not reopen the accounts database.
    connect = sqlite3.connect

    def open_database(database, *args, **kwargs):
        if getattr(database, "name", None) == "accounts.db":
            database = ":memory:"
        return connect(database, *args, **kwargs)

    monkeypatch.setattr(sqlite3, "connect", open_database)


@pytest.fixture
def accounts(tmp_path):
    with accounts_service(tmp_path) as service:
        yield service


@pytest.fixture
def no_key(monkeypatch):
    def refuse(*_args, **_kwargs):
        raise RuntimeError("no key today")

    monkeypatch.setattr(AccountsStore, "mint_key", refuse)


def test_set_up_fails(no_key, accounts):
    pass


def test_set_up_works(accounts):
    assert made[-1].socket.fileno() != -1


def test_every_port_is_closed():
    assert [service.socket.fileno() for service in made] == [-1] * len(made)
"""


def test_the_accounts_service_ends_when_its_set_up_fails_and_when_the_test_is_over(tmp_path):
    cases = tmp_path / "test_cases.py"
    cases.write_text(CASES, encoding="utf-8")
    path = os.pathsep.join((str(TESTS), str(TESTS.parent)))
    env = {k: v for k, v in os.environ.items() if k != "PYTEST_ADDOPTS"} | {"PYTHONPATH": path}
    run = subprocess.run(
        [
            sys.executable,
            "-m",
            "pytest",
            "-q",
            "-W",
            "ignore",
            "-p",
            "no:cacheprovider",
            str(cases),
        ],
        cwd=tmp_path,
        env=env,
        capture_output=True,
        text=True,
        timeout=60,
    )
    assert "2 passed, 1 error in " in run.stdout.strip().splitlines()[-1], run.stdout
    assert "no key today" in run.stdout
