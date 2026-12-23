"""unrun-tests.yml stays green when a step fails, so every job must name its red steps."""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parents[1]
JOBS = yaml.safe_load((ROOT / ".github/workflows/unrun-tests.yml").read_text(encoding="utf-8"))[
    "jobs"
]


def run_last_step(job: str, tmp_path: Path, steps: str, status: str) -> tuple[int, str, str]:
    """Runs the job's own last step as the runner does, with the contexts filled in."""
    last = JOBS[job]["steps"][-1]
    values = {"toJSON(steps)": steps, "job.status": status}
    env = {
        name: re.sub(r"\$\{\{ (.*?) \}\}", lambda match: values[match[1]], text)
        for name, text in last["env"].items()
    }
    summary = tmp_path / "summary.md"
    summary.write_text("earlier job\n", encoding="utf-8")
    done = subprocess.run(
        ["bash", "-e", "-c", last["run"].replace("python3", sys.executable)],
        cwd=ROOT,
        env={**os.environ, **env, "GITHUB_JOB": job, "GITHUB_STEP_SUMMARY": str(summary)},
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    return done.returncode, summary.read_text(encoding="utf-8"), done.stdout


@pytest.mark.parametrize("job", JOBS)
def test_a_red_step_behind_a_green_job_is_named(job, tmp_path):
    steps = json.dumps(
        {
            "a-cli-01": {"outputs": {}, "outcome": "failure", "conclusion": "success"},
            "b-desk-03": {"outputs": {}, "outcome": "success", "conclusion": "success"},
        }
    )
    code, summary, printed = run_last_step(job, tmp_path, steps, "success")
    assert code == 0
    assert summary == f"earlier job\n### {job}: red\n- {job}: step a-cli-01 is red\n"
    assert printed == f"::warning::{job}: step a-cli-01 is red\n"


def test_a_failed_step_without_an_id_shows_through_the_job_status(tmp_path):
    code, summary, printed = run_last_step("built-ragon", tmp_path, "{}", "failure")
    assert code == 0
    assert "the job ended as failure" in summary
    assert printed.startswith("::warning::built-ragon: ")


def test_a_green_job_warns_about_nothing(tmp_path):
    steps = json.dumps({"a-cli-01": {"outcome": "success"}, "b-node-04": {"outcome": "skipped"}})
    code, summary, printed = run_last_step("built-ragon", tmp_path, steps, "success")
    assert (code, printed) == (0, "")
    assert summary.endswith("### built-ragon: no red step\n")


@pytest.mark.parametrize("job", JOBS)
def test_every_forgiven_step_has_an_id_and_the_last_step_always_runs(job):
    steps = JOBS[job]["steps"]
    # GitHub's `steps` context holds only the steps with an id.
    forgiven = [step for step in steps if step.get("continue-on-error")]
    assert [step["name"] for step in forgiven if "id" not in step] == []
    assert steps[-1]["if"] == "always()"
    assert "continue-on-error" not in steps[-1]


def test_every_package_install_refreshes_the_package_list_first():
    """The hosted image's list goes stale and names packages the mirror no longer has (404)."""
    for job in JOBS.values():
        for step in job["steps"]:
            before, found, _ = step.get("run", "").partition("apt-get install")
            assert not found or "apt-get update" in before, step["name"]
