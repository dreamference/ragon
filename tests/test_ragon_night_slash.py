"""`/night` typed in the built `ragon`: a task queued from the composer is listed by a later session.

A real terminal session of the real binary on a node; only the model server is a stand-in, which `/night`
never asks for a turn. A release-gate run (`RAGON_RELEASE_GATE=1`) fails, not skips, when the
binary or the terminal modules are missing.
"""

import io
import json
import os
import threading
import time
from collections.abc import Iterator
from http.server import ThreadingHTTPServer
from pathlib import Path

import pytest

from tests import test_ragon_slash_commands as slash
from tests.test_automation_run_one_real_app_server import StandIn

pytestmark = pytest.mark.installed_binary

GATE = os.environ.get("RAGON_RELEASE_GATE") == "1"
TASK = "check the nightly-marker-7319 report"
# The throwaway repository and CODEX_HOME of the live slash-command tests.
workspace = slash.workspace
codex_home = slash.codex_home


@pytest.fixture(autouse=True)
def _need_built_ragon() -> None:
    missing = None
    if not os.access(slash.RAGON, os.X_OK):
        missing = f"no built ragon at {slash.RAGON}"
    elif slash.pexpect is None:
        missing = "pexpect and pyte are not installed"
    if missing:
        (pytest.fail if GATE else pytest.skip)(missing)


@pytest.fixture
def model_server(monkeypatch: pytest.MonkeyPatch) -> Iterator[None]:
    httpd = ThreadingHTTPServer(("127.0.0.1", 0), StandIn)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    monkeypatch.setattr(slash, "VLLM_HOST", f"http://127.0.0.1:{httpd.server_port}")
    yield
    httpd.shutdown()


def _typed(workspace: Path, codex_home: Path, line: str, expect: str) -> str:
    session = slash.Session(workspace, codex_home, [])
    try:
        session.wait_ready()
        session.command(line)
        seen = session.wait_for(lambda text: expect in text, timeout=30)
        assert seen, f"{line!r} never showed {expect!r}:\n{session.text()}"
        return session.text()
    finally:
        session.close()


def test_night_add_queues_a_task_that_night_then_lists(
    model_server: None,
    workspace: Path,
    codex_home: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    # Only a node queues a task (a client is told nothing there would run it): give this HOME a node id.
    node = tmp_path / "home" / ".config" / "dreamference"
    node.mkdir(parents=True)
    (node / "node-id").write_text("11111111-2222-4333-8444-555555555555\n")

    added = _typed(workspace, codex_home, f"/night add {TASK}", "Queued ")
    assert "Place in the queue: 1 of 1 for this repository." in added

    records = [
        json.loads(p.read_text(encoding="utf-8")) for p in codex_home.glob("night/**/*.json")
    ]
    queued = [r for r in records if r.get("task") == TASK]
    assert [r["status"] for r in queued] == ["queued"], records

    # A new session has not typed the task: what it shows comes from the queue alone.
    time.sleep(1)
    listed = _typed(workspace, codex_home, "/night", "nightly-marker-7319")
    assert queued[0]["id"] in listed


def test_a_new_session_says_once_what_a_night_run_finished(
    model_server: None,
    workspace: Path,
    codex_home: Path,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    node = tmp_path / "home" / ".config" / "dreamference"
    node.mkdir(parents=True)
    (node / "node-id").write_text("11111111-2222-4333-8444-555555555555\n")
    _typed(workspace, codex_home, f"/night add {TASK}", "Queued ")
    # What a night run leaves in the record of a task it finished.
    (path,) = codex_home.glob("night/tasks/*.json")
    record = json.loads(path.read_text(encoding="utf-8"))
    record["status"] = "done"
    record["history"].append({"at": "2030-01-02T03:04:05+00:00", "status": "done"})
    path.write_text(json.dumps(record), encoding="utf-8")

    line = "Night Shift: 1 done \u2014 /night report".encode()
    # The line is printed before the interface draws, so it may scroll off the emulated screen:
    # it is looked for in what the process wrote.
    first_wrote, second_wrote = io.BytesIO(), io.BytesIO()
    first = slash.Session(workspace, codex_home, [])
    try:
        first.child.logfile_read = first_wrote
        first.wait_ready()
        assert first_wrote.getvalue().count(line) == 1, first.text()
    finally:
        first.close()
    second = slash.Session(workspace, codex_home, [])
    try:
        second.child.logfile_read = second_wrote
        second.wait_ready()
        second.command("/night")
        assert second.wait_for(lambda text: path.stem in text, timeout=30), second.text()
        assert line not in second_wrote.getvalue()
    finally:
        second.close()
