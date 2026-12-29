# est_minutes=35
# Start from an interactive standard-user desktop in a checkpointed Windows guest.
# The fixture runner restores the checkpoint after collecting the transcript.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$result = 'FAIL'
$head = 'unknown'
try {
    $revision = git -C $root rev-parse --verify HEAD
    if ($LASTEXITCODE -ne 0) { throw 'Cannot identify the checkout.' }
    $head = $revision
    if ($env:OS -ne 'Windows_NT' -or -not [Environment]::UserInteractive) {
        throw 'An interactive Windows desktop is required.'
    }
    $test = Join-Path $root 'tests/windows/raised-step.tests.ps1'
    $shell = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell/v1.0/powershell.exe'
    $passed = $false
    & $shell -NoProfile -File $test -Prompt | ForEach-Object {
        Write-Output $_
        if ($_ -ceq 'Raised step checks passed.') { $passed = $true }
    }
    if ($LASTEXITCODE -ne 0 -or -not $passed) { throw 'The Windows prompt check did not pass.' }
    $result = 'PASS'
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
}
Write-Output "RUN-RESULT issue=4136 result=$result platform=windows head=$head needs=clean-install"
if ($result -eq 'FAIL') { exit 1 }
exit 0
