# est_minutes=24 needs=clean-install platform=windows scope=platform-specific
# Setup needs Windows PowerShell 5.1, Python and ssh-keygen.
# Node needs a disposable, elevated x64 Windows runner with OpenSSH Server and
# the same signed assets and installer used by the hosted Windows node proof.
param(
    [ValidateSet("Setup", "Node")][string]$Part = "Setup",
    [string]$Assets,
    [string]$Installer,
    [string]$Version
)

$ErrorActionPreference = "Stop"
$Repo = Split-Path -Parent $PSScriptRoot
$Shell = Join-Path $env:SystemRoot "System32\WindowsPowerShell\v1.0\powershell.exe"
$Result = "FAIL"
$Head = "unknown"
$Work = $null
$Needs = if ($Part -eq "Node") { "clean-install" } else { "none" }
try {
    $Head = & git -C $Repo rev-parse HEAD
    if ($LASTEXITCODE -ne 0) { throw "Cannot identify the proof checkout" }
    if ($Part -eq "Setup") {
        & $Shell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Repo "tests\windows\install-setup-checksum.tests.ps1")
    } else {
        if (-not ($Assets -and $Installer -and $Version)) {
            throw "Supply the node proof's signed -Assets, -Installer and -Version"
        }
        $Work = Join-Path ([IO.Path]::GetTempPath()) ("ragon-6880-" + [Guid]::NewGuid().ToString("N"))
        New-Item -ItemType Directory -Path $Work | Out-Null
        & $Shell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Repo "tests\windows\node-proof.ps1") `
            -Mode hosted -RequireSidecars -Assets $Assets -Installer $Installer -Version $Version `
            -Work $Work -RecordPath (Join-Path $Work "record.json")
    }
    if ($LASTEXITCODE -ne 0) { throw "$Part proof exited $LASTEXITCODE" }
    $Result = "PASS"
} catch {
    Write-Host $_
} finally {
    if ($Work -and (Test-Path -LiteralPath $Work)) { Remove-Item -LiteralPath $Work -Recurse -Force -ErrorAction SilentlyContinue }
}
Write-Output "RUN-RESULT issue=6880 result=$Result platform=windows head=$Head needs=$Needs"
if ($Result -eq "PASS") { exit 0 }
exit 1
