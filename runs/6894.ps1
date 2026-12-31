# est_minutes=5 needs=none platform=windows scope=platform-specific
# The real install.ps1, in Windows PowerShell 5.1, against a signed stand-in release whose desktop
# Setup exits 1: the install must say so and exit non-zero. -NoPath and -NoSandbox: only a temporary
# folder is written. Needs python and ssh-keygen.
$ErrorActionPreference = 'Stop'
$Result = 'FAIL'
try {
    . (Join-Path $PSScriptRoot '..\tests\windows\signed-release.ps1')
    try {
        Open-StandIn
        Start-ReleaseServer
        Reset-Release
        $env:RAGON_TEST_SETUP_EXIT = '1'
        $Code = Invoke-Install "-Version $Tag -Role client -NoPath"
        Assert-True (Test-Said 'The desktop app was NOT installed (the installer exited with 1).') 'the failed Setup is said'
        Assert-True ($Code -eq 1) "install.ps1 exits 1 (got $Code)"
        Assert-True (Test-Said 'ERROR: Ragon is installed, but its desktop app is not.') 'the install ends with the app failure'
        Assert-True (-not (Test-Said 'Done.')) 'the install does not say Done'
        Assert-True (-not (Test-Path -LiteralPath (Join-Path $Prefix 'desktop-app'))) 'no record of an app is written'
    } finally {
        Close-StandIn
    }
    $Result = 'PASS'
} catch {
    Write-Host $_
}
$Head = if ($env:RUN_HEAD) { $env:RUN_HEAD } else { (& git -C $PSScriptRoot rev-parse HEAD) }
Write-Output "RUN-RESULT issue=6894 result=$Result platform=windows head=$Head needs=none"
if ($Result -ne 'PASS') { exit 1 }
