"""Offline checks for the dependency graph and the release callers' gates."""

import os
import subprocess
from pathlib import Path

import pytest
import yaml

WORKFLOWS = Path(__file__).resolve().parents[1] / ".github" / "workflows"


def jobs(workflow):
    return yaml.safe_load((WORKFLOWS / workflow).read_text(encoding="utf-8"))["jobs"]


def needs(job):
    value = job.get("needs", [])
    return [value] if isinstance(value, str) else value


def test_no_build_job_waits_for_the_tests():
    build = jobs("release-build.yml")

    def ancestors(name):
        direct = needs(build[name])
        return set(direct).union(*(ancestors(dep) for dep in direct))

    waiting = [name for name in build if name != "required-jobs" and "test" in ancestors(name)]
    assert not waiting, f"Jobs waiting for test: {waiting}"
    gate = build["required-jobs"]
    assert set(needs(gate)) == build.keys() - {"required-jobs"}
    assert gate["if"] == "${{ always() }}"


@pytest.mark.parametrize("conclusion", ["success", "failure", "skipped", "cancelled"])
@pytest.mark.parametrize(
    ("workflow", "destination"),
    [
        ("release-candidate.yml", "stage"),
        ("release.yml", "release"),
        ("release-dry-run.yml", "attest"),
    ],
)
def test_callers_require_a_green_test(conclusion, workflow, destination):
    caller = jobs(workflow)
    assert caller["build"]["uses"] == "./.github/workflows/release-build.yml"
    downstream = caller[destination]
    assert "build" in needs(downstream)
    if workflow == "release-candidate.yml":
        assert downstream.get("if", "${{ success() }}") == "${{ success() }}"
    else:
        assert "needs.build.result == 'success'" in downstream["if"]

    gate = jobs("release-build.yml")["required-jobs"]
    step = next(step for step in gate["steps"] if step.get("name") == "Require Python tests")
    assert step["env"] == {"TEST_RESULT": "${{ needs.test.result }}"}
    result = subprocess.run(
        ["bash", "-e", "-c", step["run"]],
        env={**os.environ, "TEST_RESULT": conclusion},
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == (0 if conclusion == "success" else 1)
    if conclusion != "success":
        assert conclusion in result.stdout
