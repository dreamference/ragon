# The W13 offline install drill on a Windows node box, signed with a key made for the run (never the
# release key; nothing is uploaded).
#
#   (elevated) powershell -NoProfile -ExecutionPolicy Bypass -File tests\windows\sidecar-drill.ps1 -Assets <folder> -Version 0.9.11
#
# <folder> holds a candidate build's Windows assets under their release names: the client's .gz files
# and ragon-<target>.sha256sums, ragon-engine-<v>-windows-gfx1151.zip, ragon-sidecars-<v>-windows-x86_64.zip
# and fit.ps1. The drill copies them, writes SHA256SUMS over them and signs it with a fresh ed25519
# key (ssh-keygen -Y sign -n ragon-release), and makes a copy of install.ps1 that trusts that key
# alone. Then:
#   1. a copy whose sidecar archive lost a byte after signing is refused, and nothing is installed;
#      so is a copy that lacks the archive its signed SHA256SUMS lists;
#   2. the node installs offline from the folder (-Source): sidecar programs, descriptors and models
#      are in place;
#   3. -Uninstall removes the programs and keeps %ProgramData%\Ragon (models included) and says so.
# Each step prints PASS or FAIL; the exit code is the number of failures.
param(
    [Parameter(Mandatory = $true)][string]$Assets,
    [Parameter(Mandatory = $true)][string]$Version,
    [string]$Work = (Join-Path ([IO.Path]::GetTempPath()) "ragon-w13-drill"),
    [string]$Installer = (Join-Path $PSScriptRoot "..\..\install.ps1")
)
$ErrorActionPreference = "Stop"
$Failures = 0
# Windows PowerShell 5.1 turns a redirected native stderr line into an error, which "Stop" makes
# fatal: native programs run with "Continue" and are judged by their exit code and output.
function Invoke-Native([scriptblock]$Body) {
    $Saved = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try { return (& $Body | Out-String) } finally { $ErrorActionPreference = $Saved }
}
function Step([string]$Name, [bool]$Ok) {
    if ($Ok) { Write-Host "PASS $Name" } else { Write-Host "FAIL $Name" -ForegroundColor Red; $script:Failures++ }
}

$V = $Version.TrimStart("v")
$Keygen = (Get-Command ssh-keygen.exe -ErrorAction Stop).Source
if (Test-Path $Work) { Remove-Item -Recurse -Force $Work }
$Release = Join-Path $Work "release"
New-Item -ItemType Directory -Force -Path $Release | Out-Null
Copy-Item -Path (Join-Path $Assets "*") -Destination $Release
Remove-Item -Force -ErrorAction SilentlyContinue -Path (Join-Path $Release "SHA256SUMS"), (Join-Path $Release "SHA256SUMS.sig")
$Sidecars = "ragon-sidecars-$V-windows-x86_64.zip"
if (-not (Test-Path (Join-Path $Release $Sidecars))) { throw "$Assets has no $Sidecars" }

# A key for this run only: Windows PowerShell 5.1 drops an empty argument, so cmd passes -N "".
$Key = Join-Path $Work "drill-key"
cmd /c "`"$Keygen`" -q -t ed25519 -N `"`" -C w13-drill -f `"$Key`"" | Out-Null
if ($LASTEXITCODE -ne 0) { throw "ssh-keygen could not make the drill key" }
$Lines = Get-ChildItem -LiteralPath $Release -File | Sort-Object Name | ForEach-Object {
    "$((Get-FileHash -Algorithm SHA256 -LiteralPath $_.FullName).Hash.ToLower())  $($_.Name)"
}
$Sums = Join-Path $Release "SHA256SUMS"
[IO.File]::WriteAllText($Sums, (($Lines -join "`n") + "`n"))
Invoke-Native { & $Keygen -Y sign -n ragon-release -f $Key $Sums 2>&1 } | Out-Null
if (-not (Test-Path "$Sums.sig")) { throw "ssh-keygen did not sign SHA256SUMS" }

# install.ps1, trusting the drill key alone.
$Public = (Get-Content -Path "$Key.pub" -Raw).Trim()
$Copy = Join-Path $Work "install-drill.ps1"
$Text = [IO.File]::ReadAllText((Resolve-Path $Installer).Path)
$Swapped = [regex]::Replace($Text, "(?m)^\`$ReleaseKeys = @\(.*\)\r?$", "`$ReleaseKeys = @('$Public')")
if ($Swapped -eq $Text) { throw "install.ps1 has no `$ReleaseKeys line to replace" }
[IO.File]::WriteAllText($Copy, $Swapped)
# Until the Windows node ships, install.ps1 refuses -Role node unless RAGON_WINDOWS_NODE_EARLY=1
# (docs/dev/install-modes.md); this drill is one of the node's box proofs.
$env:RAGON_WINDOWS_NODE_EARLY = "1"
function Install-Drill([string[]]$More) {
    $Out = Invoke-Native { & powershell -NoProfile -ExecutionPolicy Bypass -File $Copy -Role node @More 2>&1 }
    $Code = $LASTEXITCODE
    Write-Host $Out
    return @{ Code = $Code; Text = $Out }
}
$Root = Join-Path $env:ProgramFiles "Ragon"
$State = Join-Path $env:ProgramData "Ragon"

# 1. A tampered archive: SHA256SUMS still names the original bytes.
$Tampered = Join-Path $Work "tampered"
Copy-Item -Recurse -Path $Release -Destination $Tampered
$Bytes = [IO.File]::ReadAllBytes((Join-Path $Tampered $Sidecars))
$Bytes[$Bytes.Length - 1] = $Bytes[$Bytes.Length - 1] -bxor 1
[IO.File]::WriteAllBytes((Join-Path $Tampered $Sidecars), $Bytes)
$R = Install-Drill @("-Source", $Tampered, "-Version", $V)
Step "a sidecar archive changed after signing is refused" ($R.Text -match "$([regex]::Escape($Sidecars)) does not match its checksum in SHA256SUMS")
Step "and nothing was installed" (-not (Test-Path (Join-Path $Root "current")))

# 1b. The archive the signed sums list is not in the folder: refused before the host is changed.
$Missing = Join-Path $Work "missing"
Copy-Item -Recurse -Path $Release -Destination $Missing
Remove-Item -Force -LiteralPath (Join-Path $Missing $Sidecars)
$R = Install-Drill @("-Source", $Missing, "-Version", $V)
Step "a folder without the signed sidecar archive is refused" ($R.Text -match "SHA256SUMS lists $([regex]::Escape($Sidecars)), but .* does not hold it")
Step "and nothing was installed" (-not (Test-Path (Join-Path $Root "current")))

# 2. The offline install.
$R = Install-Drill @("-Source", $Release, "-Version", $V)
Step "the node installs offline from the folder" ($R.Text -match "copying $([regex]::Escape($Sidecars))" -and (Test-Path (Join-Path $Root "current\engine\ragon-serve.exe")))
$Described = @(Get-ChildItem -Path (Join-Path $Root "current\bin\sidecars") -Filter *.json -ErrorAction SilentlyContinue | Where-Object { $_.Name -ne "policy.json" })
Step "the archive's descriptors are beside ragon.exe ($($Described.Count))" ($Described.Count -gt 0)
Step "its models are in the model store, with no update half done" ((Test-Path (Join-Path $State "models")) -and -not (Test-Path (Join-Path $State "models\.incoming")) -and -not (Test-Path (Join-Path $State "models\.rollback")))
Write-Host (Invoke-Native { & (Join-Path $Root "current\bin\ragon.exe") server status --name ragon-node --state-dir (Join-Path $State "node") 2>&1 })
Step "ragon server status answers" ($LASTEXITCODE -eq 0)

# 3. Uninstall keeps the data.
$R = Install-Drill @("-Uninstall")
Step "the programs are removed" (-not (Test-Path (Join-Path $Root "current")))
Step "the data folder and its models are kept" (Test-Path (Join-Path $State "models"))
Step "and the uninstall says where they are" ($R.Text -match [regex]::Escape($State))

Write-Host "$Failures failure(s); the drill folder is $Work"
exit $Failures
