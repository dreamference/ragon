# est_minutes=3 needs=clean-install platform=windows scope=platform-specific
# The installed watchdog's alert sender and status page, on a Windows computer that may be thrown away,
# as administrator. RAGON_BIN names the folder with the built program.
param()
$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot -Parent
$head = if ($env:RAGON_HEAD) { $env:RAGON_HEAD } else { git -C $root rev-parse HEAD }
if (-not $env:RAGON_BIN) { throw "RAGON_BIN: the folder with the built program" }
& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $root "scripts\ci\primary_watchdog_windows.ps1") (Join-Path $env:RAGON_BIN "ragon-primary-watchdog.exe") -AlertsOnly
$result = if ($LASTEXITCODE -eq 0) { "PASS" } else { "FAIL" }
Write-Output "RUN-RESULT issue=201 result=$result platform=Windows-$env:PROCESSOR_ARCHITECTURE head=$head needs=clean-install"
if ($result -ne "PASS") { exit 1 }
