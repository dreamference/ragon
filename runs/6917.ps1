# est_minutes=10 needs=none platform=windows scope=platform-specific
# The two Windows tests that check how the app's Setup was started, each in its own Windows PowerShell
# 5.1 as windows.yml runs them: the real install.ps1 against a signed stand-in release. They write only
# under a temporary folder. Needs python, ssh-keygen and an administrator (they read the firewall).
$ErrorActionPreference = 'Stop'
$Result = 'PASS'
foreach ($Test in @('install-setup-checksum.tests.ps1', 'install-refusals.tests.ps1')) {
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "..\tests\windows\$Test")
    if ($LASTEXITCODE -ne 0) { $Result = 'FAIL' }
}
$Head = if ($env:RUN_HEAD) { $env:RUN_HEAD } else { (& git -C $PSScriptRoot rev-parse HEAD) }
Write-Output "RUN-RESULT issue=6917 result=$Result platform=windows head=$Head needs=none"
if ($Result -ne 'PASS') { exit 1 }
