"""A run that is killed before its summary still names what failed (tracker #3897).

The root `conftest.py` writes each failed or errored test beside the `--junitxml` file the moment
its report arrives. These tests run the real file in a pytest of their own, under xdist.
"""

import contextlib
import json
import os
import shutil
import signal
import subprocess
import sys
import threading
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

BROKEN = """
import time
import pytest


@pytest.fixture
def bad_setup():
    raise RuntimeError("boom-in-setup")


@pytest.fixture
def bad_teardown():
    yield
    raise RuntimeError("boom-in-teardown")


def test_fails():
    assert False, "boom-in-call"


def test_setup_errors(bad_setup):
    pass


def test_teardown_errors(bad_teardown):
    pass


def test_hangs():
    time.sleep(600)
"""


def _start(tmp_path: Path, source: str) -> subprocess.Popen:
    shutil.copy(ROOT / "conftest.py", tmp_path / "conftest.py")
    (tmp_path / "pytest.ini").write_text("[pytest]\n", encoding="utf-8")
    (tmp_path / "test_inner.py").write_text(source, encoding="utf-8")
    env = {k: v for k, v in os.environ.items() if not k.startswith("PYTEST_")}
    env["PYTHONUNBUFFERED"] = "1"
    return subprocess.Popen(
        [
            sys.executable,
            "-m",
            "pytest",
            "test_inner.py",
            "-v",
            "-n",
            "2",
            "--dist",
            "worksteal",
            "-p",
            "no:cacheprovider",
            "--junitxml=pytest-full.xml",
        ],
        cwd=tmp_path,
        env=env,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        start_new_session=True,
    )


def _kill(run: subprocess.Popen) -> None:
    if os.name == "posix":
        with contextlib.suppress(ProcessLookupError):
            os.killpg(run.pid, signal.SIGKILL)
    else:
        subprocess.run(["taskkill", "/F", "/T", "/PID", str(run.pid)], capture_output=True)


def _records(tmp_path: Path) -> list[dict]:
    journal = tmp_path / "pytest-full.failures.jsonl"
    assert journal.is_file(), "no failure was saved"
    return [json.loads(line) for line in journal.read_text(encoding="utf-8").splitlines()]


def test_a_killed_run_has_saved_each_failure_with_its_error(tmp_path):
    (tmp_path / "pytest-full.failures.jsonl").write_text('{"nodeid": "stale"}\n', encoding="utf-8")
    run = _start(tmp_path, BROKEN)
    watchdog = threading.Timer(120, _kill, [run])
    watchdog.start()
    wanted = {
        "FAILED test_inner.py::test_fails",
        "ERROR test_inner.py::test_setup_errors",
        "ERROR test_inner.py::test_teardown_errors",
    }
    output = ""
    try:
        # Not by line: the reporter ends a line only when it starts the next one, and the hanging
        # test starts none.
        while not all(w in output for w in wanted):
            chunk = os.read(run.stdout.fileno(), 4096)
            if not chunk:
                break
            output += chunk.decode("utf-8", "replace")
    finally:
        watchdog.cancel()
        _kill(run)
        run.wait()
        run.stdout.close()
    assert all(w in output for w in wanted), output
    assert not (tmp_path / "pytest-full.xml").exists()
    saved = {(r["nodeid"], r["when"]): r["error"] for r in _records(tmp_path)}
    assert set(saved) == {
        ("test_inner.py::test_fails", "call"),
        ("test_inner.py::test_setup_errors", "setup"),
        ("test_inner.py::test_teardown_errors", "teardown"),
    }
    assert "boom-in-call" in saved["test_inner.py::test_fails", "call"]
    assert "boom-in-setup" in saved["test_inner.py::test_setup_errors", "setup"]
    assert "boom-in-teardown" in saved["test_inner.py::test_teardown_errors", "teardown"]


def test_a_module_that_cannot_be_collected_is_saved_too(tmp_path):
    run = _start(tmp_path, "raise RuntimeError('boom-in-collection')\n")
    try:
        output, _ = run.communicate(timeout=120)
    finally:
        _kill(run)
    records = _records(tmp_path)
    assert [(r["nodeid"], r["when"]) for r in records] == [("test_inner.py", "collect")], output
    assert "boom-in-collection" in records[0]["error"]
