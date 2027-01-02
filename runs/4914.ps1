# est_minutes=3 needs=none platform=windows kit=none
# Work package #4914, the node package's part on Windows (#3866): the system deletes no open file, so a purge beside the setup's
# own download has to end that download, and an entry whose handle is open cannot be exchanged at its deletion.
#
#   runs\4914.ps1 [-Python <python.exe>]     an interpreter with this checkout and its `dev` extra installed
#
# As a plain user, not elevated: another account's rights are no part of these tests. Only the named tests run: another test of
# these files reaches the system's firewall (#4423).
param([string]$Python = 'python')
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$Head = if ($env:RUN_HEAD) { $env:RUN_HEAD } else { 'unknown' }
$Result = 'FAIL'
$TempRoot = $null
Push-Location $Root
try {
  # What a program writes to its error stream is no error of this script.
  $ErrorActionPreference = 'Continue'
  if (-not $env:RUN_HEAD -and (Get-Command git -CommandType Application -ErrorAction SilentlyContinue)) {
    $Said = & git rev-parse HEAD 2>$null
    if ($LASTEXITCODE -eq 0) { $Head = "$Said" }
  }
  $Principal = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
  if ($Principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host 'this window is elevated: start the script in a plain one'
  } else {
    # pytest makes a `<name>current` link beside every tmp_path, also under an explicit base, and follows each at the
    # end of the session: Windows over ssh refuses that (WinError 448). The links go before pytest looks at them.
    $TempRoot = Join-Path $env:TEMP ("ragon-4914-" + [guid]::NewGuid())
    $Pytest = @'
import sys

import pytest


class DropAliases:
    @pytest.hookimpl(tryfirst=True)
    def pytest_sessionfinish(self, session):
        for alias in session.config._tmp_path_factory.getbasetemp().glob('*current'):
            if alias.is_symlink():
                alias.unlink()


sys.exit(pytest.main(['-q', '-p', 'no:cacheprovider', '--basetemp', *sys.argv[1:]], plugins=[DropAliases()]))
'@
    & $Python -c $Pytest $TempRoot `
      'tests/test_advisor_real.py::test_a_purge_during_the_download_ends_it' `
      'tests/test_advisor_command.py::test_an_entry_exchanged_at_its_deletion_is_kept' | Tee-Object -Variable Lines | Out-Host
    # Seven cases: one that is gone, skipped or renamed is no pass.
    $Passed = @($Lines | Where-Object { "$_" -match '^(=+ )?7 passed( in |,? \d+ warnings? in )' }).Count -eq 1
    if ($LASTEXITCODE -eq 0 -and $Passed) { $Result = 'PASS' }
  }
} catch {
  Write-Host "$_"
} finally {
  if ($TempRoot -and (Test-Path -LiteralPath $TempRoot)) {
    Remove-Item -LiteralPath $TempRoot -Recurse -Force
  }
  Pop-Location
}
"RUN-RESULT issue=4914 result=$Result platform=windows head=$Head needs=none"
exit [int]($Result -ne 'PASS')
