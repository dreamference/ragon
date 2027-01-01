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
NO_RUNNER = "The job was not acquired by Runner of type hosted even after multiple attempts"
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
# The one line the check step prints after a transfer it saw go through the relay; the stand-in
# GitHub puts the label of the dispatched run in the place of LABEL.
PROOF = "ACCEPT PASS relay carried the check of LABEL"
PASSED = "ACCEPT RESULT pass"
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
    if [ "$log" = 1 ]; then
      if [ -e "$state/early-log.txt" ]; then mv "$state/early-log.txt" "$state/now.txt"; else cp "$state/log.txt" "$state/now.txt"; fi
      sed "s/LABEL/$(cat "$state/label")/" "$state/now.txt"
    else
      jq -r "$filter" "$state/run.json"
    fi ;;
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
        self,
        conclusion: str,
        steps: list[dict],
        lines: list[str],
        annotations: tuple[str, ...] = (),
        *,
        jobs: bool = True,
        early: list[str] | None = None,
    ) -> None:
        job = {"databaseId": 7, "name": "acceptance", "conclusion": conclusion, "steps": steps}
        run = {"status": "completed", "conclusion": conclusion, "jobs": [job] if jobs else []}
        (self.state / "run.json").write_text(json.dumps(run), encoding="utf-8")
        for name, batch in {"log.txt": lines, "early-log.txt": early}.items():
            if batch is None:
                continue
            stamp = "acceptance\tstep\t2027-01-01T13:20:00.0000000Z"
            log = "".join(f"{stamp} {line}\n" for line in batch)
            (self.state / name).write_text(log, encoding="utf-8")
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
    github.answers("success", STEPS, [DIRECT, PASSED])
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


@pytest.mark.parametrize("reason", [UNPAID, NO_RUNNER])
def test_a_job_github_never_started_is_named_with_githubs_reason(
    github: Github, reason: str
) -> None:
    github.answers("failure", [], [], (reason,))
    done = github.check("--notify")
    assert done.returncode == 3
    told = github.said("notified.txt")
    assert f"not started: {reason}" in told
    assert "failed:" not in told
    assert "see the log" not in done.stdout


@pytest.mark.xfail(strict=True, reason="bug #7185: no steps alone counts as never started")
@pytest.mark.parametrize(
    ("conclusion", "jobs", "annotations"),
    [
        ("failure", True, ()),
        ("failure", True, ("The runner has received a shutdown signal.",)),
        ("failure", False, (UNPAID,)),
        ("cancelled", True, ("The run was canceled.",)),
        ("cancelled", True, (UNPAID,)),
        ("skipped", True, ()),
        ("", False, ()),
    ],
)
def test_a_run_without_githubs_own_note_is_not_called_never_started(
    github: Github, conclusion: str, jobs: bool, annotations: tuple[str, ...]
) -> None:
    github.answers(conclusion, [], [], annotations, jobs=jobs)
    done = github.check("--notify")
    assert done.returncode == 1, done.stdout
    assert f"failed: run 42 {conclusion or 'unknown'}:" in github.said("notified.txt")
    assert "not started" not in done.stdout


@pytest.mark.xfail(strict=True, reason="bug #7185: the log is not looked at")
@pytest.mark.parametrize("jobs", [True, False])
def test_what_the_log_says_comes_before_what_the_jobs_lack(github: Github, jobs: bool) -> None:
    lines = ["ACCEPT FAIL /v1/models answered 000"]
    github.answers("failure", [], lines, (UNPAID,), jobs=jobs)
    done = github.check("--notify")
    assert done.returncode == 1, done.stdout
    assert "failed: run 42 failure: /v1/models answered 000" in github.said("notified.txt")


def test_the_daily_service_forces_the_relay_on_one_day_of_the_week(github: Github) -> None:
    options = daily_options(github)
    assert "--notify" in options
    github.answers("success", STEPS, [RELAYED, PROOF, PASSED])
    forced = []
    for weekday in "1234567":
        (github.state / "gh.txt").unlink(missing_ok=True)
        assert github.check(*options, weekday=weekday).returncode == 0
        forced.append("-f relay=true" in github.said("gh.txt"))
    assert forced == [False] * 6 + [True]


@pytest.mark.parametrize("lines", [[DIRECT], []])
def test_a_forced_relay_that_carried_nothing_is_red(github: Github, lines: list[str]) -> None:
    github.answers("success", STEPS, [*lines, PASSED])
    done = github.check("--notify", "--relay")
    assert done.returncode == 1
    assert "the relay was forced" in github.said("notified.txt")


def test_a_forced_relay_that_carried_the_traffic_is_green(github: Github) -> None:
    github.answers("success", STEPS, [RELAYED, PROOF, PASSED])
    done = github.check("--notify", "--relay", weekday=SUNDAY)
    assert done.returncode == 0, done.stdout + done.stderr
    assert github.said("notified.txt") == ""


@pytest.mark.xfail(strict=True, reason="bug #7187: any line that says relayed yes counts")
@pytest.mark.parametrize(
    "lines",
    [
        [RELAYED, DIRECT, PASSED],
        [RELAYED, PASSED],
        [RELAYED, PROOF.replace("LABEL", "20261231T132000Z-1"), PASSED],
        [RELAYED, f"{PROOF}, not", PASSED],
        [RELAYED, PROOF.replace("PASS", "INFO"), PASSED],
        [RELAYED, PROOF],
        [RELAYED, PROOF, "ACCEPT RESULT fail (1)"],
    ],
)
def test_a_forced_relay_needs_the_proof_of_its_own_transfer(
    github: Github, lines: list[str]
) -> None:
    github.answers("success", STEPS, lines)
    done = github.check("--notify", "--relay")
    assert done.returncode == 1, done.stdout
    assert "the relay was forced" in github.said("notified.txt")


@pytest.mark.xfail(strict=True, reason="bug #7187: the first lines of the log end the wait for it")
def test_a_log_that_is_not_complete_yet_is_asked_for_again(github: Github) -> None:
    github.answers("success", STEPS, [RELAYED, PROOF, PASSED], early=[RELAYED])
    done = github.check("--notify", "--relay")
    assert done.returncode == 0, done.stdout + done.stderr
    assert PASSED in done.stdout


def test_a_step_that_ends_without_a_fail_line_is_named(github: Github) -> None:
    github.answers("failure", [*STEPS, FAILED_STEP], ["ACCEPT PASS overlay name resolves"])
    assert github.check("--notify").returncode == 1
    assert "the step 'Checks against the node' failed" in github.said("notified.txt")
