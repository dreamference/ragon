"""unrun-tests.yml stays green when a step fails, so every job must name its red steps."""

from __future__ import annotations

import gzip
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
        ["bash", "-e", "-c", last["run"].replace("python3", Path(sys.executable).as_posix())],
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


@pytest.mark.parametrize("job", JOBS)
def test_every_job_runs_on_a_runner_github_has(job):
    """Every job runs on a runner GitHub has.

    A job whose runner a repository variable names is skipped while the variable is unset, and
    GitHub shows a skipped job as passed: the engine's device CTest was skipped in every run that
    way (tracker #1093). engine-chat.yml checks the record of the GB10 hand run instead.
    """
    assert "vars." not in str(JOBS[job].get("if", ""))
    assert "vars." not in str(JOBS[job]["runs-on"])


def test_every_package_install_refreshes_the_package_list_first():
    """The hosted image's list goes stale and names packages the mirror no longer has (404)."""
    for job in JOBS.values():
        for step in job["steps"]:
            before, found, _ = step.get("run", "").partition("apt-get install")
            assert not found or "apt-get update" in before, step["name"]


def test_a_named_launcher_makes_the_ragon_claude_sessions_required(tmp_path):
    """`ragon_run` names a run; its launcher goes to the later steps, where a skip is then red."""
    job = JOBS["claude-sessions"]
    steps = {step["id"]: step for step in job["steps"] if "id" in step}
    download, unpack = steps["launcher-download"], steps["launcher"]
    assert download["if"] == unpack["if"] == "inputs.ragon_run"
    assert download["with"]["run-id"] == "${{ inputs.ragon_run }}"
    assert job["permissions"] == {"contents": "read", "actions": "read"}
    folder = tmp_path / download["with"]["path"].removeprefix("${{ runner.temp }}/")
    folder.mkdir()
    launcher = gzip.compress(b"#!/bin/sh\necho the launcher\n")
    (folder / "ragon-aarch64-unknown-linux-gnu.gz").write_bytes(launcher)
    later = tmp_path / "env"
    done = subprocess.run(
        ["bash", "-e", "-c", unpack["run"]],
        env={**os.environ, "RUNNER_TEMP": str(tmp_path), "GITHUB_ENV": str(later)},
        capture_output=True,
        text=True,
        timeout=60,
        check=True,
    )
    assert done.stdout == "the launcher\n"
    given = f"RAGON_E2E_RAGON={tmp_path}/ragon\nRAGON_E2E_REQUIRE=1\n"
    assert later.read_text(encoding="utf-8") == given
    order = [step.get("id") for step in job["steps"]]
    assert order.index("launcher") < order.index("sessions") < order.index("ide-sessions")


def test_the_codex_suite_may_make_user_namespaces():
    """Ubuntu 24.04 blocks them, and its sandbox and Chromium tests need them (tracker #1142)."""
    steps = JOBS["built-ragon"]["steps"]
    suite = next(index for index, step in enumerate(steps) if step.get("id") == "a-cli-01")
    before = "\n".join(step.get("run", "") for step in steps[: suite + 1])
    assert "bash scripts/ci/userns_profiles.sh bwrap unshare" in before
    assert "sysctl -w" not in before
