"""Run the tracker check's actual workflow step against recorded PR event shapes."""

import json
import os
import subprocess
from pathlib import Path

import pytest
import yaml

WORKFLOW = Path(__file__).resolve().parents[1] / ".github" / "workflows" / "tracker-reference.yml"


def test_workflow_opt_in_and_pr_events() -> None:
    workflow = yaml.safe_load(WORKFLOW.read_text())
    assert workflow[True] == {
        "pull_request": {
            "branches": ["next/*"],
            "types": ["opened", "edited", "reopened", "synchronize"],
        }
    }
    assert workflow["permissions"] == {}
    job = workflow["jobs"]["tracker-reference"]
    assert job["if"] == "${{ vars.RAGON_TRACKER_PR_CHECK == 'true' }}"
    assert len(job["steps"]) == 1
    step = job["steps"][0]
    assert set(step) == {"name", "shell", "run"}
    assert "${{" not in step["run"]


@pytest.mark.parametrize(
    ("base", "body", "expected"),
    [
        ("next/0.9.11", None, 0),
        ("next/preview", None, 0),
        ("next/0.9.12", None, 1),
        ("next/0.9.12", "Fixes #17", 1),
        ("next/0.9.12", "Fixes another/ragon-tracker#17", 1),
        ("next/0.9.12", "Fixes other/dreamference/ragon-tracker#17", 1),
        ("next/0.9.12", "Fixes dreamference/ragon-tracker#17abc", 1),
        ("next/0.9.12", "Fixes dreamference/ragon-tracker#0", 1),
        ("next/0.9.12", "Fixes dreamference/ragon-tracker#17.", 0),
        ("next/0.9.12", "<!-- E.g. dreamference/ragon-tracker#17 -->", 1),
        ("next/0.9.12", "No issue:\nOther section", 1),
        ("next/0.9.12", "No issue: <!-- add reason -->", 1),
        ("next/0.9.12", "Summary\n\nNo issue: Correct a typo.", 0),
        ("next/0.10.0", "Routine update", 1),
        ("next/1.0.0", "Fixes dreamference/ragon-tracker#17", 0),
    ],
)
def test_release_pr_description(tmp_path: Path, base: str, body: str | None, expected: int) -> None:
    workflow = yaml.safe_load(WORKFLOW.read_text())
    step = workflow["jobs"]["tracker-reference"]["steps"][0]["run"]
    event = tmp_path / "event.json"
    event.write_text(json.dumps({"pull_request": {"base": {"ref": base}, "body": body}}))

    result = subprocess.run(
        ["bash", "-e", "-c", step],
        env={**os.environ, "GITHUB_EVENT_PATH": str(event)},
        cwd=tmp_path,
        capture_output=True,
        text=True,
        timeout=10,
        check=False,
    )

    assert result.returncode == expected, result.stdout + result.stderr
    if expected:
        assert result.stdout.startswith("::error::Add dreamference/ragon-tracker#N")
