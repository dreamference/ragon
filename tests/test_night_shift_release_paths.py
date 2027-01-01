"""Night Shift on the release-built `ragon`: shipped settings, a failing model, a dropped task.

Only the model is a stand-in. Set RAGON_BIN to the release-built launcher, as for
`tests/test_night_shift.py`, whose fixtures these tests share.
"""

from __future__ import annotations

import json
import re
import runpy
import subprocess
import sys
import threading
from contextlib import contextmanager
from pathlib import Path

import pytest

from dreamference.night_shift.night_shift_runner import NightShiftRunner
from dreamference.night_shift.night_shift_settings import NightShiftSettings
from tests.test_automation_scheduler_real import CAUSE, model_server
from tests.test_night_shift import (  # noqa: F401 - fixtures
    git,
    night_release_binary,
    night_release_repo,
    night_release_without_systemd,
)

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(sys.platform != "linux", reason="Night Shift uses bubblewrap on Linux"),
]


@contextmanager
def writing_model():
    """The CI stand-in: asks once for a shell command that writes the file, then says `pong`."""
    stub = Path(__file__).resolve().parents[1] / ".github/scripts/stub_model_server.py"
    make_server = runpy.run_path(str(stub))["make_server"]
    with make_server(0, command="echo 42 > answer.txt", metrics=True) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


def queue(binary: str, repo, night, test: str) -> tuple:
    command = [binary, "night", "add", "--test", test, "Write the answer down"]
    added = subprocess.run(
        command, cwd=repo, capture_output=True, text=True, timeout=30, check=False
    )
    assert added.returncode == 0, (added.stdout, added.stderr)
    (task_file,) = (night / "tasks").glob("*.json")
    return task_file, json.loads(task_file.read_text(encoding="utf-8"))


def run_night(binary: str, night, model) -> int:
    host = f"http://127.0.0.1:{model.server_address[1]}"
    return NightShiftRunner.run(
        minutes=5,
        idle_minutes=0,
        night_dir=night,
        ragon_bin=binary,
        vllm_host=host,
        # Everything as shipped; `nodes` only keeps the test off the network.
        settings=NightShiftSettings({"nodes": "none"}),
        ignore_sessions=True,
    )


def logs(night) -> str:
    return "\n".join(
        log.read_text(encoding="utf-8", errors="replace")[-4000:]
        for log in (night / "logs").glob("*")
    )


@pytest.fixture
def night(night_release_binary, night_release_repo, night_release_without_systemd, monkeypatch):  # noqa: F811
    repo, base, folder = night_release_repo
    # `run` leaves the flag on the class; monkeypatch puts it back for the tests that follow.
    monkeypatch.setattr(NightShiftRunner, "ignore_sessions", False)
    return night_release_binary, repo, base, folder


def test_a_night_with_the_shipped_settings_leaves_a_branch_and_a_report(night, monkeypatch):
    binary, repo, base, folder = night
    with writing_model() as model:
        monkeypatch.setenv("DREAMFERENCE_VLLM_HOST", f"http://127.0.0.1:{model.server_address[1]}")
        task_file, queued = queue(binary, repo, folder, "test -s answer.txt")
        assert run_night(binary, folder, model) == 0

    finished = json.loads(task_file.read_text(encoding="utf-8"))
    assert finished["status"] == "done", (finished, logs(folder))
    assert (finished["result"]["best_of"]["n"], finished["result"]["best_of"]["ran"]) == (3, 3), (
        finished
    )
    branch = queued["branch"]
    assert git(repo, "show", f"{branch}:answer.txt").stdout == "42\n"
    assert git(repo, "rev-parse", f"{branch}^").stdout.strip() == base
    (report,) = (folder / "reports").glob("*.md")
    text = report.read_text(encoding="utf-8")
    assert f"### {queued['id']} — done" in text, text
    assert "- Best of 3: 3 of 3 attempts ran;" in text, text
    assert f"Branch: `{branch}`" in text, text
    assert git(repo, "rev-parse", "HEAD").stdout.strip() == base
    assert git(repo, "status", "--porcelain").stdout == ""


def test_a_task_the_model_refuses_is_reported_failed_and_its_log_says_why(night, monkeypatch):
    binary, repo, base, folder = night
    with model_server(refuse=True) as model:
        monkeypatch.setenv("DREAMFERENCE_VLLM_HOST", f"http://127.0.0.1:{model.server_address[1]}")
        task_file, queued = queue(binary, repo, folder, "true")
        assert run_night(binary, folder, model) == 0

    assert model.requests, "the night never asked the model"
    finished = json.loads(task_file.read_text(encoding="utf-8"))
    assert finished["status"] == "failed", (finished, logs(folder))
    assert git(repo, "rev-parse", "HEAD").stdout.strip() == base
    (report,) = (folder / "reports").glob("*.md")
    text = report.read_text(encoding="utf-8")
    assert f"### {queued['id']} — failed" in text, text
    # The report sends the reader to the log, and the log it names holds the model's own words.
    assert "see the log" in text, text
    named = re.findall(r"log `([^`]+)`", text)
    assert named, text
    assert CAUSE in Path(named[-1]).read_text(encoding="utf-8"), text


def test_a_running_task_that_is_dropped_ends_cancelled_with_nothing_committed(night, monkeypatch):
    binary, repo, base, folder = night
    with model_server(held=True, command="echo 42 > answer.txt") as model:
        monkeypatch.setenv("DREAMFERENCE_VLLM_HOST", f"http://127.0.0.1:{model.server_address[1]}")
        task_file, queued = queue(binary, repo, folder, "test -s answer.txt")
        dropped: list[subprocess.CompletedProcess] = []

        def drop() -> None:
            if model.asked.wait(120):
                command = [binary, "night", "drop", queued["id"]]
                dropped.append(
                    subprocess.run(
                        command, cwd=repo, capture_output=True, text=True, timeout=60, check=False
                    )
                )
            model.go_on.set()

        dropper = threading.Thread(target=drop, daemon=True)
        dropper.start()
        assert run_night(binary, folder, model) == 0
        dropper.join(60)

    assert dropped and dropped[0].returncode == 0, dropped
    finished = json.loads(task_file.read_text(encoding="utf-8"))
    assert finished["status"] == "cancelled", (finished, logs(folder))
    branch = queued["branch"]
    assert git(repo, "rev-parse", "--verify", "-q", branch).returncode != 0
    assert not list((folder / "worktrees").glob(f"{queued['id']}*"))
    assert git(repo, "rev-parse", "HEAD").stdout.strip() == base
