"""The Desk quality gate's wiring: `scripts/desk_eval.py` run as the release check runs it.

The audit (surfaces with no end-to-end test) found the gate only exercised through `main()` with
stand-ins. Here the real script is a subprocess against the shipped task tree (`tests/desk`): the
reference check grades all 60 tasks, and a live run exits non-zero when nothing could be graded or
no model server is named. The 60 tasks are not run by an agent: that needs a model server.
"""

import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts" / "desk_eval.py"
TYPES = {"doc", "sheet", "slides", "pdf"}


def run(*args, timeout=600):
    return subprocess.run(
        [sys.executable, str(SCRIPT), *args],
        capture_output=True,
        text=True,
        timeout=timeout,
        cwd=ROOT,
        check=False,
    )


def test_the_reference_check_grades_all_sixty_shipped_tasks():
    done = run("--reference-only", "--no-office", "--json")
    assert done.returncode == 0, done.stderr[-500:]
    report = json.loads(done.stdout)
    assert report["overall"]["total"] == 60
    assert report["overall"]["passed"] == 60
    assert set(report["by_type"]) == TYPES
    assert report["release_status"] == "reference_check"


def test_a_live_run_where_the_agent_fails_does_not_pass_the_gate():
    done = run(
        "--host", "http://127.0.0.1:9", "--ragon", "/bin/false", "--no-office", "--limit", "2",
        "--json",
    )  # fmt: skip
    assert done.returncode == 1, (done.stdout[-300:], done.stderr[-300:])
    report = json.loads(done.stdout)
    assert report["gate_passed"] is False
    assert report["release_status"] == "preview"
    assert report["overall"]["passed"] == 0


def test_a_live_run_without_a_model_server_is_a_usage_error():
    done = run("--no-office", "--limit", "1")
    assert done.returncode == 2
    assert "--host" in done.stderr
