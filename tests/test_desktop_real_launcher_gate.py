"""The two real-launcher desktop tests must run, not skip, in every desktop CI job.

nodes.discovery.real.test.ts and admin/accessLive.test.ts find the launcher through RAGON_BIN and
fail (instead of skipping) only under RAGON_RELEASE_GATE=1. A job that runs `npm test` without both
variables skips them silently.
"""

import re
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


def _test_line(script: str) -> int | None:
    """Index of the line that runs `npm test` itself (not typecheck, ci or package), else None."""
    for i, line in enumerate(script.splitlines()):
        if re.match(r"^\s*npm test(\s|$)", line):
            return i
    return None


def _step(workflow: str, job: str | None, name: str) -> dict:
    jobs = yaml.safe_load((WORKFLOWS / workflow).read_text())["jobs"]
    found = [
        step
        for key, body in jobs.items()
        if job is None or key == job
        for step in body.get("steps", [])
        if step.get("name") == name and _test_line(step.get("run", "")) is not None
    ]
    assert found, (workflow, name)
    return found[0]


def test_every_desktop_npm_test_step_sets_the_launcher_and_the_gate():
    for workflow, job, name, in_script in STEPS:
        step = _step(workflow, job, name)
        if in_script:
            lines = step["run"].splitlines()
            at = _test_line(step["run"])
            before = "\n".join(lines[:at])
            assert "RAGON_RELEASE_GATE=1" in before, (workflow, name)
            assert "RAGON_BIN=" in before, (workflow, name)
        else:
            env = step.get("env", {})
            assert str(env.get("RAGON_RELEASE_GATE")) == "1", (workflow, name)
            assert "resources/ragon" in env.get("RAGON_BIN", ""), (workflow, name)


def test_the_desktop_job_runs_first_account_and_sign_out_against_a_real_node():
    """account-gate.real.test.ts skips without its Python, so the job must hand it one."""
    steps = yaml.safe_load((WORKFLOWS / "release-build.yml").read_text())["jobs"]["desktop"][
        "steps"
    ]
    at = [i for i, s in enumerate(steps) if "src/account-gate.real.test.ts" in s.get("run", "")]
    assert len(at) == 1
    run = steps[at[0]]["run"]
    before, invocation = run.split("npx vitest run src/account-gate.real.test.ts")
    assert 'python_bin="$(command -v python)" ||' in before
    assert 'ragon_bin="$PWD/resources/ragon"' in before
    assert 'test -x "$ragon_bin" ||' in before
    assert 'RAGON_REAL_GATE_PYTHON="$python_bin" RAGON_REAL_BIN="$ragon_bin"' in before
    assert not invocation.strip()
    assert any(
        "python -m pip install --no-deps -e ." in s.get("run", "").splitlines()
        for s in steps[: at[0]]
    )


def test_the_work_window_step_runs_the_admin_runner_tests_against_python():
    """AccountsRunner.test.tsx and signin/answers.test.tsx must run and fail without Python."""
    steps = yaml.safe_load((WORKFLOWS / "release-build.yml").read_text())["jobs"]["desktop"][
        "steps"
    ]
    at = next(i for i, s in enumerate(steps) if s.get("name") == "Work window frontend")
    assert str(steps[at].get("env", {}).get("RAGON_REQUIRE_REAL")) == "1"
    before = [s for s in steps[:at] if "python -m pip install --no-deps -e ." in s.get("run", "")]
    assert before
    assert "python -m pip install 'argon2-cffi>=23.1.0' 'cryptography>=42.0'" in before[-1]["run"]


def test_the_desktop_job_runs_the_app_session_against_the_real_launcher():
    """app-session.real.test.ts skips without a launcher, so the job must require one (#1264)."""
    steps = yaml.safe_load((WORKFLOWS / "release-build.yml").read_text())["jobs"]["desktop"][
        "steps"
    ]
    lines = [
        line
        for step in steps
        for line in step.get("run", "").splitlines()
        if "npx vitest run" in line and "src/app-session.real.test.ts" in line
    ]
    assert len(lines) == 1
    assert lines[0].split()[0] == "RAGON_REQUIRE_REAL=1"
