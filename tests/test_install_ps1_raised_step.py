"""The Administrator step of `install.ps1` runs the release's programs and no others.

The real step, put together by the real `Get-RaisedStep`, is run by PowerShell with a program that
is changed after the call was made. What only Windows has (the closed folder's rights, Program
Files) is replaced by a folder of the test; `tests/windows/raised-step.tests.ps1` runs the step as it
is on Windows.
"""

import hashlib
import json
import os
import shutil
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
STEP_ID = "0123456789abcdef0123456789abcdef"

HARNESS = r"""
param([string]$Script, [string]$Case)
$ErrorActionPreference = "Stop"
$Errors = $null
$Ast = [Management.Automation.Language.Parser]::ParseFile($Script, [ref]$null, [ref]$Errors)
if ($Errors) { throw "install.ps1 does not parse: $($Errors[0].Message)" }
$Text = @($Ast.FindAll({ param($N) $N -is [Management.Automation.Language.AssignmentStatementAst] -and
        $N.Left.Extent.Text -eq '$RaisedStep' }, $true))
$Function = @($Ast.FindAll({ param($N) $N -is [Management.Automation.Language.FunctionDefinitionAst] -and
        $N.Name -eq "Get-RaisedStep" }, $true))
if ($Text.Count -ne 1 -or $Function.Count -ne 1) { throw "install.ps1 should define the step once" }
. ([ScriptBlock]::Create($Text[0].Extent.Text))
. ([ScriptBlock]::Create($Function[0].Extent.Text))
$Given = Get-Content -Raw -LiteralPath $Case | ConvertFrom-Json
foreach ($Pair in @(
    @('[Environment]::GetFolderPath("ProgramFiles")', "'$($Given.ProgramFiles)'"),
    @('$Acl = New-Object Security.AccessControl.DirectorySecurity', '$Acl = $null'),
    @('$Acl.SetAccessRuleProtection($true, $false)', ''),
    @('$Acl.SetOwner((New-Object Security.Principal.SecurityIdentifier("S-1-5-32-544")))', ''),
    @('    $Acl.AddAccessRule(', '    $null = @('),
    @('$Sid = New-Object Security.Principal.SecurityIdentifier($Entry[0])', '$Sid = $null'),
    @(('(New-Object Security.AccessControl.FileSystemAccessRule($Sid, $Entry[1], ' +
        '"ContainerInherit,ObjectInherit", "None", "Allow"))'), '1'),
    @('[IO.Directory]::CreateDirectory($Folder, $Acl)', '[IO.Directory]::CreateDirectory($Folder)'))) {
    if (-not $RaisedStep.Contains($Pair[0])) { throw "the step no longer holds: $($Pair[0])" }
    $RaisedStep = $RaisedStep.Replace($Pair[0], $Pair[1])
}
[Console]::Out.Write((Get-RaisedStep $Given.Values))
"""


def _powershell() -> str:
    if os.name == "nt":
        pytest.skip(
            "the stand-in programs are shell scripts; tests/windows/raised-step.tests.ps1 is for Windows"
        )
    found = shutil.which("pwsh")
    if found:
        return found
    # GitHub's Linux runners ship PowerShell; a skip there would hide this check.
    if os.environ.get("GITHUB_ACTIONS") == "true":
        pytest.fail("no PowerShell on the CI runner")
    pytest.skip("no PowerShell")


def _program(path: Path, word: str) -> str:
    path.write_text(f'#!/bin/sh\necho "{word} $0 $*"\necho "home=$HOME"\n', encoding="utf-8")
    path.chmod(0o755)
    return hashlib.sha256(path.read_bytes()).hexdigest()


@pytest.fixture
def step(tmp_path):
    """Makes the call, lets the test change something, runs the call; the lines of the step's log."""
    shell = _powershell()
    home = tmp_path / "home"
    install = tmp_path / "in stall\u2019s"
    for folder in (home, install, tmp_path / "pf"):
        folder.mkdir()
    sums = {
        name: _program(install / name, "RELEASE")
        for name in ("ragon.exe", "codex-command-runner.exe")
    }
    env = {
        **os.environ,
        "HOME": str(home),
        "POWERSHELL_TELEMETRY_OPTOUT": "1",
        "DREAMFERENCE_VLLM_HOST": "http://not-the-users:1",
    }

    def run(between=lambda folder: None, step_id=STEP_ID):
        values = {
            "Id": step_id,
            "InstallDir": str(install),
            "AppDir": None,
            "Programs": sums,
            "Rules": [],
            "User": "box\\some one",
            "CodexHome": str(tmp_path / "codex home"),
            "UserHome": str(tmp_path / "their home"),
            "VllmHost": None,
            "Node": None,
            "ConfigPath": None,
        }
        case = tmp_path / "case.json"
        case.write_text(
            json.dumps({"ProgramFiles": str(tmp_path / "pf"), "Values": values}), encoding="utf-8"
        )
        harness = tmp_path / "harness.ps1"
        harness.write_text(HARNESS, encoding="ascii")
        made = subprocess.run(
            [shell, "-NoProfile", "-File", str(harness), str(ROOT / "install.ps1"), str(case)],
            env=env,
            capture_output=True,
            text=True,
            timeout=120,
        )
        assert made.returncode == 0, made.stdout + made.stderr
        between(install)
        subprocess.run(
            [shell, *made.stdout.split()], env=env, capture_output=True, text=True, timeout=120
        )
        log = tmp_path / "pf" / "Ragon Setup" / step_id / "step.log"
        return log.read_text(encoding="utf-8-sig").splitlines() if log.exists() else None

    run.folder = tmp_path / "pf" / "Ragon Setup"
    run.codex_home = tmp_path / "codex home"
    run.home = tmp_path / "their home"
    return run


def test_the_releases_programs_run_from_the_steps_own_folder(step):
    lines = step()
    program = step.folder / STEP_ID / "bin" / "ragon.exe"
    setup = f"sandbox setup --elevated --user box\\some one --codex-home {step.codex_home}"
    assert f"RELEASE {program} {setup}" in lines
    assert f"RELEASE {program} audit egress" in lines
    assert "sandbox-setup-exit=0" in lines and "audit-exit=0" in lines
    assert lines[lines.index(f"RELEASE {program} audit egress") + 1] == f"home={step.home}"
    assert not [line for line in lines if line.startswith("changed=")]
    assert [path.name for path in (step.folder / STEP_ID).iterdir()] == ["step.log"]


def _another(name):
    return lambda install: _program(install / name, "OTHER")


@pytest.mark.parametrize("name", ["ragon.exe", "codex-command-runner.exe"])
@pytest.mark.parametrize("change", ["another", "gone"])
def test_a_program_that_changed_after_the_call_is_named_and_nothing_is_run(step, name, change):
    lines = step(_another(name) if change == "another" else lambda i: (i / name).unlink())
    assert f"changed={name}" in lines
    assert not [line for line in lines if line.startswith(("OTHER", "RELEASE"))]
    assert not [line for line in lines if "-exit=" in line]


def test_the_step_takes_no_folder_that_is_already_there(step):
    (step.folder / STEP_ID).mkdir(parents=True)
    assert step() is None


def test_the_steps_folder_is_named_by_its_number_only(step):
    assert step(step_id="../elsewhere") is None
    assert not (step.folder.parent / "elsewhere").exists()
