"""install.ps1 -Role node, the WSL part (SIDECARS W1 to W3, row SC3), checked from Linux.

The logic runs in tests/windows/install-wsl.tests.ps1 (windows.yml runs it under Windows
PowerShell 5.1); here it also runs under PowerShell 7 when `pwsh` exists, and the script's order
is checked as text: the one restart comes before anything is downloaded, the dry run changes
nothing, the tarball is checked against the signed sums before it is imported, and the import
comes before the node's files are placed.
"""

import os
import re
import shutil
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
INSTALL = (ROOT / "install.ps1").read_text(encoding="utf-8")
HARNESS = ROOT / "tests" / "windows" / "install-wsl.tests.ps1"


def _at(text: str, needle: str, start: int = 0) -> int:
    index = text.find(needle, start)
    assert index >= 0, f"missing in install.ps1: {needle}"
    return index


def test_the_wsl_part_keeps_the_script_ascii() -> None:
    assert INSTALL.isascii()
    assert HARNESS.read_text(encoding="utf-8").isascii()


def test_whatif_and_the_memory_override_are_parameters() -> None:
    assert "[switch]$WhatIf" in INSTALL
    assert "[int]$WslMemoryGb = 0" in INSTALL


def test_whatif_belongs_to_a_node_install() -> None:
    assert re.search(r'if \(\$WhatIf -and \(\$Role -ne "node" -or \$Uninstall\)\)', INSTALL)


def test_the_restart_comes_before_anything_is_downloaded_and_the_dry_run_before_the_restart() -> (
    None
):
    dry = _at(INSTALL, "if ($WhatIf) {")
    dry_return = _at(INSTALL, "return", dry)
    enable = _at(INSTALL, "Invoke-WslEnable $WslState $WslHooks $false")
    restart_return = _at(INSTALL, "return", enable)
    first_download = _at(INSTALL, "$SumsFile = Get-Asset $SumsName")
    assert (
        dry
        < dry_return
        < _at(INSTALL, "$Work = Join-Path")
        < enable
        < restart_return
        < first_download
    )


def test_the_dry_run_runs_no_changing_hook() -> None:
    dry = _at(INSTALL, "if ($WhatIf) {")
    dry_block = INSTALL[dry : _at(INSTALL, "return", dry)]
    for changing in (
        "Invoke-WslImport",
        "Invoke-WslEnable",
        "WslEnable",
        "Set-Content",
        "Get-Asset",
        "Install-RagonNode",
    ):
        assert changing not in dry_block
    assert "Get-WslPlan" in dry_block


def test_wsl_requires_opt_in_in_the_preview_and_install() -> None:
    gate = INSTALL[_at(INSTALL, "function Get-WslReleaseEnabled") :].split("\n}\n", 1)[0]
    opt_in = _at(gate, 'if ($env:RAGON_ENABLE_WSL -ne "1") { return $false }')
    assert opt_in < _at(gate, '[version]"0.9.11"')
    dry_run = INSTALL[_at(INSTALL, "if ($WhatIf) {") :].split("\n}\n", 1)[0]
    assert "if (Get-WslReleaseEnabled $Version) {" in dry_run
    assert "$UseWsl = Get-WslReleaseEnabled $Tag" in INSTALL


def test_the_installer_never_restarts_the_pc() -> None:
    assert not re.search(r"Restart-Computer|shutdown(\.exe)?\s+/r|-NoRestart:\s*\$false", INSTALL)
    assert "Enable-WindowsOptionalFeature -Online -FeatureName $Feature -NoRestart" in INSTALL


def test_the_tarball_is_named_in_the_signed_sums_and_checked_before_the_import() -> None:
    name = _at(INSTALL, '$WslTarballName = "ragon-wsl-$WslArch.tar.gz"')
    signed = _at(INSTALL, "$Signed.ContainsKey($WslTarballName)", name)
    checked = _at(INSTALL, "-ne $Signed[$WslTarballName]", signed)
    imported = _at(INSTALL, "Invoke-WslImport $WslTarballFile", checked)
    placed = _at(INSTALL, "Install-RagonNode $NodePaths", imported)
    assert name < signed < checked < imported < placed
    assert '$WslArch = if ($Arch -eq "aarch64") { "arm64" } else { "amd64" }' in INSTALL


def test_an_existing_distribution_is_never_imported_over() -> None:
    body = INSTALL[_at(INSTALL, "function Invoke-WslImport") :]
    body = body[: _at(body, "\n}\n")]
    assert "if (-not $Existed)" in body
    assert body.index("--import") > body.index("if (-not $Existed)")


def test_the_tarball_is_hashed_again_right_before_it_is_imported() -> None:
    """Red-team D3: the file sits in %TEMP% between the first check and the import."""
    body = INSTALL[_at(INSTALL, "function Invoke-WslImport") :]
    body = body[: _at(body, "\n}\n")]
    assert "[string]$ExpectedSha256" in body
    verify = _at(body, "Get-WslVerifiedTarball $Tarball $ExpectedSha256")
    assert _at(body, "if (-not $Existed)") < verify < _at(body, "--import")
    assert '$ImportDir, $Verified.Name, "--version"' in body
    stage = INSTALL[_at(INSTALL, "function Get-WslVerifiedTarball") :].split("\n}\n", 1)[0]
    assert '"CreateNew"' in stage and '"Read", "Read"' in stage
    assert "Get-FileHash -Algorithm SHA256 -InputStream $Verified" in stage
    assert "-ne $ExpectedSha256" in stage and "$ExpectedSha256 -notmatch" in stage
    assert (
        "StageRoot = [Environment]::GetFolderPath([Environment+SpecialFolder]::ProgramFiles)"
        in INSTALL
    )
    # the call passes the signed sum, never a hash of the file as found
    call = INSTALL[_at(INSTALL, "Invoke-WslImport $WslTarballFile") :].splitlines()[0]
    assert call.rstrip().endswith("$Signed[$WslTarballName]")


@pytest.mark.skipif(shutil.which("pwsh") is None, reason="pwsh is not installed")
def test_the_powershell_harness_passes_under_powershell_7() -> None:
    env = dict(os.environ, DOTNET_SYSTEM_GLOBALIZATION_INVARIANT="1")
    done = subprocess.run(
        ["pwsh", "-NoProfile", "-File", str(HARNESS)],
        capture_output=True,
        text=True,
        timeout=300,
        env=env,
    )
    assert done.returncode == 0, done.stdout[-2000:] + done.stderr[-500:]
    assert re.search(r"(\d+) of \1 checks passed", done.stdout)


@pytest.mark.skipif(shutil.which("pwsh") is None, reason="requires PowerShell")
@pytest.mark.parametrize(
    ("release", "opt_in", "expect_wsl"),
    [
        ("", "", False),
        ("0.9.11", "", False),
        ("v0.9.11-beta.1", "0", False),
        ("0.9.10", "1", False),
        ("", "1", True),
        ("0.9.11", "1", True),
    ],
)
def test_whatif_entry_point_is_offline_and_read_only(tmp_path, release, opt_in, expect_wsl):
    script = r"""
$ErrorActionPreference = 'Stop'
function Invoke-RestMethod { throw 'release lookup during preview' }
function Invoke-WebRequest { throw 'download during preview' }
function New-Item { throw 'write during preview' }
function Set-Content { throw 'write during preview' }
function Enable-WindowsOptionalFeature { throw 'changed Windows features' }
function Get-WindowsOptionalFeature { @{ State = 'Disabled' } }
function Get-CimInstance { @{ TotalPhysicalMemory = 32GB } }
& $env:INSTALL_TEST_SCRIPT -Role node -WhatIf -Version $env:INSTALL_TEST_VERSION
"""
    env = dict(
        os.environ,
        INSTALL_TEST_VERSION=release,
        RAGON_ENABLE_WSL=opt_in,
        INSTALL_TEST_SCRIPT=str(ROOT / "install.ps1"),
        PROCESSOR_ARCHITECTURE="AMD64",
        LOCALAPPDATA=str(tmp_path),
        ProgramData=str(tmp_path),
        ProgramFiles=str(tmp_path),
        SystemDrive=str(tmp_path),
        USERPROFILE=str(tmp_path),
        SystemRoot=str(tmp_path),
        DOTNET_SYSTEM_GLOBALIZATION_INVARIANT="1",
    )
    done = subprocess.run(
        ["pwsh", "-NoProfile", "-NonInteractive", "-Command", script],
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
    )
    assert done.returncode == 0, done.stderr
    assert ("wsl --import Ragon" in done.stdout) == expect_wsl
    assert ("one restart" in done.stdout.lower()) == expect_wsl
    assert "The node, in order" in done.stdout
    # pwsh itself makes AppData under USERPROFILE on Windows; the script writes nothing.
    assert [p.name for p in tmp_path.iterdir() if p.name != "AppData"] == []
