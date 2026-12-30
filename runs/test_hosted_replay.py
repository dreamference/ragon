"""Check the hosted replay grader distinguishes a skipped step from a pass."""

import importlib.util
from pathlib import Path

import pytest

MODULE = Path(__file__).with_name("4972-hosted.py")
SPEC = importlib.util.spec_from_file_location("hosted_replay", MODULE)
assert SPEC and SPEC.loader
GRADER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(GRADER)


@pytest.mark.parametrize("workflow", list(GRADER.REQUIREMENTS))
def test_requires_matching_head_and_every_green_step(workflow: str) -> None:
    """Pass the exact receipts, then reject a missing execution and a different head."""
    head = "a" * 40
    run = {
        "head_sha": head,
        "path": f".github/workflows/{workflow}",
        "status": "completed",
        "conclusion": "success",
    }
    jobs = [
        {
            "name": name,
            "conclusion": "success",
            "steps": [{"name": step, "conclusion": "success"} for step in sorted(steps)],
        }
        for name, steps in GRADER.REQUIREMENTS[workflow].items()
    ]
    GRADER.grade(run, jobs, workflow, head)
    with pytest.raises(ValueError, match="different workflow or head"):
        GRADER.grade(run, jobs, workflow, "b" * 40)
    jobs[0]["steps"][0]["conclusion"] = "skipped"
    with pytest.raises(ValueError, match="missing successful steps"):
        GRADER.grade(run, jobs, workflow, head)
