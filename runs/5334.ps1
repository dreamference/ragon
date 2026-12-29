# Run script of #5334: ragon-forge secure writes the access list of the root.
# est_minutes=4 needs=none platform=windows kit=none scope=platform-specific
# Windows only; elevated, with cargo; it works on folders of its own under TEMP.
$Repo = Split-Path -Parent $PSScriptRoot
$Head = (& git -C $Repo rev-parse HEAD 2>$null)
if (-not $Head) { $Head = "unknown" }
$Code = 0
Push-Location (Join-Path $Repo "forge\windows\ragon-forge")
try {
    & cargo test --release --test commands_cli
    if ($LASTEXITCODE -ne 0) { $Code = 1 }
} finally { Pop-Location }
$Result = if ($Code -eq 0) { "PASS" } else { "FAIL" }
Write-Output "RUN-RESULT issue=5334 result=$Result platform=windows head=$Head needs=none"
exit $Code
