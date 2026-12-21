"""The two real-launcher desktop tests must run, not skip, in every desktop CI job.

nodes.discovery.real.test.ts and admin/accessLive.test.ts find the launcher through RAGON_BIN and
fail (instead of skipping) only under RAGON_RELEASE_GATE=1. A job that runs `npm test` without both
variables skips them silently.
"""

from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = ROOT / ".github" / "workflows"

# (workflow, job, step, script-level export instead of step env)
STEPS = [
    ("release-build.yml", "desktop", "Work window frontend", False),
    ("release-build.yml", "desktop", "Build the app", False),
    ("windows.yml", None, "Work window frontend", False),
    ("windows.yml", None, "Main process unit tests", False),
    ("mac-preview.yml", None, "Work window frontend", True),
    ("mac-preview.yml", None, "Build the app", True),
]


def _step(workflow: str, job: str | None, name: str) -> dict:
    jobs = yaml.safe_load((WORKFLOWS / workflow).read_text())["jobs"]
    found = [
        step
        for key, body in jobs.items()
        if job is None or key == job
        for step in body.get("steps", [])
        if step.get("name") == name and "npm" in step.get("run", "")
    ]
    assert found, (workflow, name)
    return found[0]


def test_every_desktop_npm_test_step_sets_the_launcher_and_the_gate():
    for workflow, job, name, in_script in STEPS:
        step = _step(workflow, job, name)
        if in_script:
            assert "RAGON_RELEASE_GATE=1" in step["run"], (workflow, name)
            assert "RAGON_BIN=" in step["run"], (workflow, name)
        else:
            env = step.get("env", {})
            assert str(env.get("RAGON_RELEASE_GATE")) == "1", (workflow, name)
            assert "resources/ragon" in env.get("RAGON_BIN", ""), (workflow, name)
