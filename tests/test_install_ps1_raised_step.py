"""The Administrator step of `install.ps1` runs the release's programs and no others.

The real step, put together by the real `Get-RaisedStep`, is run by PowerShell with a program that
is changed after the call was made. What only Windows has is replaced: Program Files by a folder of
the test, the firewall by a file with one rule a line, a folder's access list by the one that the test
names. `tests/windows/raised-step.tests.ps1` runs the step as it is on Windows.
"""

import contextlib
import hashlib
import json
import os
import re
import shutil
import signal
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
    @('AddHours(-1)', 'AddHours(1)'))) {  # what an earlier step left is old at once
    if (-not $RaisedStep.Contains($Pair[0])) { throw "the step no longer holds: $($Pair[0])" }
    $RaisedStep = $RaisedStep.Replace($Pair[0], $Pair[1])
}
$RaisedStep = [regex]::Replace($RaisedStep, 'CreateDirectory\((\$\w+), \$Acl\)', 'CreateDirectory($1)')
$RaisedStep = $Given.Windows + "`n" + $RaisedStep
[Console]::Out.Write((Get-RaisedStep $Given.Values))
"""

# The parts of Windows that the step asks: the firewall's rules are the lines `name|program` of the file
# RAGON_TEST_RULES, and the access list of the folder that holds the steps' folders is RAGON_TEST_LIST.
WINDOWS = r"""
function Get-NetFirewallRule {
    foreach ($Line in @(Get-Content -LiteralPath $env:RAGON_TEST_RULES)) {
        $Name, $Program = $Line -split "\|", 2
        [pscustomobject]@{ Name = $Name; Program = $Program }
    }
}
function Get-NetFirewallApplicationFilter { param([Parameter(ValueFromPipeline)]$Rule) process { $Rule } }
function Remove-NetFirewallRule {
    [CmdletBinding()] param([Parameter(ValueFromPipeline)]$Rule)
    process {
        $Gone = "$($Rule.Name)|$($Rule.Program)"
        $Kept = @(Get-Content -LiteralPath $env:RAGON_TEST_RULES | Where-Object { $_ -ne $Gone })
        Set-Content -LiteralPath $env:RAGON_TEST_RULES -Value $Kept
    }
}
function New-NetFirewallRule {
    [CmdletBinding()] param($Name, $DisplayName, $Direction, $Action, $Protocol, $LocalPort, $Program, $Profile)
    Add-Content -LiteralPath $env:RAGON_TEST_RULES -Value "$Name|$Program"
}
function Get-Acl([string]$LiteralPath) {
    $List = ConvertFrom-Json $env:RAGON_TEST_LIST
    if ((Split-Path -Leaf $LiteralPath) -ne "Ragon Setup") { $List = ConvertFrom-Json $env:RAGON_TEST_CLOSED }
    if ($List.Unreadable) { throw "access is denied" }
    $Shape = [pscustomobject]@{ AreAccessRulesProtected = $List.Protected; Given = $List }
    $Shape | Add-Member ScriptMethod GetOwner { param($Kind) [pscustomobject]@{ Value = $this.Given.Owner } }
    $Shape | Add-Member ScriptMethod GetAccessRules { param($Own, $Inherited, $Kind)
        foreach ($Rule in $this.Given.Rules) {
            $Who = [pscustomobject]@{ Value = $Rule[0] }
            [pscustomobject]@{ IdentityReference = $Who; FileSystemRights = $Rule[1]; AccessControlType = $Rule[2] }
        }
    }
    return $Shape
}
"""
SYSTEM, ADMINISTRATORS, USERS = "S-1-5-18", "S-1-5-32-544", "S-1-5-32-545"
SOMEBODY = "S-1-5-21-1-2-3-1001"
# As Windows shows the folder that the step makes: full control, read and execute, and owner rights.
CLOSED = {
    "Protected": True,
    "Owner": ADMINISTRATORS,
    "Rules": [
        [SYSTEM, 0x1F01FF, "Allow"],
        [ADMINISTRATORS, 0x1F01FF, "Allow"],
        [USERS, 0x1200A9, "Allow"],
        ["S-1-3-4", 0x1200A9, "Allow"],
    ],
}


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


@pytest.mark.xfail(strict=True, reason="bug #4934: the prompt fixture loses its empty rules array")
def test_the_prompt_fixture_serializes_an_empty_firewall_rules_array() -> None:
    harness = ROOT / "tests" / "windows" / "raised-step.tests.ps1"
    result = subprocess.run(
        [_powershell(), "-NoProfile", "-File", str(harness), "-Prompt", "-PayloadOnly"],
        capture_output=True,
        text=True,
        timeout=30,
    )
    if (
        result.returncode
        and "FAILED: prompt payload has an empty firewall rules array" not in result.stderr
    ):
        pytest.fail(result.stdout + result.stderr)
    assert result.returncode == 0, result.stdout + result.stderr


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

    rules = tmp_path / "rules"
    before = [
        f"Ragon-mDNS-00000001|{install}\\ragon.exe",
        "Ragon-mDNS-00000002|C:\\Users\\you\\ragon.exe",
    ]
    rules.write_text("\n".join(before) + "\n", encoding="utf-8")
    env["RAGON_TEST_RULES"] = str(rules)
    env["RAGON_TEST_CLOSED"] = json.dumps(CLOSED)

    def run(between=lambda folder: None, step_id=STEP_ID, programs=sums, access=CLOSED):
        env["RAGON_TEST_LIST"] = json.dumps(access)
        values = {
            "Id": step_id,
            "InstallDir": str(install),
            "AppDir": None,
            "Programs": programs,
            "Rules": [f"{install}/ragon.exe"],
            "User": "box\\some one",
            "CodexHome": str(tmp_path / "codex home"),
            "UserHome": str(tmp_path / "their home"),
            "VllmHost": None,
            "Node": None,
            "ConfigPath": None,
        }
        case = tmp_path / "case.json"
        case.write_text(
            json.dumps(
                {"ProgramFiles": str(tmp_path / "pf"), "Values": values, "Windows": WINDOWS}
            ),
            encoding="utf-8",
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
        done = subprocess.run(
            [shell, *made.stdout.split()], env=env, capture_output=True, text=True, timeout=120
        )
        run.exit = done.returncode
        run.rules = rules.read_text(encoding="utf-8").splitlines()
        log = tmp_path / "pf" / "Ragon Setup" / step_id / "step.log"
        return log.read_text(encoding="utf-8-sig").splitlines() if log.exists() else None

    run.folder = tmp_path / "pf" / "Ragon Setup"
    run.codex_home = tmp_path / "codex home"
    run.home = tmp_path / "their home"
    run.install = install
    run.before = before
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
    # This install's old rule went, its new one came, and another install's stayed.
    assert "firewall=ok" in lines and step.exit == 0
    assert step.rules[0] == step.before[1] and len(step.rules) == 2
    assert step.rules[1].endswith(f"|{step.install}/ragon.exe")


def _another(name):
    return lambda install: _program(install / name, "OTHER")


@pytest.mark.parametrize("name", ["ragon.exe", "codex-command-runner.exe"])
@pytest.mark.parametrize("change", ["another", "gone"])
def test_a_program_that_changed_after_the_call_is_named_and_nothing_is_run(step, name, change):
    lines = step(_another(name) if change == "another" else lambda i: (i / name).unlink())
    assert f"changed={name}" in lines
    assert not [line for line in lines if line.startswith(("OTHER", "RELEASE"))]
    assert not [line for line in lines if "-exit=" in line]
    assert step.rules == step.before, "the firewall stays as it was"
    assert not [line for line in lines if line.startswith("firewall=")]


@pytest.mark.parametrize(
    "programs",
    [None, {}, {"codex-command-runner.exe": "0" * 64}, {"ragon.exe": None}, {"ragon.exe": ""}],
)
def test_a_step_that_cannot_compare_its_programs_changes_nothing(step, programs):
    """No list, no sum for ragon.exe, and no sum at all: nothing was compared, so nothing is right."""
    gone = programs is not None and "ragon.exe" in programs
    lines = step(lambda i: (i / "ragon.exe").unlink() if gone else None, programs=programs)
    assert "changed=ragon.exe" in lines
    assert not [line for line in lines if "-exit=" in line or line.startswith("firewall=")]
    assert step.rules == step.before


def _rule(who, rights, kind="Allow"):
    return {**CLOSED, "Rules": [*CLOSED["Rules"], [who, rights, kind]]}


OPEN_FOLDERS = {
    "a user owns it": {**CLOSED, "Owner": SOMEBODY},
    "its owner is unknown": {**CLOSED, "Owner": None},
    "it inherits": {**CLOSED, "Protected": False},
    "users change it": _rule(USERS, 0x1301BF),
    "a user adds files": _rule(SOMEBODY, 0x2),
    "a user removes what is in it": _rule(SOMEBODY, 0x40),
    "a user changes its rights": _rule(SOMEBODY, 0x40000),
    "a user has every right": _rule(SOMEBODY, 0x10000000),
    "it cannot be read": {"Unreadable": True},
}
EARLIER = "f" * 32


@pytest.mark.parametrize("why", [*OPEN_FOLDERS, "it is a link"])
def test_a_folder_that_others_can_change_is_neither_used_nor_cleaned(step, tmp_path, why):
    """#4136: what is under Program Files already is judged before it is listed, cleaned or written in."""
    folder = step.folder
    if why == "it is a link":
        (tmp_path / "elsewhere").mkdir()
        folder.symlink_to(tmp_path / "elsewhere")
    (folder / EARLIER).mkdir(parents=True)
    (folder / EARLIER / "kept").write_text("theirs", encoding="utf-8")
    assert step(access=OPEN_FOLDERS.get(why, CLOSED)) is None
    assert [path.name for path in folder.iterdir()] == [EARLIER]
    assert (folder / EARLIER / "kept").read_text(encoding="utf-8") == "theirs"
    assert step.rules == step.before
    assert step.exit == 5, "the code with which install.ps1 says why"


def test_the_folders_of_earlier_steps_go_from_a_closed_folder(step):
    (step.folder / EARLIER).mkdir(parents=True)
    (step.folder / "another").mkdir()
    assert "sandbox-setup-exit=0" in step()
    assert sorted(path.name for path in step.folder.iterdir()) == [STEP_ID, "another"]


def test_the_step_takes_no_folder_that_is_already_there(step):
    (step.folder / STEP_ID).mkdir(parents=True)
    assert step() is None


def test_the_steps_folder_is_named_by_its_number_only(step):
    assert step(step_id="../elsewhere") is None
    assert not (step.folder.parent / "elsewhere").exists()


@pytest.fixture
def uninstall(tmp_path):
    """Runs what `ragon uninstall` runs with administrator rights for the steps' folders."""
    shell = _powershell()
    source = (ROOT / "ragon-rs/src/uninstall.rs").read_text(encoding="utf-8")
    command = re.search(
        r'fn raised_step_command\(\) -> String \{\n    "([^"]*)"\.to_string\(\)', source
    )[1]
    for told, instead in (
        ("[Environment]::GetFolderPath('ProgramFiles')", f"'{tmp_path / 'pf'}'"),
        ("AddHours(-1)", "AddHours(1)"),
    ):
        assert command.count(told) == 1
        command = command.replace(told, instead)
    text = tmp_path / "command.ps1"
    text.write_text(f"{WINDOWS}\n$ErrorActionPreference = 'Stop'\n{command}\n", encoding="utf-8")

    def run(access=CLOSED):
        env = {
            **os.environ,
            "HOME": str(tmp_path),
            "POWERSHELL_TELEMETRY_OPTOUT": "1",
            "RAGON_TEST_LIST": json.dumps(access),
        }
        done = subprocess.run(
            [shell, "-NoProfile", "-NonInteractive", "-File", str(text)],
            env=env,
            capture_output=True,
            text=True,
            timeout=120,
        )
        assert done.returncode == 0, done.stdout + done.stderr

    run.folder = tmp_path / "pf" / "Ragon Setup"
    return run


@pytest.mark.parametrize("why", [*OPEN_FOLDERS, "it is a link"])
def test_the_uninstaller_cleans_no_folder_that_others_can_change(uninstall, tmp_path, why):
    """#4136: the uninstaller judges the folder as the step does; its rights would remove another's."""
    folder = uninstall.folder
    folder.parent.mkdir()
    if why == "it is a link":
        (tmp_path / "elsewhere").mkdir()
        folder.symlink_to(tmp_path / "elsewhere")
    (folder / EARLIER).mkdir(parents=True)
    (folder / EARLIER / "kept").write_text("theirs", encoding="utf-8")
    uninstall(access=OPEN_FOLDERS.get(why, CLOSED))
    assert (folder / EARLIER / "kept").read_text(encoding="utf-8") == "theirs"


def test_the_uninstaller_removes_the_steps_folders_from_a_closed_folder(uninstall):
    uninstall()  # nothing is there: no error
    (uninstall.folder / EARLIER).mkdir(parents=True)
    (uninstall.folder / "another").mkdir()
    uninstall()
    assert [path.name for path in uninstall.folder.iterdir()] == ["another"]
    (uninstall.folder / "another").rmdir()
    uninstall()
    assert not uninstall.folder.exists()


# install.ps1's own launch of the step, with a stand-in for the system's PowerShell.
LAUNCH = r"""
param([string]$Script, [string]$Shell, [string]$Done)
$ErrorActionPreference = "Stop"
$Ast = [Management.Automation.Language.Parser]::ParseFile($Script, [ref]$null, [ref]$null)
$Function = @($Ast.FindAll({ param($N) $N -is [Management.Automation.Language.FunctionDefinitionAst] -and
        $N.Name -eq "Invoke-RaisedStep" }, $true))
if ($Function.Count -ne 1) { throw "install.ps1 should start the step in one place" }
. ([ScriptBlock]::Create($Function[0].Extent.Text))
$Exit = Invoke-RaisedStep $Shell "-NoProfile"
[IO.File]::WriteAllText($Done, "exit=$Exit")
"""

# What the step does with its standard handles: reads its input to the end, or writes more than a pipe
# holds into its output and its errors; then it refuses (exit 5), as it does for a folder that others change.
STEPS = {
    "its caller's input stays open": "cat >/dev/null",
    "nobody reads its caller's output": "head -c 1048576 /dev/zero; head -c 1048576 /dev/zero >&2",
}


@pytest.mark.parametrize("case", sorted(STEPS))
def test_the_step_ends_whatever_its_caller_does_with_its_own_handles(tmp_path, case):
    """#4136: as over ssh, with the installer's output through a pipe that is not read any more."""
    shell = _powershell()
    stand_in = tmp_path / "powershell"
    stand_in.write_text(f"#!/bin/sh\n{STEPS[case]}\nexit 5\n", encoding="utf-8")
    stand_in.chmod(0o755)
    launch = tmp_path / "launch.ps1"
    launch.write_text(LAUNCH, encoding="ascii")
    done = tmp_path / "done"
    # The caller's input stays open and nothing reads its output while it runs.
    caller = subprocess.Popen(
        [
            shell,
            "-NoProfile",
            "-File",
            str(launch),
            str(ROOT / "install.ps1"),
            str(stand_in),
            str(done),
        ],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env={**os.environ, "POWERSHELL_TELEMETRY_OPTOUT": "1"},
        start_new_session=True,
    )
    try:
        caller.wait(timeout=60)
    except subprocess.TimeoutExpired:
        pass
    finally:
        # The caller and, under the old launch, the step that still waits.
        with contextlib.suppress(ProcessLookupError):
            os.killpg(caller.pid, signal.SIGKILL)
        caller.communicate()
    said = done.read_text(encoding="utf-8") if done.exists() else "nothing"
    assert said == "exit=5"
