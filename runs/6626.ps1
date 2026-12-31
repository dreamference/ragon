# est_minutes=2 needs=none platform=windows scope=platform-specific tools=pwsh
# #6626: the Windows replay scripts accept the four-part version that a release launcher prints.
$ErrorActionPreference = 'Stop'
$platform = if ($env:RUN_PLATFORM) { $env:RUN_PLATFORM } elseif ($IsWindows) { 'windows' } elseif ($IsMacOS) { 'mac' } else { 'linux' }
$head = if ($env:RUN_HEAD) { $env:RUN_HEAD } else { git -C (Split-Path $PSScriptRoot) rev-parse HEAD }
$result = 'FAIL'
try {
    . (Join-Path $PSScriptRoot 'windows-replay.ps1')
    Assert-ReplayVersion '0.9.11.1' 'ragon 0.9.11.1'
    Assert-ReplayVersion '0.9.11.1' 'ragon 0.9.11+1'
    $refused = $false
    try { Assert-ReplayVersion '0.9.11.1' 'ragon 0.9.11.2' } catch { $refused = $true }
    if (!$refused) { throw 'Another release was accepted' }
    $result = 'PASS'
} catch {
    Write-Host "Proof failed: $_"
}
Write-Output "RUN-RESULT issue=6626 result=$result platform=$platform head=$head needs=none"
exit [int]($result -ne 'PASS')
