# est_minutes=3 needs=none platform=windows scope=platform-specific kit=none
# #6486: the check of a long Windows path, run against the real filesystem.
#
#   runs\6486.ps1 [-Python <python.exe>]     an interpreter with pytest and the Desk PDF packages
param([string]$Python = 'python')
$ErrorActionPreference = 'Stop'
$Root = if ($env:RUN_REPO) { $env:RUN_REPO } else { Split-Path -Parent $PSScriptRoot }
$Head = if ($env:RUN_HEAD) { $env:RUN_HEAD } else { 'unknown' }
$Result = 'FAIL'
Push-Location $Root
try {
  # What a program writes to its error stream is no error of this script.
  $ErrorActionPreference = 'Continue'
  if (-not $env:RUN_HEAD -and (Get-Command git -CommandType Application -ErrorAction SilentlyContinue)) {
    $Said = & git rev-parse HEAD 2>$null
    if ($LASTEXITCODE -eq 0) { $Head = "$Said" }
  }
  $T = 'tests/test_desk_check_long_paths.py'
  & $Python -m pytest -q -p no:cacheprovider "$T::test_an_existing_pdf_at_a_long_ordinary_path_is_opened" `
    "$T::test_a_path_is_long_by_what_windows_counts" "$T::test_a_long_unicode_pdf_path_is_rendered_by_the_worker" |
    Tee-Object -Variable Lines | Out-Host
  $PytestExit = $LASTEXITCODE
  if ($PytestExit -eq 0 -and
      @($Lines | Where-Object { "$_" -match '^(=+ )?3 passed( in |,? \d+ warnings? in )' }).Count -eq 1) { $Result = 'PASS' }
} finally {
  Pop-Location
}
Write-Output "RUN-RESULT issue=6486 result=$Result platform=windows head=$Head needs=none"
if ($Result -ne 'PASS') { exit 1 }
exit 0
