"""The Windows installer refuses a binary whose download does not match its checksum.

The download-check-unpack loop of the real `install.ps1`, with the functions it calls, is taken
from the script's syntax tree and run by PowerShell against release files on disk (the `-Source`
path of `Get-Asset`, so no network). A loop that no longer refuses, or unpacks before it checks,
fails here; `test_install_ps1.py` only reads the order of the guard lines.
"""

import gzip
import hashlib
import os
import shutil
import subprocess
from pathlib import Path

import pytest

INSTALL_PS1 = Path(__file__).resolve().parent.parent / "install.ps1"
TARGET = "x86_64-pc-windows-msvc"

HARNESS = r"""
param([string]$Script, [string]$Release, [string]$Out)
$ErrorActionPreference = "Stop"
$Ast = [System.Management.Automation.Language.Parser]::ParseFile($Script, [ref]$null, [ref]$null)
foreach ($Wanted_ in @("Say", "Fail", "Read-Sums", "Get-Asset", "Expand-Checked")) {
    $Found = @($Ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
            $n.Name -eq $Wanted_ }, $true))
    if ($Found.Count -ne 1) { throw "install.ps1 should define $Wanted_ once, found $($Found.Count)" }
    . ([ScriptBlock]::Create($Found[0].Extent.Text))
}
$Loops = @($Ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.ForEachStatementAst] -and
    $n.Condition.Extent.Text -eq '$Wanted' }, $true))
$Loops = @($Loops | Where-Object { $_.Body.Extent.Text -match 'Get-Asset' })
if ($Loops.Count -ne 1) { throw "install.ps1 should have one download loop, found $($Loops.Count)" }

$Target = "x86_64-pc-windows-msvc"
$SumsName = "ragon-$Target.sha256sums"
$Source = $Release
$Assets = @{}
foreach ($File in Get-ChildItem -LiteralPath $Release -File) { $Assets[$File.Name] = $File.FullName }
$Work = $Out
$Sums = Read-Sums (Join-Path $Release $SumsName)
$Wanted = @("ragon", "ragon-docs")
$Ready = @()
$NodeExpect = @{ Binaries = @{}; Engine = "" }
. ([ScriptBlock]::Create($Loops[0].Extent.Text))
Say "READY $($Ready -join ',')"
foreach ($Name in $NodeExpect.Binaries.Keys) { Say "SUM $Name $($NodeExpect.Binaries[$Name])" }
"""


def _powershell() -> str:
    found = shutil.which("pwsh") or shutil.which("powershell")
    if found:
        return found
    # GitHub's runners ship PowerShell; a skip there would hide this check.
    if os.environ.get("GITHUB_ACTIONS") == "true":
        pytest.fail("no PowerShell on the CI runner")
    pytest.skip("no PowerShell")


def _release(folder: Path, corrupt: str | None) -> None:
    sums = []
    for name in ("ragon", "ragon-docs"):
        asset = f"{name}-{TARGET}.gz"
        data = gzip.compress(f"program {name}".encode())
        sums.append(f"{hashlib.sha256(data).hexdigest()}  {asset}")
        if name == corrupt:
            # Still a valid gzip file, so only the checksum can tell it apart.
            data = gzip.compress(b"another program")
        (folder / asset).write_bytes(data)
    (folder / f"ragon-{TARGET}.sha256sums").write_text("\n".join(sums) + "\n")


def _run(tmp_path: Path, corrupt: str | None) -> tuple[subprocess.CompletedProcess, Path]:
    release, work, home = tmp_path / "release", tmp_path / "work", tmp_path / "home"
    for folder in (release, work, home):
        folder.mkdir()
    _release(release, corrupt)
    harness = tmp_path / "harness.ps1"
    harness.write_text(HARNESS, encoding="ascii")
    done = subprocess.run(
        [
            _powershell(),
            "-NoProfile",
            "-NonInteractive",
            "-File",
            str(harness),
            str(INSTALL_PS1),
            str(release),
            str(work),
        ],
        env={**os.environ, "HOME": str(home), "POWERSHELL_TELEMETRY_OPTOUT": "1"},
        capture_output=True,
        text=True,
        timeout=120,
    )
    return done, work


def test_matching_binaries_are_unpacked(tmp_path):
    done, work = _run(tmp_path, corrupt=None)
    assert done.returncode == 0, done.stdout + done.stderr
    assert "READY ragon,ragon-docs" in done.stdout
    assert (work / "ragon.exe").read_bytes() == b"program ragon"
    assert (work / "ragon-docs.exe").read_bytes() == b"program ragon-docs"
    # The sums that the Administrator step compares its copies with: of the programs, not the archives.
    for name in ("ragon", "ragon-docs"):
        program = hashlib.sha256(f"program {name}".encode()).hexdigest()
        assert f"SUM {name}.exe {program}" in done.stdout.splitlines()


@pytest.mark.parametrize("corrupt", ["ragon", "ragon-docs"])
def test_a_corrupted_binary_is_refused_before_it_is_unpacked(tmp_path, corrupt):
    done, work = _run(tmp_path, corrupt=corrupt)
    assert done.returncode != 0, done.stdout
    assert f"{corrupt}-{TARGET}.gz does not match its checksum" in done.stdout + done.stderr
    assert "READY" not in done.stdout
    assert not (work / f"{corrupt}.exe").exists()
