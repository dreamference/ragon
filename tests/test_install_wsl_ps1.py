"""install.ps1 has no WSL part (owner ruling of 2026-12-15: a Windows node is native only).

A node install with RAGON_ENABLE_WSL=1 still set is refused in plain words before anything is read
or changed, and the installer holds no code that could enable WSL, import a distribution or write
a user's .wslconfig. The dry run (-WhatIf) stays: offline, and without a write.
"""

import os
import re
import shutil
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
INSTALL = (ROOT / "install.ps1").read_text(encoding="utf-8")


def _at(text: str, needle: str, start: int = 0) -> int:
    index = text.find(needle, start)
    assert index >= 0, f"missing in install.ps1: {needle}"
    return index


def test_the_installer_is_ascii() -> None:
    assert INSTALL.isascii()


def test_the_installer_has_nothing_that_could_touch_wsl() -> None:
    """A user's own distributions and .wslconfig are safe because no line can reach them."""
    for machinery in (
        "wsl.exe",
        "--import",
        ".wslconfig",
        "Lxss",
        "VirtualMachinePlatform",
        "Microsoft-Windows-Subsystem-Linux",
        "Enable-WindowsOptionalFeature",
        "ragon-wsl",
    ):
        assert machinery.lower() not in INSTALL.lower(), machinery
    # What is left: the help's sentence, and the refusal of a variable somebody still sets.
    left = [line.strip() for line in INSTALL.splitlines() if "wsl" in line.lower()]
    assert len(left) == 3, left
    assert left[0] == "Windows node installs use native components, without WSL."
    assert left[1].startswith('if ($env:RAGON_ENABLE_WSL -eq "1" -and $Role -eq "node"')
    assert left[2].startswith('Fail "Ragon does not install a node in WSL')


def test_the_distribution_and_its_build_are_gone() -> None:
    for path in (
        "release/wsl-distribution",
        "scripts/build_wsl_distribution.py",
        ".github/workflows/wsl-distribution.yml",
        "ragon-rs/supervisor/src/distribution.rs",
    ):
        assert not (ROOT / path).exists(), path
    for workflow in (ROOT / ".github" / "workflows").glob("*.y*ml"):
        assert "wsl" not in workflow.read_text(encoding="utf-8").lower(), workflow.name


def test_whatif_belongs_to_a_node_install() -> None:
    assert "[switch]$WhatIf" in INSTALL
    assert re.search(r'if \(\$WhatIf -and \(\$Role -ne "node" -or \$Uninstall\)\)', INSTALL)


def test_the_dry_run_ends_before_anything_is_downloaded_or_changed() -> None:
    dry = _at(INSTALL, "if ($WhatIf) {")
    dry_return = _at(INSTALL, "return", dry)
    assert dry_return < _at(INSTALL, "$Work = Join-Path")
    assert dry_return < _at(INSTALL, "$SumsFile = Get-Asset $SumsName")
    for changing in ("Set-Content", "Get-Asset", "Install-RagonNode $"):
        assert changing not in INSTALL[dry:dry_return]


def test_the_installer_never_restarts_the_pc() -> None:
    assert not re.search(r"Restart-Computer|shutdown(\.exe)?\s+/r", INSTALL)


@pytest.mark.skipif(shutil.which("pwsh") is None, reason="requires PowerShell")
@pytest.mark.parametrize(
    ("release", "opt_in"), [("", ""), ("0.9.11", ""), ("v0.9.11-beta.1", "0"), ("0.9.12", "0")]
)
def test_whatif_entry_point_is_offline_and_read_only(tmp_path, release, opt_in):
    done = _run_installer(tmp_path, "-Role node -WhatIf", release, opt_in)
    assert done.returncode == 0, done.stderr
    assert "The node, in order" in done.stdout
    assert "WSL" not in done.stdout
    # The one restart a node install has: the graphics memory's, after a yes (tracker #4440).
    (restart,) = [line for line in done.stdout.splitlines() if "restart" in line.lower()]
    assert "graphics memory" in restart and "only after a yes" in restart
    # pwsh itself makes AppData under USERPROFILE on Windows; the script writes nothing.
    assert [p.name for p in tmp_path.iterdir() if p.name != "AppData"] == []


@pytest.mark.skipif(shutil.which("pwsh") is None, reason="requires PowerShell")
@pytest.mark.parametrize("release", ["", "0.9.10", "0.9.12"])
@pytest.mark.parametrize("command", ["-Role node", "-Role node -WhatIf"])
def test_the_opt_in_is_refused_before_anything_is_read_or_changed(tmp_path, command, release):
    done = _run_installer(tmp_path, command, release, "1")
    said = " ".join(done.stdout.split())
    assert done.returncode != 0
    assert "Ragon does not install a node in WSL" in said
    assert "nothing was changed" in said
    assert "Remove-Item Env:RAGON_ENABLE_WSL" in said
    for later in ("Dry run", "in order", "fit:", "lookup", "download", "wrote", "Windows features"):
        assert later not in said + done.stderr
    assert [p.name for p in tmp_path.iterdir() if p.name != "AppData"] == []


@pytest.mark.skipif(shutil.which("pwsh") is None, reason="requires PowerShell")
@pytest.mark.parametrize("command", ["-Role client", "-Role node -Uninstall"])
def test_a_client_and_an_uninstall_are_not_stopped_by_the_opt_in(tmp_path, command):
    done = _run_installer(tmp_path, command, "0.9.12", "1")
    assert "node in WSL" not in done.stdout + done.stderr


def test_the_refusal_stands_before_the_preview_and_no_page_offers_the_opt_in() -> None:
    refusal = _at(INSTALL, 'if ($env:RAGON_ENABLE_WSL -eq "1"')
    assert refusal < _at(INSTALL, "if ($WhatIf) {")
    pages = [p for p in (ROOT / "docs").rglob("*.md") if "RAGON_ENABLE_WSL" in p.read_text("utf-8")]
    assert pages == []
    help_text = INSTALL[: _at(INSTALL, "param(")]
    assert "RAGON_ENABLE_WSL" not in help_text


def _run_installer(
    tmp_path: Path,
    command: str,
    release: str,
    opt_in: str,
) -> subprocess.CompletedProcess[str]:
    """Runs install.ps1 itself, with everything that looks up, downloads or writes failing."""
    script = r"""
$ErrorActionPreference = 'Stop'
# PowerShell itself starts only with the real folder of Windows.
$env:SystemRoot = $env:INSTALL_TEST_SYSTEM_ROOT
function Invoke-RestMethod { throw 'release lookup during preview' }
function Invoke-WebRequest { throw 'download during preview' }
function New-Item { throw 'write during preview' }
function Set-Content { throw 'write during preview' }
function Enable-WindowsOptionalFeature { throw 'changed Windows features' }
function Get-WindowsOptionalFeature { @{ State = 'Disabled' } }
function Get-CimInstance { @{ TotalPhysicalMemory = 32GB } }
& $env:INSTALL_TEST_SCRIPT COMMAND -Version $env:INSTALL_TEST_VERSION
""".replace("COMMAND", command)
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
        INSTALL_TEST_SYSTEM_ROOT=str(tmp_path),
        DOTNET_SYSTEM_GLOBALIZATION_INVARIANT="1",
    )
    return subprocess.run(
        ["pwsh", "-NoProfile", "-NonInteractive", "-Command", script],
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
    )
