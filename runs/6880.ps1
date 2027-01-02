# est_minutes=24 needs=clean-install platform=windows scope=platform-specific tools=python3.11,ssh-keygen.exe,windows-node-bundle
# Setup needs Windows PowerShell 5.1, Python and ssh-keygen.
# Node needs a disposable, elevated x64 Windows runner with OpenSSH Server and
# the same signed assets and installer used by the hosted Windows node proof.
param(
    [ValidateSet("All", "Setup", "Node")][string]$Part = "All",
    [string]$Assets = $env:RAGON_NODE_PROOF_ASSETS,
    [string]$Installer = $env:RAGON_NODE_PROOF_INSTALLER,
    [string]$Version = $env:RAGON_NODE_PROOF_VERSION
)

$ErrorActionPreference = "Stop"
$PSNativeCommandUseErrorActionPreference = $false
$Repo = if ($env:RUN_REPO) { (Resolve-Path -LiteralPath $env:RUN_REPO).Path } else { Split-Path -Parent $PSScriptRoot }
$Shell = Join-Path $env:SystemRoot "System32\WindowsPowerShell\v1.0\powershell.exe"
$Result = "FAIL"
$Head = if ($env:RUN_HEAD) { $env:RUN_HEAD } else { "unknown" }
$Work = $null
try {
    if (-not $env:RUN_HEAD) {
        $SavedPref = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try { $Head = (& git -C $Repo rev-parse HEAD 2>$null | Select-Object -First 1) }
        finally { $ErrorActionPreference = $SavedPref }
        if ($LASTEXITCODE -ne 0 -or -not $Head) { throw "Cannot identify the proof checkout" }
        $Head = "$Head".Trim()
    }
    if ($Head -cnotmatch '^[0-9a-f]{40}$') { throw "Cannot identify the proof checkout" }
    if ($Part -in @("All", "Setup")) {
        $Missing = @()
        if (-not (Get-Command -Name python -CommandType Application -ErrorAction SilentlyContinue)) {
            $Missing += "python3.11"
        } else {
            $SavedPref = $ErrorActionPreference
            $ErrorActionPreference = "Continue"
            try { & python -c "import sys; sys.exit(sys.version_info < (3, 11))" *> $null }
            finally { $ErrorActionPreference = $SavedPref }
            if ($LASTEXITCODE -ne 0) { $Missing += "python3.11" }
        }
        if (-not (Get-Command -Name ssh-keygen -CommandType Application -ErrorAction SilentlyContinue)) {
            $Missing += "ssh-keygen.exe"
        }
        if ($Missing.Count -gt 0) {
            Write-Output ("TOOLS-MISSING " + ($Missing -join " "))
            exit 75
        }
        & $Shell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Repo "tests\windows\install-setup-checksum.tests.ps1")
        if ($LASTEXITCODE -ne 0) { throw "Setup proof exited $LASTEXITCODE" }
    }
    if ($Part -in @("All", "Node")) {
        if (-not ($Assets -and $Installer -and $Version)) {
            if ($Part -eq "All") {
                Write-Output "TOOLS-MISSING windows-node-bundle"
                exit 75
            }
            throw "Supply the node proof's signed -Assets, -Installer and -Version"
        }
        $Work = Join-Path ([IO.Path]::GetTempPath()) ("ragon-6880-" + [Guid]::NewGuid().ToString("N"))
        New-Item -ItemType Directory -Path $Work | Out-Null
        & $Shell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Repo "tests\windows\node-proof.ps1") `
            -Mode hosted -RequireSidecars -Assets $Assets -Installer $Installer -Version $Version `
            -Work $Work -RecordPath (Join-Path $Work "record.json")
        if ($LASTEXITCODE -ne 0) { throw "Node proof exited $LASTEXITCODE" }
    }
    $Result = "PASS"
} catch {
    Write-Host $_
} finally {
    if ($Work -and (Test-Path -LiteralPath $Work)) { Remove-Item -LiteralPath $Work -Recurse -Force -ErrorAction SilentlyContinue }
}
Write-Output "RUN-RESULT issue=6880 result=$Result platform=windows head=$Head needs=clean-install"
if ($Result -eq "PASS") { exit 0 }
exit 1
