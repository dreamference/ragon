"""Exercise the release workflow's check scheduling with offline step results."""

import os
import subprocess
from pathlib import Path

import pytest
import yaml

WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/release-check-suites.yml"
START = "The candidate's node on this machine"
READY = "Every switch and tool, before the first suite"
SUITES = "Env-gated suites, switched on"
ADMIN = "Check packaged Admin entry on the disposable primaries"
PAGE = "Ask in the candidate's web page on the real engine"
STOP = "Stop the candidate's node"
CHECKS = [SUITES, ADMIN, PAGE]


def check_run(tmp_path, failed_step, admin_failure):
    jobs = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]
    steps = jobs["suites"]["steps"]

    def admin(step):
        script = tmp_path / ".github/scripts/release_check_machine.sh"
        script.parent.mkdir(parents=True)
        script.write_text(
            'echo "$2"\n[[ "$2" != "$ADMIN_FAILURE" ]] || exit 10\n', encoding="utf-8"
        )
        result = subprocess.run(
            ["bash", "-e", "-c", step["run"]],
            cwd=tmp_path,
            env={**os.environ, "RAGON_GATE_VERSION": "9.9.9", "ADMIN_FAILURE": admin_failure},
            text=True,
            capture_output=True,
            check=False,
        )
        assert [line for line in result.stdout.splitlines() if "ADMIN_CASE" not in line] == [
            "restart",
            "cli",
            "company",
            "local",
        ]
        return result.returncode == 0

    outcomes = {}
    visited = []
    failed = False
    cancelled = False
    for step in steps:
        name = step.get("name")
        if name == SUITES:
            cancelled = cancelled or failed_step == "cancelled"
        condition = step.get("if", "success()").removeprefix("${{ ").removesuffix(" }}")
        if condition == "success()":
            enabled = not (failed or cancelled)
        elif condition == "always()":
            enabled = True
        else:
            assert condition == "!cancelled() && steps.ready.outcome == 'success'"
            enabled = not cancelled and outcomes.get("ready") == "success"
        if not enabled:
            continue
        visited.append(name)
        passed = admin(step) if name == ADMIN else name != failed_step
        outcomes[step.get("id")] = "success" if passed else "failure"
        failed |= not passed and not step.get("continue-on-error", False)
    return [step for step in visited if step in [*CHECKS, STOP]], failed


def test_a_red_suite_still_runs_admin_and_page(tmp_path):
    assert check_run(tmp_path, SUITES, "") == ([*CHECKS, STOP], True)


@pytest.mark.parametrize(
    ("failed_step", "admin_failure", "expected_steps", "failed"),
    [
        ("", "", [*CHECKS, STOP], False),
        ("", "restart", [*CHECKS, STOP], True),
        (START, "", [STOP], True),
        (READY, "", [STOP], True),
        ("cancelled", "", [STOP], False),
    ],
)
def test_release_checks_keep_cleanup_and_the_job_result(
    tmp_path, failed_step, admin_failure, expected_steps, failed
):
    assert check_run(tmp_path, failed_step, admin_failure) == (expected_steps, failed)
