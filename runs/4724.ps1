# est_minutes=2 needs=none platform=windows kit=none scope=platform-specific
# covers: A signed client install started as a script block with arguments completes in both shells.
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$Head = $env:RUN_HEAD
$Result = 'FAIL'
try {
    if (-not $Head) { $Head = & git -C $Root rev-parse HEAD }
    if ($Head -cnotmatch '^[0-9a-f]{40}$') { throw 'Missing checkout head' }
    foreach ($Shell in 'powershell.exe', 'pwsh.exe') {
        & $Shell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Root 'tests/windows/install-scriptblock.tests.ps1')
        if ($LASTEXITCODE -ne 0) { throw "$Shell install failed ($LASTEXITCODE)" }
    }
    $Result = 'PASS'
} catch {
    Write-Host "Proof failed: $_"
}
Write-Output "RUN-RESULT issue=4724 result=$Result platform=windows head=$Head needs=none"
exit [int]($Result -ne 'PASS')
