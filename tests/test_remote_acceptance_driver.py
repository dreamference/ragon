"""The daily check from outside the LAN (scripts/remote_acceptance/run.sh), against a stand-in GitHub.

The real script runs; only ``gh``, ``ragon-admin``, ``owner-notify``, ``sleep`` and ``date`` are
stand-ins. The stand-in ``gh`` puts the script's own ``--jq`` filters to the real ``jq``.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "remote_acceptance" / "run.sh"
UNPAID = (
    "The job was not started because recent account payments have failed or your spending limit "
    "needs to be increased."
)
STEPS = [
    {"number": 1, "name": "Set up job", "status": "completed", "conclusion": "success"},
    {"number": 2, "name": "Bundle (masked)", "status": "completed", "conclusion": "success"},
]
FAILED_STEP = {
    "number": 7,
    "name": "Checks against the node",
    "status": "completed",
    "conclusion": "failure",
}
RELAYED = "ACCEPT INFO peer status Connected, connection Relayed, relayed yes, latency 164 ms"
DIRECT = "ACCEPT INFO peer status Connected, connection P2P, relayed no, latency 152 ms"
SUNDAY = "7"
MONDAY = "1"

GH = """#!/usr/bin/env bash
state=$STAND_IN_STATE
echo "$*" >> "$state/gh.txt"
filter=""; log=0; previous=""
for word in "$@"; do
  [ "$previous" = --jq ] && filter=$word
  [ "$word" = --log ] && log=1
  case "$word" in label=*) printf '%s' "${word#label=}" > "$state/label" ;; esac
  previous=$word
done
case "$1 $2" in
  "run list")
    jq -n --arg title "linux $(cat "$state/label")" '[{databaseId: 42, displayTitle: $title}]' | jq -r "$filter" ;;
  "run view")
    if [ "$log" = 1 ]; then cat "$state/log.txt"; else jq -r "$filter" "$state/run.json"; fi ;;
  "api "*) jq -r "$filter" "$state/annotations.json" ;;
esac
"""
ADMIN = """#!/usr/bin/env bash
while [ $# -gt 0 ]; do
  [ "$1" = --bundle-file ] && echo '{}' > "$2"
  shift
done
"""
NOTIFY = """#!/usr/bin/env bash
echo "$*" >> "$STAND_IN_STATE/notified.txt"
"""
DATE = """#!/usr/bin/env bash
case "$*" in *+%u*) echo "$STAND_IN_WEEKDAY" ;; *) exec /bin/date "$@" ;; esac
"""
SLEEP = """#!/usr/bin/env bash
echo "$1" >> "$STAND_IN_STATE/slept.txt"
"""


class Github:
    """The stand-in's answers, and what the script asked of it."""

    def __init__(self, home: Path) -> None:
        self.home = home
        self.state = home / "state"
        self.state.mkdir(parents=True)
        programs = home / ".local" / "bin"
        programs.mkdir(parents=True)
        for name, text in {
            "gh": GH,
            "ragon-admin": ADMIN,
            "owner-notify": NOTIFY,
            "date": DATE,
            "sleep": SLEEP,
        }.items():
            (programs / name).write_text(text, encoding="utf-8")
            (programs / name).chmod(0o755)

    def answers(
        self, conclusion: str, steps: list[dict], lines: list[str], annotations: tuple[str, ...] = ()
    ) -> None:
        job = {"databaseId": 7, "name": "acceptance", "conclusion": conclusion, "steps": steps}
        run = {"status": "completed", "conclusion": conclusion, "jobs": [job]}
        (self.state / "run.json").write_text(json.dumps(run), encoding="utf-8")
        log = "".join(f"acceptance\tstep\t2027-01-01T13:20:00.0000000Z {line}\n" for line in lines)
        (self.state / "log.txt").write_text(log, encoding="utf-8")
        notes = [{"annotation_level": "failure", "message": message} for message in annotations]
        (self.state / "annotations.json").write_text(json.dumps(notes), encoding="utf-8")

    def check(self, *options: str, weekday: str = MONDAY) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["bash", str(SCRIPT), *options],
            capture_output=True,
            text=True,
            timeout=60,
            env={
                **os.environ,
                "HOME": str(self.home),
                "STAND_IN_STATE": str(self.state),
                "STAND_IN_WEEKDAY": weekday,
            },
        )

    def said(self, name: str) -> str:
        path = self.state / name
        return path.read_text(encoding="utf-8") if path.exists() else ""


@pytest.fixture
def github(tmp_path: Path) -> Github:
    if not shutil.which("bash") or not shutil.which("jq"):
        pytest.skip("the check needs bash, and the stand-in GitHub needs jq")
    return Github(tmp_path / "home")


def daily_options(github: Github) -> list[str]:
    """The options the printed user service gives to the script."""
    units = github.check("units").stdout
    return re.search(r"^ExecStart=\S+/run\.sh(.*)$", units, re.MULTILINE).group(1).split()


def test_a_direct_run_that_passes_is_green_and_tells_nobody(github: Github) -> None:
    github.answers("success", STEPS, [DIRECT, "ACCEPT RESULT pass"])
    done = github.check("--notify")
    assert done.returncode == 0, done.stdout + done.stderr
    assert "-f relay=false" in github.said("gh.txt")
    assert github.said("notified.txt") == ""


def test_a_failed_check_is_reported_with_its_line(github: Github) -> None:
    github.answers("failure", [*STEPS, FAILED_STEP], ["ACCEPT FAIL /v1/models answered 000"])
    done = github.check("--notify")
    assert done.returncode == 1
    assert "failed: run 42 failure: /v1/models answered 000" in github.said("notified.txt")
    assert "not started" not in done.stdout


@pytest.mark.xfail(strict=True, reason="bug #7185: a job GitHub never started reads as a failure")
@pytest.mark.parametrize(
    ("annotations", "reason"), [((UNPAID,), UNPAID), ((), "GitHub gave no reason")]
)
def test_a_job_github_never_started_is_named_with_githubs_reason(
    github: Github, annotations: tuple[str, ...], reason: str
) -> None:
    github.answers("failure", [], [], annotations)
    done = github.check("--notify")
    assert done.returncode == 3
    told = github.said("notified.txt")
    assert f"not started: {reason}" in told
    assert "failed:" not in told
    assert "see the log" not in done.stdout
    # There is no log to wait for.
    assert "--log" not in github.said("gh.txt")


@pytest.mark.xfail(strict=True, reason="bug #7185: the daily check never goes through the relay")
def test_the_daily_service_forces_the_relay_on_one_day_of_the_week(github: Github) -> None:
    options = daily_options(github)
    assert "--notify" in options
    github.answers("success", STEPS, [RELAYED, "ACCEPT RESULT pass"])
    forced = []
    for weekday in "1234567":
        (github.state / "gh.txt").unlink(missing_ok=True)
        assert github.check(*options, weekday=weekday).returncode == 0
        forced.append("-f relay=true" in github.said("gh.txt"))
    assert forced == [False] * 6 + [True]


@pytest.mark.xfail(strict=True, reason="bug #7187: a forced relay that was not used is green")
@pytest.mark.parametrize("lines", [[DIRECT], []])
def test_a_forced_relay_that_carried_nothing_is_red(github: Github, lines: list[str]) -> None:
    github.answers("success", STEPS, [*lines, "ACCEPT RESULT pass"])
    done = github.check("--notify", "--relay")
    assert done.returncode == 1
    assert "the relay was forced" in github.said("notified.txt")


def test_a_forced_relay_that_carried_the_traffic_is_green(github: Github) -> None:
    github.answers("success", STEPS, [RELAYED, "ACCEPT RESULT pass"])
    done = github.check("--notify", "--relay", weekday=SUNDAY)
    assert done.returncode == 0, done.stdout + done.stderr
    assert github.said("notified.txt") == ""


@pytest.mark.xfail(strict=True, reason="bug #7187: a step that ends without a FAIL line is unnamed")
def test_a_step_that_ends_without_a_fail_line_is_named(github: Github) -> None:
    github.answers("failure", [*STEPS, FAILED_STEP], ["ACCEPT PASS overlay name resolves"])
    assert github.check("--notify").returncode == 1
    assert "the step 'Checks against the node' failed" in github.said("notified.txt")
