"""The fresh-machine release check: its plan and its exit codes, with a recording runner (no machine touched)."""

import importlib.util
import subprocess
import sys
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent.parent / "scripts" / "fresh_machine_check.py"
spec = importlib.util.spec_from_file_location("fresh_machine_check", SCRIPT)
assert spec and spec.loader
check = importlib.util.module_from_spec(spec)
sys.modules["fresh_machine_check"] = check
spec.loader.exec_module(check)

BASE = ["--host", "t-worker", "--candidate", "0.9.9.1", "--previous", "0.9.8"]


def recorder(fail_on=None):
    calls = []

    def run(argv):
        text = " ".join(argv)
        calls.append(text)
        bad = fail_on is not None and fail_on in text
        return subprocess.CompletedProcess(argv, 1 if bad else 0, "", "boom" if bad else "")

    return calls, run


def test_a_dry_run_lists_every_step_and_touches_nothing():
    calls, run = recorder()
    lines = []
    assert check.main([*BASE, "--dry-run"], run, lines.append) == 0
    assert [line.split()[0] for line in lines] == [f"F{n}" for n in range(1, 9)]
    assert calls == []


def test_every_step_passing_exits_zero_and_the_container_is_removed():
    calls, run = recorder()
    assert check.main(BASE, run, lambda line: None) == 0
    assert "docker rm -f" in calls[-1]
    assert sum("docker exec" in c and "bash -lc" in c for c in calls) == 8


def test_the_first_failing_step_stops_the_run_with_exit_one():
    calls, run = recorder(fail_on="ragon logout")
    assert check.main(BASE, run, lambda line: None) == 1
    assert not any("ragon update" in c for c in calls)
    assert "docker rm -f" in calls[-1]


def test_no_container_tool_is_blocked_not_failed():
    _, run = recorder(fail_on="docker run")
    assert check.main(BASE, run, lambda line: None) == 3


def test_the_same_version_twice_is_a_usage_error():
    assert (
        check.main(
            ["--host", "t-w", "--candidate", "1", "--previous", "1"],
            recorder()[1],
            lambda line: None,
        )
        == 2
    )


def test_the_plan_installs_the_previous_release_before_the_upgrade():
    steps = check.plan("0.9.9.1", "0.9.8")
    last = steps[-1].command
    assert last.index("--version 0.9.8") < last.index("ragon update --version 0.9.9.1")
