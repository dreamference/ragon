"""The Mac node's job and service-stop drills block the release (build-clients.yml): read, never run.

Bugs #3284 and #3258: both run on GitHub's hosted Mac, each named, `server job` through the made
ragon, and a drill that did not run fails the step.
"""

from __future__ import annotations

from pathlib import Path
from typing import Final

import yaml

ROOT: Final[Path] = Path(__file__).resolve().parents[1]
BUILD_CLIENTS: Final[Path] = ROOT / ".github" / "workflows" / "build-clients.yml"
DRILLS: Final[Path] = ROOT / "ragon-rs" / "supervisor" / "tests" / "drills.rs"
JOB_DRILL: Final[str] = "server_job_submits_runs_reads_and_cancels_on_a_mac"
STOP_DRILL: Final[str] = "server_stop_unloads_an_installed_launchd_service"


def step() -> dict:
    jobs = yaml.safe_load(BUILD_CLIENTS.read_text(encoding="utf-8"))["jobs"]
    found = [
        s
        for s in jobs["build"]["steps"]
        if s.get("name") == "Mac node job commands and service stop"
    ]
    assert len(found) == 1, "build-clients.yml has no step for the Mac node drills"
    return found[0]


def test_the_step_runs_on_githubs_mac_and_cannot_be_allowed_to_fail():
    assert (
        step()["if"]
        == "${{ !cancelled() && runner.os == 'macOS' && runner.environment == 'github-hosted' }}"
    )
    assert "continue-on-error" not in step()


def test_server_job_goes_through_the_made_ragon():
    run = step()["run"]
    assert 'export RAGON_JOB_TEST_LAUNCHER="$RAGON_BIN/ragon" RAGON_RELEASE_GATE=1' in run
    assert f"run_drill {JOB_DRILL} -- --exact ||" in run
    source = DRILLS.read_text(encoding="utf-8")
    body = source.split(f"fn {JOB_DRILL}()", 1)[1].split("\n}\n", 1)[0]
    assert "RAGON_RELEASE_GATE" in body, (
        "the drill must not fall back to the supervisor under the gate"
    )


def test_the_installed_service_is_stopped_and_a_drill_that_did_not_run_fails():
    run = step()["run"]
    assert f"run_drill {STOP_DRILL} -- --exact --ignored ||" in run
    assert "set -uo pipefail" in run
    assert r"grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;'" in run
    assert 'exit "$code"' in run
