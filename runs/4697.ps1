# Run script of #4697: the installer removes a node tree that holds a private key file.
# est_minutes=1 needs=none platform=windows kit=none scope=platform-specific
# Windows only; no elevation, no model, no install.
$Repo = Split-Path -Parent $PSScriptRoot
$Head = (& git -C $Repo rev-parse HEAD 2>$null)
if (-not $Head) { $Head = "unknown" }
& powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Repo "tests\windows\remove-node-tree.tests.ps1")
$Code = if ($LASTEXITCODE -eq 0) { 0 } else { 1 }
$Result = if ($Code -eq 0) { "PASS" } else { "FAIL" }
Write-Output "RUN-RESULT issue=4697 result=$Result platform=windows head=$Head needs=none"
exit $Code
