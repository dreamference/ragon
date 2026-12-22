"""Audit rows 47 and 114: Release runs the packaged desktop app against the real ragon.

The stand-in specs (desktop/electron/e2e/stand-in.ts) answer any unknown JSON-RPC method with an empty
list and ignore unknown flags. The workflow must run the `real-*.e2e.ts` specs on what `npm run make`
built, with the sandbox profile and a display, and fail when they do not run in full.
"""

import re
import subprocess
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
E2E = ROOT / "desktop" / "electron" / "e2e"
STEP = "Packaged app against the real ragon"


def desktop_steps() -> list[dict]:
    jobs = yaml.safe_load((ROOT / ".github" / "workflows" / "release-build.yml").read_text())[
        "jobs"
    ]
    return jobs["desktop"]["steps"]


def names(steps: list[dict]) -> list[str]:
    return [step.get("name", "") for step in steps]


def test_the_packaged_app_runs_after_make_and_before_the_deb_check():
    order = names(desktop_steps())
    assert STEP in order
    assert (
        order.index("Build the app")
        < order.index(STEP)
        < order.index("ragon-app answers after an install")
    )


def test_the_step_runs_the_real_spec_on_the_made_package_under_the_sandbox_profile_and_demands_every_spec():
    step = next(s for s in desktop_steps() if s.get("name") == STEP)
    script = step["run"]
    assert step["working-directory"] == "desktop/electron"
    assert (
        r"RAGON_REAL_E2E=1 xvfb-run -a npx playwright test -c e2e/playwright.config.ts 'real-.*\.e2e\.ts$'"
        in script
    )
    # The package's own sandbox profile is installed, and the app is not run with --no-sandbox.
    assert "install-sandbox-profile.sh" in script and "--no-sandbox" not in script
    # The bundled ragon is the one the build made (resources/ragon), checked before the specs start.
    assert "resources/ragon" in script
    # The command review spec has its own opt-in (RAGON_REVIEW_E2E_APP), which this step does not set.
    assert "RAGON_REVIEW_E2E_APP" not in script and "RAGON_REVIEW_E2E_APP" not in step.get(
        "env", {}
    )
    # Every spec of every real-*.e2e.ts file must pass, counted from the files; a skip is a failure.
    # real-command-review.e2e.ts has its own opt-in and is not part of the count.
    count = re.search(r"^\s*(expected=.*)$", script, re.M)
    assert count, script
    counted = subprocess.run(
        ["bash", "-c", f'{count[1]}; echo "$expected"'],
        cwd=E2E.parent,
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    specs = [s for s in E2E.glob("real-*.e2e.ts") if s.name != "real-command-review.e2e.ts"]
    assert E2E / "real-work-stop-revert.e2e.ts" in specs
    assert int(counted) == sum(
        len(re.findall(r"^\s*test\(", spec.read_text(), re.M)) for spec in specs
    )
    # The guard is a command, not the words of an echo: a grep that fails the step on a skip or a failure.
    assert re.search(
        r"^\s*if grep -Eq '\^ \+\[0-9\]\+ \(skipped\|failed\)' e2e-real\.log; then .*exit 1",
        script,
        re.M,
    ), script
    assert re.search(
        r'^\s*grep -Eq "\^ \+\$expected passed\(\[\[:space:\]\]\|\$\)" e2e-real\.log \|\| .*exit 1',
        script,
        re.M,
    ), script


def test_the_stand_in_run_leaves_the_packaged_app_specs_to_their_own_step():
    # Otherwise the earlier "Electron e2e specs" step reports them skipped and its skip guard fails the job.
    config = (E2E / "playwright.config.ts").read_text()
    assert re.search(
        r'testIgnore:\s*\[\s*\.\.\.\(process\.env\.RAGON_REAL_E2E === "1" \? \[\] : '
        r"\[/real-\(\?!command-review\\\.\)\.\*\\\.e2e\\\.ts\$/\]",
        config,
    )
    step = next(s for s in desktop_steps() if s.get("name") == "Electron e2e specs")
    assert "RAGON_REAL_E2E" not in step.get("env", {}) and "RAGON_REAL_E2E" not in step["run"]


def test_the_fuse_spec_names_every_fuse_forge_flips():
    flipped = set(
        re.findall(
            r"\[FuseV1Options\.(\w+)\]",
            (ROOT / "desktop" / "electron" / "forge.config.js").read_text(),
        )
    )
    spec = (E2E / "real-app.e2e.ts").read_text()
    assert flipped and all(f'{name}: state("{name}")' in spec for name in flipped), flipped
