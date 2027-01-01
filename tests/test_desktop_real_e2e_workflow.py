"""Audit rows 47 and 114: Release runs the packaged desktop app against the real ragon.

The stand-in specs (desktop/electron/e2e/stand-in.ts) answer any unknown JSON-RPC method with an empty
list and ignore unknown flags. The workflow must run the `real-*.e2e.ts` specs on what `npm run make`
built, with the sandbox profile and a display, and fail when they do not run in full.
"""

import json
import os
import re
import ssl
import subprocess
import sys
import urllib.request
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
E2E = ROOT / "desktop" / "electron" / "e2e"
STEP = "Packaged app against the real ragon"
APPROVAL_STEP = "Packaged command approval gate (shellApprovalDeny)"
REVIEW_STEP = "Packaged command review settings (desktop_review_settings)"
MCP_STEP = "Packaged MCP server sign-in (desktop_mcp_signin)"


def desktop_steps() -> list[dict]:
    jobs = yaml.safe_load(
        (ROOT / ".github" / "workflows" / "release-build.yml").read_text(encoding="utf-8")
    )["jobs"]
    return jobs["desktop"]["steps"]


def names(steps: list[dict]) -> list[str]:
    return [step.get("name", "") for step in steps]


def test_the_packaged_app_runs_after_make_and_before_the_deb_check():
    order = names(desktop_steps())
    assert STEP in order
    assert (
        order.index("Build the app")
        < order.index(STEP)
        < order.index(APPROVAL_STEP)
        < order.index("ragon-app answers after an install")
    )


def test_the_step_runs_the_real_spec_on_the_made_package_under_the_sandbox_profile_and_demands_every_spec():
    step = next(s for s in desktop_steps() if s.get("name") == STEP)
    script = step["run"]
    assert step["working-directory"] == "desktop/electron"
    assert (
        "RAGON_REAL_E2E=1 xvfb-run -a npx playwright test -c e2e/playwright.config.ts "
        r"'real-(?!gate-approval\.).*\.e2e\.ts$'"
    ) in script
    # The package's own sandbox profile is installed, and the app is not run with --no-sandbox.
    assert "install-sandbox-profile.sh" in script and "--no-sandbox" not in script
    # The bundled ragon is the one the build made (resources/ragon), checked before the specs start.
    assert "resources/ragon" in script
    # The command review spec has its own opt-in (RAGON_REVIEW_E2E_APP), which this step does not set.
    assert "RAGON_REVIEW_E2E_APP" not in script and "RAGON_REVIEW_E2E_APP" not in step.get(
        "env", {}
    )
    # Every spec of every real-*.e2e.ts file must pass, counted from the files; a skip is a failure.
    # The command review and real-node specs have their own opt-in and the approval specs their own step.
    count = re.search(r"^\s*(expected=.*)$", script, re.M)
    assert count, script
    counted = subprocess.run(
        ["bash", "-c", f'{count[1]}; echo "$expected"'],
        cwd=E2E.parent,
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    own_step = (
        "real-command-review.e2e.ts",
        "real-gate-approval.e2e.ts",
        "real-node.e2e.ts",
    )
    specs = [s for s in E2E.glob("real-*.e2e.ts") if s.name not in own_step]
    assert E2E / "real-work-stop-revert.e2e.ts" in specs
    assert int(counted) == sum(
        len(re.findall(r"^\s*test\(", spec.read_text(encoding="utf-8"), re.M)) for spec in specs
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
    config = (E2E / "playwright.config.ts").read_text(encoding="utf-8")
    step = next(s for s in desktop_steps() if s.get("name") == "Electron e2e specs")
    for variable, spec in (
        ('RAGON_REAL_E2E === "1"', r"real-(?!command-review\.|node\.).*"),
        ('RAGON_E2E_REAL_NODE === "1"', "real-node"),
        ("RAGON_E2E_DEB", "os-menu"),
    ):
        line = f"...(process.env.{variable} ? [] : [/{spec}\\.e2e\\.ts$/]),"
        assert line in config, spec
        name = variable.split()[0]
        assert name not in step.get("env", {}) and name not in step["run"]


def test_the_approval_gate_selects_its_packaged_spec_and_requires_every_case():
    step = next(s for s in desktop_steps() if s.get("name") == APPROVAL_STEP)
    script = step["run"]
    assert step["working-directory"] == "desktop/electron"
    assert step["shell"] == "bash -eo pipefail {0}"
    assert re.search(
        r"^RAGON_REAL_E2E=1 xvfb-run -a npx playwright test "
        r"-c e2e/playwright\.config\.ts real-gate-approval 2>&1 \| tee e2e-real-approval\.log$",
        script,
        re.M,
    )
    spec = (E2E / "real-gate-approval.e2e.ts").read_text(encoding="utf-8")
    expected = len(re.findall(r"^\s*test\(", spec, re.M))
    assert expected > 0
    assert re.search(
        rf"^grep -Eq '\^ \+{expected} passed' e2e-real-approval\.log \|\| .*exit 1",
        script,
        re.M,
    )
    assert re.search(
        r"^if grep -Eq '\^ \+\[0-9\]\+ \(skipped\|failed\)' e2e-real-approval\.log; then .*exit 1",
        script,
        re.M,
    )


def test_the_command_review_step_runs_its_packaged_spec_and_requires_both_switch_states():
    steps = desktop_steps()
    order = names(steps)
    # After the step that installs the package's sandbox profile.
    assert order.index(STEP) < order.index(REVIEW_STEP)
    step = steps[order.index(REVIEW_STEP)]
    script = step["run"]
    assert "if" not in step and not step.get("continue-on-error")
    assert step["working-directory"] == "desktop/electron"
    assert step["shell"] == "bash -eo pipefail {0}"
    assert re.search(
        r'^RAGON_REVIEW_E2E_APP="\$app" xvfb-run -a npx playwright test '
        r"-c e2e/playwright\.config\.ts real-command-review 2>&1 \| tee e2e-real-review\.log$",
        script,
        re.M,
    )
    spec = (E2E / "real-command-review.e2e.ts").read_text(encoding="utf-8")
    assert "for (const enabled of [true, false])" in spec
    assert len(re.findall(r"^\s*test\(", spec, re.M)) == 1
    assert re.search(r"^grep -Eq '\^ \+2 passed' e2e-real-review\.log \|\| .*exit 1", script, re.M)
    assert re.search(
        r"^if grep -Eq '\^ \+\[0-9\]\+ \(skipped\|failed\)' e2e-real-review\.log; then .*exit 1",
        script,
        re.M,
    )


def test_the_mcp_sign_in_step_runs_its_packaged_spec_and_requires_every_case():
    steps = desktop_steps()
    order = names(steps)
    # After the step that installs the package's sandbox profile.
    assert order.index(STEP) < order.index(MCP_STEP)
    step = steps[order.index(MCP_STEP)]
    script = step["run"]
    assert "if" not in step and not step.get("continue-on-error")
    assert step["working-directory"] == "desktop/electron"
    assert step["shell"] == "bash -eo pipefail {0}"
    # The spec signs in with a browser of its own, which this step installs.
    assert script.index("npx playwright install --with-deps chromium") < script.index(
        "playwright test"
    )
    assert re.search(
        r'^RAGON_MCP_SIGNIN_E2E=1 RAGON_GATE_APP="\$app" xvfb-run -a npx playwright test '
        r"-c e2e/playwright\.config\.ts 2>&1 \| tee e2e-real-mcp\.log$",
        script,
        re.M,
    )
    config = (E2E / "playwright.config.ts").read_text(encoding="utf-8")
    assert r'testMatch: process.env.RAGON_MCP_SIGNIN_E2E === "1" ? /mcp-signin\.e2e\.ts$/' in config
    expected = len(
        re.findall(r"^\s*test\(", (E2E / "mcp-signin.e2e.ts").read_text(encoding="utf-8"), re.M)
    )
    assert expected > 0
    assert re.search(
        rf"^grep -Eq '\^ \+{expected} passed' e2e-real-mcp\.log \|\| .*exit 1", script, re.M
    )
    assert re.search(
        r"^if grep -Eq '\^ \+\[0-9\]\+ \(skipped\|failed\)' e2e-real-mcp\.log; then .*exit 1",
        script,
        re.M,
    )


def test_the_approval_spec_runs_only_in_its_own_packaged_step():
    # Keep the original packaged smoke cases and the approval cases on separate pass guards.
    step = next(s for s in desktop_steps() if s.get("name") == STEP)
    selector = re.search(r"playwright test -c e2e/playwright\.config\.ts '([^']+)'", step["run"])[1]
    spec = E2E / "real-gate-approval.e2e.ts"
    assert spec.is_file() and not re.search(selector, spec.name)
    assert re.search(selector, "real-app.e2e.ts")
    # Stand-in runs (RAGON_REAL_E2E unset) ignore it, so the skip guard of "Electron e2e specs" holds.
    config = (E2E / "playwright.config.ts").read_text(encoding="utf-8")
    ignored = re.search(r'RAGON_REAL_E2E === "1" \? \[\] : \[/(.+?)/\]', config)[1]
    assert re.search(ignored, spec.name) and re.search(ignored, "real-app.e2e.ts")
    assert re.search(
        r"^test\.skip\(process\.env\.RAGON_REAL_E2E !== \"1\"",
        spec.read_text(encoding="utf-8"),
        re.M,
    )
    # Both new tracked files added by #292 carry explicit @dreamference/desktop CODEOWNERS lines.
    codeowners = (ROOT / ".github" / "apps" / "CODEOWNERS").read_text(encoding="utf-8")
    assert re.search(
        r"^/desktop/electron/e2e/real-gate-approval\.e2e\.ts\s+@dreamference/desktop\s*$",
        codeowners,
        re.M,
    )
    assert re.search(
        r"^/desktop/electron/src/real-stub\.test\.ts\s+@dreamference/desktop\s*$",
        codeowners,
        re.M,
    )


def test_the_fuse_spec_names_every_fuse_forge_flips():
    flipped = set(
        re.findall(
            r"\[FuseV1Options\.(\w+)\]",
            (ROOT / "desktop" / "electron" / "forge.config.js").read_text(encoding="utf-8"),
        )
    )
    spec = (E2E / "real-app.e2e.ts").read_text(encoding="utf-8")
    assert flipped and all(f'{name}: state("{name}")' in spec for name in flipped), flipped


def test_no_real_node_case_is_parked_so_the_real_node_run_skips_nothing():
    spec = (E2E / "real-node.e2e.ts").read_text(encoding="utf-8")
    # A parked case names itself; the file's own opt-in guards pass a condition instead.
    assert not re.findall(r"""^\s*test\.(?:fixme|skip)\(\s*["'`].*$""", spec, re.M)
    assert len(re.findall(r"^\s*test\(", spec, re.M)) == 3


@pytest.mark.skipif(sys.platform != "linux", reason="the scratch HOME isolates Linux only")
def test_the_real_node_gate_is_reached_over_https_as_a_node_with_accounts_is(tmp_path):
    # The shipped launcher signs in to a node with accounts over HTTPS only.
    env = {**os.environ, "HOME": str(tmp_path), "PYTHONPATH": str(ROOT)}
    gate = subprocess.Popen(
        [sys.executable, str(E2E / "real" / "gate.py"), str(tmp_path)],
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )
    try:
        port = json.loads(gate.stdout.readline())["port"]
        [ca] = tmp_path.rglob("ca.pem")
        opener = urllib.request.build_opener(
            urllib.request.ProxyHandler({}),
            urllib.request.HTTPSHandler(context=ssl.create_default_context(cafile=str(ca))),
        )
        with opener.open(f"https://127.0.0.1:{port}/ragon/v1/info", timeout=30) as answer:
            assert json.load(answer)["accounts"] is True
    finally:
        gate.stdin.close()
        gate.kill()
        gate.wait(timeout=30)


def release_jobs() -> dict:
    workflow = ROOT / ".github" / "workflows" / "release-build.yml"
    return yaml.safe_load(workflow.read_text(encoding="utf-8"))["jobs"]


def spec_cases(name: str) -> int:
    return len(re.findall(r"^\s*test\(", (E2E / name).read_text(encoding="utf-8"), re.M))


def test_no_release_build_requires_the_candidate_model_runner():
    # Tracker #6896: no runner with the candidate model is registered, so a job that needs one fails
    # every release build. runs/6896.sh is the proof with the model.
    assert "RAGON_CANDIDATE_MODEL" not in json.dumps(release_jobs())


def test_the_mac_release_job_runs_the_approval_spec_in_a_step_of_its_own():
    steps = release_jobs()["desktop-stop-revert-mac"]["steps"]
    (step,) = [s for s in steps if "real-gate-approval" in s.get("run", "")]
    script = step["run"]
    assert "real-work-stop-revert" not in script
    assert re.search(r"RAGON_GATE_APP=\S+ npm run e2e -- \S+ real-gate-approval\.e2e\.ts ", script)
    passed = int(re.search(r"^grep -Eq '\^ \+(\d+) passed", script, re.M)[1])
    assert passed == spec_cases("real-gate-approval.e2e.ts") == 3
    guard = re.search(r"^if grep -Eq '\^ \+\[0-9\]\+ \(([^)]*)\)' approvals\.log; then exit 1; fi$", script, re.M)
    assert set(guard[1].split("|")) == {"skipped", "failed", "flaky", "did not run"}


@pytest.mark.parametrize("script", ["1311.sh", "1321.sh"])
def test_the_stop_and_revert_receipts_find_their_release_steps(script):
    # These run scripts look the release steps up by job and name, in the source and in the hosted run.
    checks = re.findall(
        r"release-build\.yml#(desktop-stop-revert-\w+)#([^|]+)\|([^\"]+)",
        (ROOT / "runs" / script).read_text(encoding="utf-8"),
    )
    assert checks
    jobs = release_jobs()
    for job, name, literal in checks:
        runs = [s["run"] for s in jobs[job]["steps"] if s.get("name") == name]
        assert len(runs) == 1, f"{job} has no step {name!r}"
        assert literal in runs[0], (job, name, literal)


def test_the_approval_spec_gives_its_scratch_home_the_windows_sandbox():
    # Without it every command of the spec runs with no sandbox on Windows and Read only blocks nothing.
    spec = (E2E / "real-gate-approval.e2e.ts").read_text(encoding="utf-8")
    launches = [rest.split("return app;")[0] for rest in spec.split("launchOverCdp(")[1:]]
    assert len(launches) == 1
    assert "withWindowsSandbox(home);" in launches[0]


def test_the_windows_release_job_leaves_the_approval_spec_to_its_run_script():
    # It has not passed on Windows yet. Its scratch home now gets the PC's sandbox setup
    # (e2e/windows-sandbox.ts), so a hosted runner needs `ragon sandbox setup --elevated` first.
    # Add both to the job after runs/6896.ps1 has passed.
    steps = release_jobs()["desktop-stop-revert-windows"]["steps"]
    assert not [s for s in steps if "gate-approval" in s.get("run", "")]
    script = (ROOT / "runs" / "6896.ps1").read_text(encoding="utf-8")
    passed = re.search(r"^ +Invoke-PackagedSpec 'real-gate-approval\\.e2e\\.ts\$' \S+ (\d+)$", script, re.M)
    assert int(passed[1]) == spec_cases("real-gate-approval.e2e.ts")
