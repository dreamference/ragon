# Run script for tracker #376, Windows half. est_minutes=5
# Unattended and changes no system setting: the installer's SSH consent functions run against
# temporary files and a recording stand-in for the service and the accounts.
# It does not prove a real decline, accept or undo: those need a person at an elevated local console.
#   powershell -NoProfile -ExecutionPolicy Bypass -File runs\376.ps1
$Root = Split-Path -Parent $PSScriptRoot
$Head = if ($env:RAGON_RUN_HEAD) { $env:RAGON_RUN_HEAD } else { "unknown" }
try { $Found = & git -C $Root rev-parse HEAD 2>$null; if ($LASTEXITCODE -eq 0) { $Head = $Found } } catch { }
$Shell = (Get-Process -Id $PID).Path
& $Shell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Root "tests\windows\install-node.tests.ps1") -SshConsentOnly
$Result = if ($LASTEXITCODE -eq 0) { "PASS" } else { "FAIL" }
Write-Output "RUN-RESULT issue=376 result=$Result platform=windows head=$Head needs=none"
if ($Result -ne "PASS") { exit 1 }
