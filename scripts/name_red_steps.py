"""Names a job's red steps in the GitHub run summary.

A step with `continue-on-error` leaves its job and the run green when it fails. The last step of a
non-blocking job runs this with the job's `steps` context (STEPS, JSON) and its status (JOB_STATUS):
each failed step gets a line in the summary and a warning on the run. It fails only when it cannot
read them, never because a step was red.
"""

from __future__ import annotations

import json
import os
import sys
from pathlib import Path
from typing import Final

FAILED: Final[str] = "failure"
PASSED: Final[str] = "success"


def red_steps(steps: dict[str, dict[str, object]]) -> list[str]:
    """The ids of the steps that failed; `outcome` is the result before `continue-on-error`."""
    return [name for name, step in steps.items() if step.get("outcome") == FAILED]


def report(steps: dict[str, dict[str, object]], job: str, status: str) -> tuple[str, list[str]]:
    """The summary text of one job, and one warning per finding."""
    red = red_steps(steps)
    findings = [f"{job}: step {name} is red" for name in red]
    # A step without an id is not in the context: only the job's own status shows that it failed.
    if status != PASSED:
        findings.append(
            f"{job}: the job ended as {status or 'unknown'}, steps after that did not run"
        )
    if not findings:
        return f"### {job}: no red step\n", []
    return f"### {job}: red\n" + "".join(f"- {line}\n" for line in findings), findings


def main() -> int:
    """Appends the job's lines to GITHUB_STEP_SUMMARY and prints the warnings."""
    steps = json.loads(os.environ["STEPS"])
    text, warnings = report(steps, os.environ["GITHUB_JOB"], os.environ.get("JOB_STATUS", ""))
    with Path(os.environ["GITHUB_STEP_SUMMARY"]).open("a", encoding="utf-8") as handle:
        handle.write(text)
    for line in warnings:
        sys.stdout.write(f"::warning::{line}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
