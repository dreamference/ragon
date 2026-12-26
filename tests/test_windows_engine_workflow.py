"""The release's Windows node engine job: it packs the signed-off engine staged on the self-hosted box.

The workflow is read, never run: the staged files exist only on the Windows runner.
"""

from __future__ import annotations

import json
import re
from pathlib import Path

import pytest
import yaml

ROOT = Path(__file__).resolve().parent.parent
PIN = ROOT / ".github" / "release-engine-windows.json"
PACKAGER = ROOT / "scripts" / "package_windows_engine.ps1"
HEX64 = re.compile(r"^[0-9a-f]{64}$")
SIGNED_OFF_EXE = "9d0c9e5434b96bfae67c0de71e659a8ad06001d0103ead449f0bb260a0ae4a6e"


def job() -> dict:
    data = yaml.safe_load(
        (ROOT / ".github" / "workflows" / "windows.yml").read_text(encoding="utf-8")
    )
    return data["jobs"]["engine"]


def script() -> str:
    return next(s for s in job()["steps"] if s.get("name") == "Package the signed-off engine")[
        "run"
    ]


def step(uses: str, steps: list[dict] | None = None) -> dict:
    return next(s for s in (steps or job()["steps"]) if s.get("uses", "").startswith(uses))


def test_only_a_release_build_on_the_self_hosted_runner_packs_the_engine():
    condition = job()["if"]
    assert "inputs.version != ''" in condition
    assert "inputs.windows_x64_runner != 'github'" in condition
    assert "vars.WINDOWS_X64_RUNNER" in job()["runs-on"]


def test_the_engine_can_be_packed_on_another_self_hosted_box_while_x64_builds_on_github():
    condition = job()["if"]
    assert "inputs.windows_engine_runner != ''" in condition
    assert job()["runs-on"].startswith("${{ fromJSON(inputs.windows_engine_runner || ")
    for name in ("release.yml", "release-build.yml"):
        text = (Path(__file__).resolve().parents[1] / ".github" / "workflows" / name).read_text()
        assert "windows_engine_runner: ${{ inputs.windows_engine_runner }}" in text, name


def test_the_zip_is_named_as_install_ps1_and_node_update_expect():
    assert "ragon-engine-$($env:RAGON_VERSION)-windows-gfx1151.zip" in script()
    upload = step("actions/upload-artifact@")
    assert upload["uses"].startswith("actions/upload-artifact@")
    assert upload["with"]["if-no-files-found"] == "error"


def test_the_packager_runs_on_the_staged_files_alone_and_starts_the_exe():
    text = script()
    assert "./scripts/package_windows_engine.ps1 -BuildDir $in" in text
    assert "-RuntimeDirs @()" in text
    assert "-VerifyArgs '--help' -VerifyExit 2" in text
    checkout = step("actions/checkout@")["with"]["sparse-checkout"]
    assert "scripts/package_windows_engine.ps1" in checkout
    assert ".github/release-engine-windows.json" in checkout


def test_the_staged_files_and_the_zip_are_checked_against_the_pin():
    text = script()
    assert "which the pin does not name" in text
    assert "$want.Count" in text
    assert "ragon-engine-windows-gfx1151.sha256sums" in text


def test_the_pin_names_the_signed_off_exe_and_its_dll_closure():
    pin = json.loads(PIN.read_text(encoding="utf-8"))
    assert set(pin) == {"version", "engine_commit", "input_dir", "proven_zip_sha256", "files"}
    assert re.fullmatch(r"[0-9a-f]{40}", pin["engine_commit"])
    assert HEX64.match(pin["proven_zip_sha256"])
    files = pin["files"]
    assert files["ragon-serve.exe"] == SIGNED_OFF_EXE
    assert len([name for name in files if name.lower().endswith(".dll")]) == 15
    assert all(HEX64.match(value) for value in files.values())
    # A tracked path: no user profile and no host name.
    assert re.fullmatch(r"C:\\ragon-release\\engine-[0-9a-f]{12}", pin["input_dir"])
    assert pin["input_dir"].endswith(pin["engine_commit"][:12])


def test_the_packager_fails_on_a_missing_dll_and_a_loader_error():
    text = PACKAGER.read_text(encoding="utf-8")
    assert "DLLs found neither in the build" in text
    assert "with PATH reduced to System32" in text
    assert "ENGINE-MANIFEST.txt" in text


def test_a_release_must_match_the_pinned_version_and_a_dry_run_is_let_through():
    # release-dry-run.yml builds setup.py's X.Y.Z-dev.<run>, never the release's number.
    text = script()
    dev = text.index("-match '-dev\\.'")
    mismatch = text.index("pins the engine of $($pin.version), not $base")
    assert dev < mismatch
    assert "} elseif ($pin.version -ne $base) {" in text
    dry_run = (ROOT / ".github" / "workflows" / "release-dry-run.yml").read_text(encoding="utf-8")
    assert 'echo "version=$base-dev.$GITHUB_RUN_NUMBER"' in dry_run


BOX_JOBS = {
    "windows.yml": ("tools", "ragon", "engine"),
    "windows-qa.yml": ("python", "launcher", "launcher-tests", "desktop"),
}
CLEAR = "Clear a sparse checkout left in the work tree"


def test_every_job_on_the_reused_box_work_tree_clears_a_sparse_checkout_before_its_own():
    # actions/checkout leaves core.sparseCheckout set after a non-cone sparse checkout, and the
    # self-hosted runner reuses one work tree for every job: the next job saw .github and scripts only.
    for name, jobs in BOX_JOBS.items():
        data = yaml.safe_load((ROOT / ".github" / "workflows" / name).read_text(encoding="utf-8"))
        for key in jobs:
            steps = data["jobs"][key]["steps"]
            names = [s.get("name") for s in steps]
            first_checkout = next(
                i for i, s in enumerate(steps) if s.get("uses", "").startswith("actions/checkout@")
            )
            assert CLEAR in names[:first_checkout], f"{name}:{key}"
            run = steps[names.index(CLEAR)]["run"]
            assert "git config --local --unset-all core.sparseCheckout" in run
            assert "exit 1" in run
            # pwsh returns $LASTEXITCODE: `git config --get` of an unset key would fail the step.
            assert run.rstrip().endswith("exit 0"), f"{name}:{key}"


def test_the_engine_checkout_stays_out_of_the_shared_work_tree_and_is_removed():
    checkout = step("actions/checkout@")
    assert checkout["with"]["path"] == "engine-pin"
    package = next(s for s in job()["steps"] if s.get("name") == "Package the signed-off engine")
    assert package["working-directory"] == "engine-pin"
    assert step("actions/upload-artifact@")["with"]["path"] == "engine-pin/dist/*"
    last = job()["steps"][-1]
    assert last["if"] == "${{ always() }}"
    assert "Remove-Item -Recurse -Force -ErrorAction SilentlyContinue engine-pin" in last["run"]
    assert last["run"].rstrip().endswith("exit 0")


def supervisor_drills() -> dict:
    data = yaml.safe_load(
        (ROOT / ".github" / "workflows" / "windows.yml").read_text(encoding="utf-8")
    )
    return data["jobs"]["supervisor-drills"]


def check_the_supervisor_drills(drills: dict) -> None:
    """Fail unless one step of the job runs each Windows drill that needs an administrator."""
    # The self-hosted runner is no administrator, so never the runner a variable names.
    assert drills["runs-on"] == "windows-latest" and "if" not in drills
    # Found by the test program it runs: other steps come before and after it (tracker #4246).
    steps = [s for s in drills["steps"] if re.search(r"--test drills\b", s.get("run", ""))]
    assert len(steps) == 1, "one step runs the supervisor drills"
    assert "if" not in steps[0] and not steps[0].get("continue-on-error")
    run = steps[0]["run"]
    named = re.findall(r"(?<!\S)(?:registered::)?an?_\w+", run)
    source = (ROOT / "ragon-rs" / "supervisor" / "tests" / "drills.rs").read_text(encoding="utf-8")
    registered = source.split("\nmod registered {", 1)[1].split("\n}\n", 1)[0]
    ignored = re.findall(r"#\[ignore = [^\n]*\n\s*fn (\w+)\(\)", registered)
    assert ignored and "fn a_started_server_comes_back_after_a_kill_and_answers()" in source
    assert sorted(named) == sorted(
        ["a_started_server_comes_back_after_a_kill_and_answers"]
        + [f"registered::{name}" for name in ignored]
    )
    assert "--include-ignored" in run and 'grep -q "^test result: ok. 1 passed"' in run


def test_the_supervisor_drills_run_as_an_administrator_and_exist():
    """Tracker #285 and #287: ignored drills are run by name, and a name that matches nothing passes."""
    check_the_supervisor_drills(supervisor_drills())


@pytest.mark.parametrize(
    "broken", ["one drill gone", "no such step", "other runner", "step skipped", "no count"]
)
def test_supervisor_drills_that_do_not_all_run_are_refused(broken):
    """Tracker #4246: finding the step by what it runs lets nothing through that was red before."""
    drills = supervisor_drills()
    step = next(s for s in drills["steps"] if "--test drills" in s.get("run", ""))
    if broken == "one drill gone":
        name = "registered::a_job_of_the_service_reads_none_of_its_keys"
        assert name in step["run"]
        step["run"] = step["run"].replace(name, "")
    elif broken == "no such step":
        drills["steps"].remove(step)
    elif broken == "other runner":
        drills["runs-on"] = "${{ vars.WINDOWS_RUNNER }}"
    elif broken == "step skipped":
        step["if"] = "false"
    else:
        step["run"] = step["run"].replace("grep -q", "true")
    with pytest.raises(AssertionError):
        check_the_supervisor_drills(drills)


def test_the_guarded_services_are_tested_with_the_real_service_manager():
    """Trackers #1253 and #217: the ignored tests run, and a run without them is red."""
    data = yaml.safe_load(
        (ROOT / ".github" / "workflows" / "windows.yml").read_text(encoding="utf-8")
    )
    steps = data["jobs"]["supervisor-drills"]["steps"]
    run = next(step["run"] for step in steps if "update-rollback" in step.get("run", ""))
    for name in ("services", "windows_rollback", "firewall"):
        source = ROOT / "ragon-rs/update-rollback/tests" / f"{name}.rs"
        tests = source.read_text(encoding="utf-8").count("#[test]")
        assert re.search(
            rf"--test {name} -- --include-ignored .*\n"
            rf' *grep -q "\^test result: ok\. {tests} passed"',
            run,
        )


def test_the_ragon_job_runs_the_chat_crates_tests_of_the_hooks_secret():
    """A Windows-only test that no Linux job compiles; cargo is green for a filter that names none."""
    data = yaml.safe_load(
        (ROOT / ".github" / "workflows" / "windows.yml").read_text(encoding="utf-8")
    )
    steps = data["jobs"]["ragon"]["steps"]
    run = next(s for s in steps if s.get("name") == "Launcher tests")["run"]
    lines = [line.strip() for line in run.splitlines()]
    command = lines.index("cargo test --release -p ragon-chat --lib hooks::tests::")
    assert lines[command + 1] == "if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }"
    hooks = (ROOT / "ragon-rs" / "chat" / "src" / "hooks.rs").read_text(encoding="utf-8")
    tests = hooks.partition("\nmod tests {")[2]
    assert "fn windows_listener_rejects_a_secret_other_accounts_can_read_or_write()" in tests
