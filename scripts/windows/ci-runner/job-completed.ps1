# The 0.9.11 Windows sidecar runner's hook after every job (failed and cancelled ones too): release
# this runner instance's shared box lock (box-lock.ps1); locks held by anything else are left alone.
. (Join-Path $PSScriptRoot "box-lock.ps1")
Exit-SharedBoxLock -Name "ci-$env:RUNNER_NAME"
Write-Host "shared box lock released"
