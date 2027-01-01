# est_minutes=10 needs=none platform=windows scope=platform-specific kit=none
# Run the tracker-named checksum test in Windows PowerShell 5.1.
# Requires python, ssh-keygen and an administrator for the firewall assertion.
$ErrorActionPreference = 'Stop'
$Head = if ($env:RUN_HEAD) { $env:RUN_HEAD } else { (& git -C $PSScriptRoot rev-parse HEAD) }
$Result = 'FAIL'
try {
    $Test = Join-Path $PSScriptRoot '..\tests\windows\install-setup-checksum.tests.ps1'
    & powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $Test
    if ($LASTEXITCODE -eq 0) { $Result = 'PASS' }
} catch {
    Write-Output $_.Exception.Message
}
Write-Output "RUN-RESULT issue=6917 result=$Result platform=windows head=$Head needs=none"
if ($Result -eq 'PASS') { exit 0 }
exit 1
