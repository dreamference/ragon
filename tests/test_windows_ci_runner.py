"""The 0.9.11 Windows sidecar runner: its job filter, its set-up and the one workflow it serves.

The runner (scripts/windows/ci-runner/) runs the sidecar crates' tests on the 0.9.11 Windows box
(owner Q45, Q49). The repository is public and a fork's pull request runs the workflow as the fork
wrote it, so the job-started hook must refuse every event but push and workflow_dispatch, every
other repository, every ref outside rel11/ and every workflow but its own, and the workflow must
have no pull request trigger. PowerShell is not on the Linux test hosts, so the hook's behaviour is
proved on the box (scratch proofs list); these tests pin its rules and the set-up's safeguards.
"""

import re
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
RUNNER_DIR = ROOT / "scripts" / "windows" / "ci-runner"
WORKFLOW = ROOT / ".github" / "workflows" / "rel11-windows-sidecars.yml"


def hook_text() -> str:
    """Read the job-started hook.

    Returns:
        str: The hook's text.
    """
    return (RUNNER_DIR / "job-started.ps1").read_text(encoding="utf-8")


def ps_array(text: str, name: str) -> list[str]:
    """Read a PowerShell array literal assigned to a variable.

    Args:
        text: The script's text.
        name: The variable's name without the dollar sign.

    Returns:
        list[str]: The array's string items in order.
    """
    match = re.search(rf"^\${name} = @\(([^)]*)\)$", text, re.MULTILINE)
    assert match, f"${name} is not a one-line array"
    return re.findall(r'"([^"]*)"', match.group(1))


def test_the_hook_admits_only_push_and_manual_runs_of_its_own_workflow() -> None:
    text = hook_text()
    assert ps_array(text, "events") == ["push", "workflow_dispatch"]
    assert ps_array(text, "workflows") == ["rel11-windows-sidecars.yml"]
    assert '$repo = "dreamference/ragon"' in text
    assert '$refs = "refs/heads/rel11/*"' in text
    assert "if ($env:GITHUB_REF -notlike $refs)" in text
    assert "if ($event.pull_request) { throw" in text


def test_the_hooks_hold_a_shared_lock_that_box_level_proofs_wait_for() -> None:
    started = hook_text()
    completed = (RUNNER_DIR / "job-completed.ps1").read_text(encoding="utf-8")
    lock = (RUNNER_DIR / "box-lock.ps1").read_text(encoding="utf-8")
    for text in (started, completed):
        assert '. (Join-Path $PSScriptRoot "box-lock.ps1")' in text
    assert 'Enter-SharedBoxLock -Name "ci-$env:RUNNER_NAME"' in started
    assert 'Exit-SharedBoxLock -Name "ci-$env:RUNNER_NAME"' in completed
    assert '$BoxLock = "C:\\ci-lock\\box.lock"' in lock
    assert '$SharedDir = "C:\\ci-lock\\shared"' in lock
    # The exclusive holder takes the box lock first, then waits for the shared holders; a shared
    # holder steps back when an exclusive one arrived between its check and its write.
    exclusive = lock[
        lock.index("function Enter-ExclusiveBoxLock") : lock.index("function Exit-ExclusiveBoxLock")
    ]
    assert exclusive.index("[IO.FileMode]::CreateNew") < exclusive.index("Get-SharedHolders")
    shared = lock[
        lock.index("function Enter-SharedBoxLock") : lock.index("function Exit-SharedBoxLock")
    ]
    assert shared.count("if (-not (Test-Path $BoxLock))") == 2
    assert "Stop-Process" not in lock


def test_the_workflow_never_runs_on_a_pull_request_and_only_on_rel11_branches() -> None:
    flow = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
    triggers = flow[True]
    assert set(triggers) == {"push", "workflow_dispatch"}
    assert triggers["push"] == {"branches": ["rel11/**"]}
    assert flow["permissions"] == {"contents": "read"}
    assert set(flow["jobs"]) == {"select", "sidecars", "forge-stage", "forge", "sidecars-unrun"}
    selector = flow["jobs"]["select"]
    assert selector["uses"] == "./.github/workflows/amd-linux-platform.yml"
    # A push can replace a waiting run, so its own files do not decide (test_workflow_concurrency.py).
    assert selector["with"] == {"selector_only": True, "full": True}
    assert flow["jobs"]["sidecars"]["needs"] == "select"
    # The extra runs after a failed sidecar job, but not when the selector skips the run or it is cancelled.
    unrun = flow["jobs"]["sidecars-unrun"]
    assert unrun["needs"] == ["select", "sidecars"]
    assert unrun["if"] == "${{ !cancelled() && needs.select.outputs.run == 'true' }}"
    # Every box job, the non-blocking extra too, stays on the box's runner with a bounded run and a
    # checkout that keeps no credentials.
    for name in ("sidecars", "forge", "sidecars-unrun"):
        job = flow["jobs"][name]
        assert job["runs-on"] == ["self-hosted", "windows", "rel11-win"]
        assert job["timeout-minutes"] <= 180
        checkout = job["steps"][0]
        assert checkout["uses"].startswith("actions/checkout@")
        assert checkout["with"]["persist-credentials"] is False
    assert flow["jobs"]["sidecars-unrun"]["continue-on-error"] is True
    assert "secrets." not in WORKFLOW.read_text(encoding="utf-8")


def test_the_forge_job_runs_the_conformance_suite_against_the_built_forge() -> None:
    jobs = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]
    stage, forge = jobs["forge-stage"], jobs["forge"]
    # Built from the pin on Linux: the box has no bash, so nothing there may ask for it.
    built = next(step["run"] for step in stage["steps"] if "run" in step)
    assert "forge/windows/forgejo/build.sh windows-amd64" in built
    assert "forge/windows/forgejo/stage.sh windows-amd64" in built
    assert {step["shell"] for step in forge["steps"] if "run" in step} == {"powershell"}
    # The stage is the one uploaded, and a missing upload fails.
    upload = stage["steps"][-1]["with"]
    download = next(s for s in forge["steps"] if "download-artifact@" in s.get("uses", ""))["with"]
    assert upload["name"] == download["name"]
    assert upload["if-no-files-found"] == "error"
    assert forge["needs"] == ["select", "sidecars", "forge-stage"]
    assert "needs.forge-stage.result == 'success'" in forge["if"]
    # The driver fails on a skipped case (test_forge_sidecar_live.py); nothing may hide its exit.
    run = forge["steps"][-1]["run"]
    driver = f"tests/forge_sidecar_live.py --stage {download['path']} --platform windows"
    assert driver in run
    assert "if ($LASTEXITCODE -ne 0) { throw" in run.split(driver, 1)[1]
    assert f"{download['path']}\\ragon-forge.exe" in forge["steps"][-2]["run"]
    for job in (stage, forge):
        assert "continue-on-error" not in job
        assert all("continue-on-error" not in step for step in job["steps"])


def test_no_other_workflow_reaches_the_rel11_runner() -> None:
    others = [
        path.name
        for path in (ROOT / ".github" / "workflows").glob("*.yml")
        if path != WORKFLOW and "rel11-win" in path.read_text(encoding="utf-8")
    ]
    assert others == []


def test_the_setup_keeps_the_runner_unprivileged_and_the_token_off_the_command_line() -> None:
    text = (RUNNER_DIR / "setup.ps1").read_text(encoding="utf-8")
    assert "is an administrator; refusing" in text
    assert "Add-LocalGroupMember -Group Users -Member $Account" in text
    assert "Administrators -Member" not in text
    assert "$acl.SetAccessRuleProtection($true, $false)" in text
    assert 'Protect $HooksDir "ReadAndExecute"' in text
    assert '(Join-Path $here "box-lock.ps1") $HooksDir' in text
    assert 'Protect $envFile "Read"' in text
    assert ':(DC)"' in text and "icacls.exe $RunnerDir /deny" in text
    assert "Get-FileHash $file -Algorithm SHA256" in text
    assert "$env:RAGON_RUNNER_TOKEN" in text
    assert "param(" in text and "Token" not in text.split("param(", 1)[1].split(")", 1)[0]
    assert '[string]$Labels = "rel11-win"' in text


def test_a_second_instance_keeps_the_first_able_to_log_on() -> None:
    # Registering another instance sets a new password for the shared account; every other
    # service that logs on as it gets the new one too, through CIM rather than a command line.
    text = (RUNNER_DIR / "setup.ps1").read_text(encoding="utf-8")
    assert '$_.StartName -eq ".\\$Account" -and $_.Name -ne $service' in text
    assert (
        "Invoke-CimMethod -InputObject $_ -MethodName Change -Arguments @{ StartPassword = $password }"
        in text
    )
    assert "sc.exe" not in text


def test_the_setup_never_clears_the_folder_of_another_runner_service() -> None:
    # A second instance named differently but left on the default folder would remove the first
    # instance's live runner folder: the set-up refuses first.
    text = (RUNNER_DIR / "setup.ps1").read_text()
    guard = text.index("is the folder of the runner service")
    assert guard < text.index("Remove-Item -Recurse -Force $RunnerDir")
    assert "$_.Name -ne $service -and $_.PathName" in text
