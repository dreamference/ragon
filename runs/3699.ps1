# Tracker #3699: an air-gapped Windows node works no Night Shift task. The night service is stopped
# while the node is air-gapped, no program of its account is left, and it runs again once it is off.
# It is the "guarded" part of tests\windows\night-service-proof.ps1 on a machine with no node.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File runs\3699.ps1 -Bin FOLDER -Head SHA
#
# -Bin holds ragon.exe and ragon-rescue.exe of commit SHA; without it they are built first.
# Needs an administrator and Cargo (the stand-in engine; to build also Python and Git).
# est_minutes=10
param([string]$Bin = "", [string]$Head = "")
$ErrorActionPreference = "Stop"
$Repo = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
if (-not $Head) { $Head = (& git -C $Repo rev-parse HEAD) }
$Words = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", (Join-Path $Repo "tests\windows\night-service-proof.ps1"), "-Disposable")
if ($Bin) { $Words += @("-Part", "guarded", "-Bin", $Bin) } else { $Words += @("-Part", "build,guarded") }
# The node of the proof advertises itself: keep that off the network while it exists.
$Rule = "proof-3699-mdns-out"
New-NetFirewallRule -Name $Rule -DisplayName $Rule -Direction Outbound -Protocol UDP -RemotePort 5353 -Action Block | Out-Null
try {
    $ErrorActionPreference = "Continue"
    & powershell.exe @Words
    $Code = $LASTEXITCODE
} finally { Remove-NetFirewallRule -Name $Rule }
$Result = if ($Code -eq 0) { "PASS" } else { "FAIL" }
Write-Output "RUN-RESULT issue=3699 result=$Result platform=windows-x86_64 head=$Head needs=clean-install"
exit $(if ($Code -eq 0) { 0 } else { 1 })
