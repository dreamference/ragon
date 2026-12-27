"""The 0.9.11 Windows sidecar runner: its job filter, its set-up and the one workflow it serves.

The runner (scripts/windows/ci-runner/) runs the sidecar crates' tests on the 0.9.11 Windows box
(owner Q45, Q49). The repository is public and a fork's pull request runs the workflow as the fork
wrote it, so the job-started hook must refuse every event but push and workflow_dispatch, every
other repository, every ref outside rel11/ and every workflow but its own, and the workflow must
have no pull request trigger. PowerShell is not on the Linux test hosts, so the hook's behaviour is
proved on the box (scratch proofs list); these tests pin its rules and the set-up's safeguards.
"""

import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest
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
        for path in (ROOT / ".github" / "workflows").glob("*.y*ml")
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


def voice_steps() -> tuple[list[str], dict[str, str]]:
    """Read the sidecar job's steps.

    Returns:
        tuple[list[str], dict[str, str]]: The named steps in order, and each one's script.
    """
    flow = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
    steps = [step for step in flow["jobs"]["sidecars"]["steps"] if "name" in step]
    return [step["name"] for step in steps], {step["name"]: step.get("run", "") for step in steps}


def test_the_voice_step_needs_nothing_set_on_the_runner() -> None:
    names, scripts = voice_steps()
    assert names.index("Voice inputs") < names.index("Voice sidecar, built and run")
    inputs = scripts["Voice inputs"]
    for name in ("RAGON_VOICE_MODEL_FILE", "RAGON_VCPKG_ROOT"):
        assert f'-Value "{name}=' in inputs
    assert "is not set on the runner" not in scripts["Voice sidecar, built and run"]
    build = (ROOT / "sidecars" / "voice" / "build.ps1").read_text(encoding="utf-8")
    pinned = re.search(r"\$hash = '([0-9a-f]{64})'", build)
    assert pinned and f"$want = '{pinned.group(1)}'" in inputs
    assert re.search(r"/resolve/[0-9a-f]{40}/ggml-small\.bin'", inputs)


MODEL_BYTES = b"a stand-in for the model"

# Runs the step's own Python script with its git calls replaced: they are logged, and a clone
# only leaves the folder and the bootstrap script the step goes on to use.
PYTHON_STAND_IN = """
import os
import pathlib
import runpy
import subprocess
import sys


def git(command, **_):
    assert command[0] == "git", command
    with open(os.environ["VOICE_TEST_LOG"], "a", encoding="utf-8") as log:
        log.write(" ".join(command) + "\\n")
    if command[1] == "clone":
        folder = pathlib.Path(command[-1])
        (folder / ".git").mkdir(parents=True)
        boot = folder / "bootstrap-vcpkg.bat"
        boot.write_text("@exit /b 0" if os.name == "nt" else "#!/bin/sh\\nexit 0\\n")
        boot.chmod(0o755)
    return subprocess.CompletedProcess(command, 0)


subprocess.run = git
sys.argv = sys.argv[1:]
runpy.run_path(sys.argv[0], run_name="__main__")
"""


def run_voice_inputs(
    tmp_path: Path, served: bytes, env: dict[str, str]
) -> tuple[subprocess.CompletedProcess[str], dict[str, str], list[str]]:
    """Run the "Voice inputs" script under pwsh with the download and git replaced (python runs for real).

    Args:
        tmp_path: The test's folder.
        served: What the stand-in download writes.
        env: Extra variables, as a runner's environment would set them.

    Returns:
        tuple: The finished process, the exported variables and the stand-ins' call log.
    """
    pwsh = shutil.which("pwsh")
    if not pwsh:
        pytest.skip("pwsh is not installed")
    baseline = json.loads((ROOT / "sidecars" / "voice" / "vcpkg.json").read_text())
    script = voice_steps()[1]["Voice inputs"]
    script = re.sub(
        r"\$want = '[0-9a-f]{64}'", f"$want = '{hashlib.sha256(MODEL_BYTES).hexdigest()}'", script
    )
    served_file, log, exported = tmp_path / "served", tmp_path / "log", tmp_path / "github_env"
    served_file.write_bytes(served)
    log.write_text("")
    exported.write_text("")
    stubs = """
function Invoke-WebRequest($Uri, $OutFile, [switch]$UseBasicParsing) {
  Add-Content -LiteralPath $env:VOICE_TEST_LOG "download"
  Copy-Item -LiteralPath $env:VOICE_TEST_SOURCE -Destination $OutFile
}
function python { & $env:VOICE_TEST_PYTHON $env:VOICE_TEST_SHIM @args }
"""
    runner = tmp_path / "work" / "ragon"
    runner.mkdir(parents=True, exist_ok=True)
    file = tmp_path / "step.ps1"
    file.write_text(stubs + script)
    shim = tmp_path / "python_stand_in.py"
    shim.write_text(PYTHON_STAND_IN, encoding="utf-8")
    done = subprocess.run(
        [pwsh, "-NoProfile", "-NonInteractive", "-File", str(file)],
        cwd=ROOT,
        env={
            **{name: os.environ[name] for name in ("SystemRoot", "ComSpec") if name in os.environ},
            "PATH": os.defpath,
            "VOICE_TEST_LOG": str(log),
            "VOICE_TEST_SOURCE": str(served_file),
            "VOICE_TEST_PYTHON": sys.executable,
            "VOICE_TEST_SHIM": str(shim),
            "HOME": str(tmp_path),
            "RUNNER_WORKSPACE": str(runner),
            "GITHUB_ENV": str(exported),
            **env,
        },
        capture_output=True,
        text=True,
        timeout=120,
    )
    values = dict(line.split("=", 1) for line in exported.read_text().splitlines() if line)
    calls = log.read_text().splitlines()
    if values and "RAGON_VCPKG_ROOT" not in env:
        assert any(call.endswith(baseline["builtin-baseline"]) for call in calls)
    return done, values, calls


def test_the_voice_build_folder_leaves_room_for_the_longest_path() -> None:
    """MSBuild stops at 260 characters; measured on Windows, 36 are left for the build folder (#2280)."""
    steps = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]["sidecars"]["steps"]
    script = next(s["run"] for s in steps if s.get("name") == "Voice sidecar, built and run")
    values = dict(re.findall(r'^\s*\$(\w+) = "([^"]+)"', script, re.M))
    build = re.search(r'-Build "?([^"\s]+)"?', script)[1]
    build = values.get(build.removeprefix("$"), build)
    build = build.replace("$env:RUNNER_TEMP", "C:\\" + "r" * 32)  # as long as on that runner
    build = build.replace("$env:GITHUB_RUN_ID", "51620797393")
    assert "$" not in build
    assert len(build) <= 36, build
    assert "Remove-Item -LiteralPath $build -Recurse" in script


def test_a_bare_runner_fetches_the_voice_inputs_once(tmp_path: Path) -> None:
    done, values, calls = run_voice_inputs(tmp_path, MODEL_BYTES, {})
    assert done.returncode == 0, done.stderr
    assert Path(values["RAGON_VOICE_MODEL_FILE"]).read_bytes() == MODEL_BYTES
    assert (Path(values["RAGON_VCPKG_ROOT"]) / "bootstrap-vcpkg.bat").is_file()
    assert calls.count("download") == 1
    assert any(call.startswith("git clone") for call in calls)  # the stand-in was asked
    again, _, calls = run_voice_inputs(tmp_path, MODEL_BYTES, {})
    assert again.returncode == 0, again.stderr
    assert "download" not in calls
    assert not any(call.startswith("git clone") for call in calls)


def test_a_runner_with_its_own_voice_inputs_fetches_nothing(tmp_path: Path) -> None:
    own = {"RAGON_VOICE_MODEL_FILE": "/own/model", "RAGON_VCPKG_ROOT": "/own/vcpkg"}
    done, values, calls = run_voice_inputs(tmp_path, MODEL_BYTES, own)
    assert done.returncode == 0, done.stderr
    assert values == own
    assert calls == []


def test_a_wrong_model_download_fails_the_voice_step(tmp_path: Path) -> None:
    done, values, _ = run_voice_inputs(tmp_path, b"not the model", {})
    assert done.returncode != 0
    assert "SHA-256 mismatch" in done.stderr
    assert values == {}
    assert not (tmp_path / "work" / "voice-inputs" / "ggml-small.bin").exists()
